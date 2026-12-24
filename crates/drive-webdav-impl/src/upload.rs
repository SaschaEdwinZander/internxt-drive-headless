use super::{Node, fs_error, write_path};
use crate::DriveFs;
use bytes::{Buf, Bytes};
use dav_server::davpath::DavPath;
use dav_server::fs::{DavFile, DavMetaData, FsError, FsFuture, FsResult, OpenOptions};
use drive_api::domain_model::FileRecord;
use drive_api::process_lock::scope_operation_lock_name;
use std::fmt;
use std::future::ready;
use std::io::SeekFrom;
use std::time::Duration;
use tokio::runtime::Handle;

async fn destination(fs: &DriveFs, path: &str) -> FsResult<(String, Option<FileRecord>)> {
    let parent = fs.parent(path).await?;
    let name = path.rsplit('/').next().ok_or(FsError::Forbidden)?;
    let scope = &fs.target.scope;
    if fs
        .repo
        .find_child_folder(scope, &parent.uuid, name)
        .await
        .map_err(fs_error)?
        .is_some()
    {
        return Err(FsError::Exists);
    }
    let file = fs
        .repo
        .find_child_file(scope, &parent.uuid, name)
        .await
        .map_err(fs_error)?;
    if file.as_ref().is_some_and(|f| f.full_name() != name) {
        return Err(FsError::Forbidden);
    }
    Ok((parent.uuid, file))
}

pub(super) async fn open(
    fs: &DriveFs,
    path: &DavPath,
    options: OpenOptions,
) -> FsResult<Box<dyn DavFile>> {
    let ctx = fs.write_context()?;
    if options.read || options.append || !options.truncate || path.is_collection() {
        return Err(FsError::Forbidden);
    }
    let path = write_path(path)?;
    let (parent, file) = destination(fs, path).await?;
    let runtime = Handle::try_current().map_err(|_| FsError::GeneralFailure)?;
    let id = match &file {
        Some(_) if options.create_new => return Err(FsError::Exists),
        Some(file) => ctx.staging.open_existing(file, true).await,
        None if options.create || options.create_new => {
            let name = path.rsplit('/').next().ok_or(FsError::Forbidden)?;
            ctx.staging
                .create_new(&fs.target.scope, &parent, name)
                .await
        }
        None => return Err(FsError::NotFound),
    }
    .map_err(fs_error)?;
    Ok(Box::new(Upload {
        fs: fs.clone(),
        runtime,
        session: Some(id),
        path: path.to_owned(),
        parent,
        version: file.and_then(|f| Node::File(f).etag()),
        expected: options.size,
        offset: 0,
        failed: false,
    }))
}

struct Upload {
    fs: DriveFs,
    runtime: Handle,
    session: Option<u64>,
    path: String,
    parent: String,
    version: Option<String>,
    expected: Option<u64>,
    offset: u64,
    failed: bool,
}

impl fmt::Debug for Upload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Upload")
            .field("offset", &self.offset)
            .finish_non_exhaustive()
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        if let Some(id) = self.session.take()
            && let Some(ctx) = &self.fs.writes
        {
            let staging = ctx.staging.clone();
            self.runtime
                .spawn(async move { staging.close_session(id).await });
        }
    }
}

impl Upload {
    async fn commit(&self, id: u64) -> FsResult<()> {
        // dav-server checks Content-Length only after flush.
        if self.expected.is_some_and(|size| size != self.offset) {
            return Err(FsError::GeneralFailure);
        }
        let ctx = self.fs.write_context()?;
        let name = scope_operation_lock_name(&self.fs.target.scope);
        let _guard = loop {
            if let Some(guard) = ctx.locks.try_lock(&name).map_err(fs_error)? {
                break guard;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let (parent, file) = destination(&self.fs, &self.path).await?;
        if parent != self.parent || file.and_then(|f| Node::File(f).etag()) != self.version {
            return Err(FsError::Exists);
        }
        ctx.staging
            .commit(
                id,
                &self.fs.target,
                self.fs.repo.as_ref(),
                self.fs.cache.as_ref(),
            )
            .await
            .map_err(fs_error)?;
        Ok(())
    }
}

impl DavFile for Upload {
    fn metadata(&mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(async move {
            let (_, file) = destination(&self.fs, &self.path).await?;
            Ok(Box::new(Node::File(file.ok_or(FsError::NotFound)?)) as Box<dyn DavMetaData>)
        })
    }

    fn read_bytes(&mut self, _: usize) -> FsFuture<'_, Bytes> {
        Box::pin(ready(Err(FsError::Forbidden)))
    }

    fn seek(&mut self, _: SeekFrom) -> FsFuture<'_, u64> {
        Box::pin(ready(Err(FsError::Forbidden)))
    }

    fn write_bytes(&mut self, data: Bytes) -> FsFuture<'_, ()> {
        self.write_buf(Box::new(data))
    }

    fn write_buf(&mut self, mut data: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        Box::pin(async move {
            let id = self.session.ok_or(FsError::Forbidden)?;
            if self.failed {
                return Err(FsError::GeneralFailure);
            }
            self.failed = true;
            let ctx = self.fs.write_context()?;
            while data.has_remaining() {
                let chunk = data.chunk();
                let n = ctx
                    .staging
                    .write(id, &self.fs.target, self.offset, chunk)
                    .await
                    .map_err(fs_error)?;
                if n == 0 || n > chunk.len() {
                    return Err(FsError::GeneralFailure);
                }
                self.offset = self.offset.checked_add(n as u64).ok_or(FsError::TooLarge)?;
                data.advance(n);
            }
            self.failed = false;
            Ok(())
        })
    }

    fn flush(&mut self) -> FsFuture<'_, ()> {
        Box::pin(async move {
            if self.failed {
                return Err(FsError::GeneralFailure);
            }
            let Some(id) = self.session else {
                return Ok(());
            };
            self.failed = true;
            let result = self.commit(id).await;
            let staging = self.fs.write_context()?.staging.clone();
            let cleanup = self
                .runtime
                .spawn(async move { staging.close_session(id).await });
            self.session = None;
            cleanup.await.map_err(|_| FsError::GeneralFailure)?;
            self.failed = result.is_err();
            result
        })
    }
}
