#[path = "upload.rs"]
mod upload;

use crate::{DriveFs, WriteContext};
use bytes::{Buf, Bytes};
use chrono::DateTime;
use dav_server::davpath::DavPath;
use dav_server::fs::{
    DavDirEntry, DavFile, DavFileSystem, DavMetaData, FsError, FsFuture, FsResult, FsStream,
    OpenOptions, ReadDirMeta,
};
use drive_api::app_error::AppError;
use drive_api::domain_model::{FileRecord, FolderRecord};
use drive_api::drive_path::resolve_folder_path;
use futures_util::stream;
use sha2::{Digest, Sha256};
use std::fmt::{self, Write};
use std::future::ready;
use std::io::SeekFrom;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

fn fs_error(error: AppError) -> FsError {
    match error {
        AppError::NotFound(_) | AppError::Api { status: 404, .. } => FsError::NotFound,
        AppError::InvalidPath(_) | AppError::Api { status: 403, .. } => FsError::Forbidden,
        AppError::AlreadyExists(_)
        | AppError::Api {
            status: 409 | 412, ..
        } => FsError::Exists,
        AppError::Api {
            status: 402 | 413, ..
        } => FsError::TooLarge,
        AppError::Api { status: 507, .. } => FsError::InsufficientStorage,
        AppError::Io(e) if e.kind() == std::io::ErrorKind::StorageFull => {
            FsError::InsufficientStorage
        }
        _ => FsError::GeneralFailure,
    }
}

fn safe_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
        && !matches!(name.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', ..])
}

#[derive(Debug, Clone)]
enum Node {
    Folder(FolderRecord),
    File(FileRecord),
}

fn relative_path(path: &DavPath) -> FsResult<&str> {
    let decoded = std::str::from_utf8(path.as_bytes()).map_err(|_| FsError::Forbidden)?;
    if decoded.is_empty() {
        return Ok("");
    }
    let relative = decoded.strip_prefix('/').ok_or(FsError::Forbidden)?;
    let relative = relative.strip_suffix('/').unwrap_or(relative);
    if !relative.is_empty() && !relative.split('/').all(safe_name) {
        return Err(FsError::Forbidden);
    }

    Ok(relative)
}

fn write_path(path: &DavPath) -> FsResult<&str> {
    let relative = relative_path(path)?;
    if relative.is_empty() {
        return Err(FsError::Forbidden);
    }
    Ok(relative)
}

fn transfer_paths<'a>(from: &'a DavPath, to: &'a DavPath) -> FsResult<(&'a str, &'a str)> {
    let from = write_path(from)?;
    let to = write_path(to)?;
    if from == to || from.starts_with(&format!("{to}/")) || to.starts_with(&format!("{from}/")) {
        return Err(FsError::Forbidden);
    }
    Ok((from, to))
}

impl DriveFs {
    fn write_context(&self) -> FsResult<&Arc<WriteContext>> {
        if self.target.read_only {
            return Err(FsError::Forbidden);
        }
        self.writes.as_ref().ok_or(FsError::Forbidden)
    }

    async fn parent(&self, relative: &str) -> FsResult<FolderRecord> {
        let scope = &self.target.scope;
        let parent = relative.rsplit_once('/').map_or("", |(parent, _)| parent);
        let folder = resolve_folder_path(self.repo.as_ref(), scope, &self.target.root_uuid, parent)
            .await
            .map_err(fs_error)?;
        if folder.status != "EXISTS" {
            return Err(FsError::NotFound);
        }
        Ok(folder)
    }

    async fn resolve(&self, path: &DavPath) -> FsResult<Node> {
        let relative = relative_path(path)?;
        let scope = &self.target.scope;
        let folder = self.parent(relative).await?;
        let name = relative.rsplit('/').next().unwrap_or_default();
        if name.is_empty() {
            return Ok(Node::Folder(folder));
        }
        if let Some(child) = self
            .repo
            .find_child_folder(scope, &folder.uuid, name)
            .await
            .map_err(fs_error)?
        {
            return Ok(Node::Folder(child));
        }
        if path.is_collection() {
            return Err(FsError::NotFound);
        }
        self.repo
            .find_child_file(scope, &folder.uuid, name)
            .await
            .map_err(fs_error)?
            .filter(|file| file.full_name() == name)
            .map(Node::File)
            .ok_or(FsError::NotFound)
    }
}

