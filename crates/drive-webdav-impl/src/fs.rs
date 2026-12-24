use crate::metadata::Node;
use crate::path::{fs_error, relative_path, safe_name, transfer_paths, write_path};
use crate::reader::Reader;
use crate::{DriveFs, WriteContext, upload};
use dav_server::davpath::DavPath;
use dav_server::fs::{
    DavDirEntry, DavFile, DavFileSystem, DavMetaData, FsError, FsFuture, FsResult, FsStream,
    OpenOptions, ReadDirMeta,
};
use drive_api::domain_model::FolderRecord;
use drive_api::drive_path::resolve_folder_path;
use futures_util::stream;
use std::sync::Arc;

impl DriveFs {
    pub(crate) fn write_context(&self) -> FsResult<&Arc<WriteContext>> {
        if self.target.read_only {
            return Err(FsError::Forbidden);
        }
        self.writes.as_ref().ok_or(FsError::Forbidden)
    }

    pub(crate) async fn parent(&self, relative: &str) -> FsResult<FolderRecord> {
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
            let creds = ctx.credentials.read().await.clone();
            ctx.service
                .mkdir(
                    &creds,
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
            let creds = ctx.credentials.read().await.clone();
            ctx.service
                .rm(
                    &creds,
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
            let creds = ctx.credentials.read().await.clone();
            ctx.service
                .move_path(
                    &creds,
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
            let creds = ctx.credentials.read().await.clone();
            ctx.service
                .copy_path(
                    &creds,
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