impl DavFileSystem for DriveFs {
    fn open<'a>(
        &'a self,
        path: &'a DavPath,
        options: OpenOptions,
    ) -> FsFuture<'a, Box<dyn DavFile>> {
        Box::pin(async move {
            if options.write {
                return upload::open(self, path, options).await;
            }
            if !options.read
                || options.append
                || options.truncate
                || options.create
                || options.create_new
            {
                return Err(FsError::Forbidden);
            }
            let Node::File(file) = self.resolve(path).await? else {
                return Err(FsError::Forbidden);
            };
            if file.size < 0 || (file.size > 0 && file.file_id.is_empty()) {
                return Err(FsError::GeneralFailure);
            }
            Ok(Box::new(Reader {
                fs: self.clone(),
                version: format!("{}:{}", file.updated_at, file.size),
                file,
                offset: 0,
            }) as Box<dyn DavFile>)
        })
    }

    fn read_dir<'a>(
        &'a self,
        path: &'a DavPath,
        _: ReadDirMeta,
    ) -> FsFuture<'a, FsStream<Box<dyn DavDirEntry>>> {
        Box::pin(async move {
            let Node::Folder(folder) = self.resolve(path).await? else {
                return Err(FsError::NotFound);
            };
            let scope = &self.target.scope;
            let folders = self
                .repo
                .list_child_folders(scope, &folder.uuid)
                .await
                .map_err(fs_error)?;
            let files = self
                .repo
                .list_child_files(scope, &folder.uuid)
                .await
                .map_err(fs_error)?;
            let entries = folders
                .into_iter()
                .map(Node::Folder)
                .chain(files.into_iter().map(Node::File))
                .filter(|node| match node {
                    Node::Folder(f) => safe_name(&f.plain_name),
                    Node::File(f) => safe_name(&f.full_name()),
                })
                .map(|node| Ok(Box::new(node) as Box<dyn DavDirEntry>));
            Ok(Box::pin(stream::iter(entries)) as FsStream<Box<dyn DavDirEntry>>)
        })
    }

    fn metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        Box::pin(async move { Ok(Box::new(self.resolve(path).await?) as Box<dyn DavMetaData>) })
    }

    fn symlink_metadata<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, Box<dyn DavMetaData>> {
        self.metadata(path)
    }

    fn create_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let ctx = self.write_context()?;
            let remote = write_path(path)?;
            let parent = self.parent(remote).await?;
            let name = remote.rsplit('/').next().ok_or(FsError::Forbidden)?;
            if self
                .repo
                .find_child_file(&self.target.scope, &parent.uuid, name)
                .await
                .map_err(fs_error)?
                .is_some()
            {
                return Err(FsError::Exists);
            }
            ctx.service
                .mkdir(
                    &ctx.credentials,
                    ctx.client.as_ref(),
                    remote,
                    self.target.workspace_id.as_deref(),
                )
                .await
                .map(|_| ())
                .map_err(fs_error)
        })
    }

    fn remove_file<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let ctx = self.write_context()?;
            ctx.service
                .rm(
                    &ctx.credentials,
                    ctx.client.as_ref(),
                    write_path(path)?,
                    self.target.workspace_id.as_deref(),
                )
                .await
                .map(|_| ())
                .map_err(fs_error)
        })
    }

    fn remove_dir<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.remove_tree(path)
    }

    fn remove_tree<'a>(&'a self, path: &'a DavPath) -> FsFuture<'a, ()> {
        self.remove_file(path)
    }

    fn rename<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let ctx = self.write_context()?;
            let (from, to) = transfer_paths(from, to)?;
            ctx.service
                .move_path(
                    &ctx.credentials,
                    ctx.client.as_ref(),
                    from,
                    to,
                    self.target.workspace_id.as_deref(),
                    self.overwrite,
                )
                .await
                .map_err(fs_error)
        })
    }

    fn rename_replace<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        self.rename(from, to)
    }

    fn copy<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        Box::pin(async move {
            let ctx = self.write_context()?;
            let (from, to) = transfer_paths(from, to)?;
            ctx.service
                .copy_path(
                    &ctx.credentials,
                    ctx.client.as_ref(),
                    from,
                    to,
                    self.target.workspace_id.as_deref(),
                    self.overwrite,
                )
                .await
                .map_err(fs_error)
        })
    }

    fn copy_tree<'a>(&'a self, from: &'a DavPath, to: &'a DavPath) -> FsFuture<'a, ()> {
        self.copy(from, to)
    }
}

impl DavDirEntry for Node {
    fn name(&self) -> Vec<u8> {
        match self {
            Self::Folder(f) => f.plain_name.as_bytes().to_vec(),
            Self::File(f) => f.full_name().into_bytes(),
        }
    }

    fn metadata(&self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(ready(Ok(Box::new(self.clone()) as Box<dyn DavMetaData>)))
    }
}

fn timestamp(value: &str) -> Option<SystemTime> {
    let date = DateTime::parse_from_rfc3339(value).ok()?;
    (0..253_402_300_800)
        .contains(&date.timestamp())
        .then(|| date.into())
}

impl DavMetaData for Node {
    fn len(&self) -> u64 {
        match self {
            Self::Folder(_) => 0,
            Self::File(f) => f.size.max(0) as u64,
        }
    }

    fn is_dir(&self) -> bool {
        matches!(self, Self::Folder(_))
    }

    fn is_symlink(&self) -> bool {
        false
    }

    fn modified(&self) -> FsResult<SystemTime> {
        let time = match self {
            Self::Folder(f) => timestamp(&f.updated_at),
            Self::File(f) => timestamp(&f.modification_time).or_else(|| timestamp(&f.updated_at)),
        };
        Ok(time.unwrap_or(UNIX_EPOCH))
    }

    fn created(&self) -> FsResult<SystemTime> {
        timestamp(match self {
            Self::Folder(f) => &f.created_at,
            Self::File(f) => &f.created_at,
        })
        .ok_or(FsError::NotImplemented)
    }

    fn etag(&self) -> Option<String> {
        let version = match self {
            Self::Folder(f) => format!("{}\0{}\0{}", f.scope, f.uuid, f.updated_at),
            Self::File(f) => format!(
                "{}\0{}\0{}\0{}\0{}\0{}\0{}",
                f.scope, f.uuid, f.bucket, f.file_id, f.updated_at, f.modification_time, f.size
            ),
        };
        let mut tag = String::with_capacity(64);
        for byte in Sha256::digest(version) {
            write!(tag, "{byte:02x}").ok()?;
        }
        Some(tag)
    }
}

struct Reader {
    fs: DriveFs,
    file: FileRecord,
    version: String,
    offset: u64,
}

impl fmt::Debug for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("offset", &self.offset)
            .finish_non_exhaustive()
    }
}

impl DavFile for Reader {
    fn metadata(&mut self) -> FsFuture<'_, Box<dyn DavMetaData>> {
        Box::pin(ready(Ok(
            Box::new(Node::File(self.file.clone())) as Box<dyn DavMetaData>
        )))
    }

    fn read_bytes(&mut self, count: usize) -> FsFuture<'_, Bytes> {
        Box::pin(async move {
            let size = self.file.size as u64;
            let len = size.saturating_sub(self.offset).min(count as u64) as usize;
            if len == 0 {
                return Ok(Bytes::new());
            }
            let target = &self.fs.target;
            let bucket = if self.file.bucket.is_empty() {
                &target.bucket
            } else {
                &self.file.bucket
            };
            let data = self
                .fs
                .cache
                .read_range(
                    target.bridge_client.clone(),
                    &target.bridge_creds,
                    &target.mnemonic,
                    bucket,
                    &self.file.file_id,
                    &self.version,
                    size,
                    self.offset,
                    len,
                )
                .await
                .map_err(fs_error)?;
            if data.is_empty() || data.len() > len {
                return Err(FsError::GeneralFailure);
            }
            self.offset += data.len() as u64;
            Ok(Bytes::from(data))
        })
    }

    fn seek(&mut self, pos: SeekFrom) -> FsFuture<'_, u64> {
        Box::pin(async move {
            self.offset = match pos {
                SeekFrom::Start(offset) => Some(offset),
                SeekFrom::Current(delta) => self.offset.checked_add_signed(delta),
                SeekFrom::End(delta) => (self.file.size as u64).checked_add_signed(delta),
            }
            .ok_or(FsError::Forbidden)?;
            Ok(self.offset)
        })
    }

    fn write_buf(&mut self, _: Box<dyn Buf + Send>) -> FsFuture<'_, ()> {
        Box::pin(ready(Err(FsError::Forbidden)))
    }

    fn write_bytes(&mut self, _: Bytes) -> FsFuture<'_, ()> {
        Box::pin(ready(Err(FsError::Forbidden)))
    }

    fn flush(&mut self) -> FsFuture<'_, ()> {
        Box::pin(ready(Ok(())))
    }
}
