use crate::fuse_filesystem::InternxtFsImpl;
use crate::fuse_io_diagnostics::FuseOpContext;
use crate::fuse_open_handles::{INO_BACKUPS, INO_ROOT, INO_TRASH, INO_WORKSPACES, NodeKind};
use fuser::{FileAttr, FileType};

impl InternxtFsImpl {
    pub(crate) async fn resolve_dir_scope(
        &self,
        dir_ino: u64,
    ) -> std::result::Result<(String, String, bool), i32> {
        match self.inodes.get(dir_ino).ok_or(libc::ENOENT)? {
            NodeKind::VirtualRoot => Ok((
                self.primary_scope.clone(),
                self.primary_root_uuid.clone(),
                false,
            )),
            NodeKind::DriveFolder {
                scope,
                uuid,
                read_only,
            } => Ok((scope, uuid, read_only)),
            NodeKind::VirtualTrashDir
            | NodeKind::VirtualBackupsDir
            | NodeKind::VirtualWorkspacesDir => Err(libc::EROFS),
            _ => Err(libc::ENOTDIR),
        }
    }

    pub(crate) async fn list_trashed_entries(
        &self,
    ) -> std::result::Result<Vec<(u64, FileType, String)>, i32> {
        let mut out = Vec::new();
        let mut used_names = std::collections::HashSet::new();

        let folders = self
            .repo
            .list_trashed_folders(&self.primary_scope)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("readdir")
                        .ino(INO_TRASH)
                        .scope(&self.primary_scope),
                    e,
                )
            })?;
        for f in folders {
            let mut name = f.plain_name.clone();
            if !used_names.insert(name.clone()) {
                let short = &f.uuid[..f.uuid.len().min(6)];
                name = format!("{name} ({short})");
                used_names.insert(name.clone());
            }
            let ino = self.inodes.get_or_insert_trashed_folder(&f.scope, &f.uuid);
            out.push((ino, FileType::Directory, name));
        }

        let files = self
            .repo
            .list_trashed_files(&self.primary_scope)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("readdir")
                        .ino(INO_TRASH)
                        .scope(&self.primary_scope),
                    e,
                )
            })?;
        for f in files {
            let mut name = f.full_name();
            if !used_names.insert(name.clone()) {
                let short = &f.uuid[..f.uuid.len().min(6)];
                name = format!("{name} ({short})");
                used_names.insert(name.clone());
            }
            let ino = self.inodes.get_or_insert_trashed_file(&f.scope, &f.uuid);
            out.push((ino, FileType::RegularFile, name));
        }

        Ok(out)
    }

    pub(crate) async fn lookup_impl(
        &self,
        parent: u64,
        name_str: &str,
    ) -> std::result::Result<FileAttr, i32> {
        if parent == INO_ROOT && self.show_virtual_dirs {
            match name_str {
                ".Trash" => return self.resolve_attr(INO_TRASH).await,
                "Backups" => return self.resolve_attr(INO_BACKUPS).await,
                "Workspaces" => return self.resolve_attr(INO_WORKSPACES).await,
                _ => {}
            }
        }

        if parent == INO_WORKSPACES {
            if let Some(ws) = self.workspaces.iter().find(|w| w.name == name_str) {
                let ino = self
                    .inodes
                    .get_or_insert_folder(&ws.scope, &ws.root_uuid, false);
                return self.resolve_attr(ino).await;
            }
            return Err(libc::ENOENT);
        }

        if parent == INO_BACKUPS {
            if let Some(bk) = self.backups.iter().find(|b| b.name == name_str) {
                let ino = self
                    .inodes
                    .get_or_insert_folder(&bk.scope, &bk.root_uuid, true);
                return self.resolve_attr(ino).await;
            }
            return Err(libc::ENOENT);
        }

        if parent == INO_TRASH {
            let entries = self.list_trashed_entries().await?;
            if let Some((ino, _, _)) = entries.into_iter().find(|(_, _, n)| n == name_str) {
                return self.resolve_attr(ino).await;
            }
            return Err(libc::ENOENT);
        }

        let (scope, folder_uuid, read_only) = match self.inodes.get(parent) {
            Some(NodeKind::VirtualRoot) => (
                self.primary_scope.clone(),
                self.primary_root_uuid.clone(),
                false,
            ),
            Some(NodeKind::DriveFolder {
                scope,
                uuid,
                read_only,
            }) => (scope, uuid, read_only),
            Some(NodeKind::TrashedFolder { scope, uuid }) => (scope, uuid, true),
            Some(_) => return Err(libc::ENOTDIR),
            None => return Err(libc::ENOENT),
        };

        if let Some(folder) = self
            .repo
            .find_child_folder(&scope, &folder_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("lookup")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&folder_uuid),
                    e,
                )
            })?
        {
            let ino = self
                .inodes
                .get_or_insert_folder(&scope, &folder.uuid, read_only);
            return Ok(self.folder_attr(ino, &folder, read_only));
        }

        if let Some(file) = self
            .repo
            .find_child_file(&scope, &folder_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("lookup")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&folder_uuid),
                    e,
                )
            })?
        {
            let ino = self
                .inodes
                .get_or_insert_file(&scope, &file.uuid, read_only);
            return Ok(self.file_attr_live(ino, &file, read_only).await);
        }

        if let Some(snap) = self
            .temp_write
            .find_pending_create(&scope, &folder_uuid, name_str)
            .await
        {
            let ino = self.inodes.get_or_insert_pending(snap.session_id);
            return Ok(self.file_attr(ino, snap.size, false, snap.mtime, snap.mtime));
        }

        Err(libc::ENOENT)
    }

    pub(crate) async fn readdir_impl(
        &self,
        ino: u64,
    ) -> std::result::Result<Vec<(u64, FileType, String)>, i32> {
        let mut entries: Vec<(u64, FileType, String)> = Vec::new();
        entries.push((ino, FileType::Directory, ".".to_string()));
        entries.push((INO_ROOT, FileType::Directory, "..".to_string()));

        match self.inodes.get(ino).ok_or(libc::ENOENT)? {
            NodeKind::VirtualRoot => {
                if self.show_virtual_dirs {
                    entries.push((INO_TRASH, FileType::Directory, ".Trash".to_string()));
                    entries.push((INO_BACKUPS, FileType::Directory, "Backups".to_string()));
                    entries.push((
                        INO_WORKSPACES,
                        FileType::Directory,
                        "Workspaces".to_string(),
                    ));
                }
                self.push_scope_children(
                    &mut entries,
                    ino,
                    &self.primary_scope,
                    &self.primary_root_uuid,
                    false,
                    true,
                )
                .await?;
            }
            NodeKind::VirtualWorkspacesDir => {
                for ws in &self.workspaces {
                    let child_ino =
                        self.inodes
                            .get_or_insert_folder(&ws.scope, &ws.root_uuid, false);
                    entries.push((child_ino, FileType::Directory, ws.name.clone()));
                }
            }
            NodeKind::VirtualBackupsDir => {
                for bk in &self.backups {
                    let child_ino =
                        self.inodes
                            .get_or_insert_folder(&bk.scope, &bk.root_uuid, true);
                    entries.push((child_ino, FileType::Directory, bk.name.clone()));
                }
            }
            NodeKind::VirtualTrashDir => {
                let mut trashed = self.list_trashed_entries().await?;
                entries.append(&mut trashed);
            }
            NodeKind::DriveFolder {
                scope,
                uuid,
                read_only,
            } => {
                self.push_scope_children(&mut entries, ino, &scope, &uuid, read_only, !read_only)
                    .await?;
            }
            NodeKind::TrashedFolder { scope, uuid } => {
                self.push_scope_children(&mut entries, ino, &scope, &uuid, true, false)
                    .await?;
            }
            _ => return Err(libc::ENOTDIR),
        }
        Ok(entries)
    }

    async fn push_scope_children(
        &self,
        entries: &mut Vec<(u64, FileType, String)>,
        ino: u64,
        scope: &str,
        folder_uuid: &str,
        read_only: bool,
        include_pending: bool,
    ) -> std::result::Result<(), i32> {
        let folders = self
            .repo
            .list_child_folders(scope, folder_uuid)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("readdir")
                        .ino(ino)
                        .scope(scope)
                        .uuid(folder_uuid),
                    e,
                )
            })?;
        for f in folders {
            let child_ino = self.inodes.get_or_insert_folder(scope, &f.uuid, read_only);
            entries.push((child_ino, FileType::Directory, f.plain_name));
        }

        let files = self
            .repo
            .list_child_files(scope, folder_uuid)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("readdir")
                        .ino(ino)
                        .scope(scope)
                        .uuid(folder_uuid),
                    e,
                )
            })?;
        for f in files {
            let name = f.full_name();
            let child_ino = self.inodes.get_or_insert_file(scope, &f.uuid, read_only);
            entries.push((child_ino, FileType::RegularFile, name));
        }

        if include_pending {
            for snap in self
                .temp_write
                .list_pending_creates(scope, folder_uuid)
                .await
            {
                let child_ino = self.inodes.get_or_insert_pending(snap.session_id);
                entries.push((child_ino, FileType::RegularFile, snap.file_name));
            }
        }
        Ok(())
    }

    pub(crate) async fn mkdir_impl(
        &self,
        parent: u64,
        name_str: &str,
    ) -> std::result::Result<FileAttr, i32> {
        let (scope, parent_uuid, read_only) = self.resolve_dir_scope(parent).await?;
        if read_only {
            return Err(libc::EROFS);
        }
        let target = self.get_target(&scope).ok_or_else(|| {
            self.log_missing_target(
                FuseOpContext::new("mkdir")
                    .ino(parent)
                    .name(name_str)
                    .scope(&scope),
            )
        })?;
        let _scope_lock = self
            .acquire_scope_operation_lock(&scope)
            .await
            .map_err(|error| {
                self.map_app_error(
                    FuseOpContext::new("mkdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope),
                    error,
                )
            })?;
        if self
            .repo
            .find_child_folder(&scope, &parent_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("mkdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&parent_uuid),
                    e,
                )
            })?
            .is_some()
        {
            return Err(libc::EEXIST);
        }

        let dto = target
            .drive_client
            .create_folder(&parent_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("mkdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&parent_uuid),
                    e,
                )
            })?;
        self.repo
            .upsert_folders(&scope, std::slice::from_ref(&dto))
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("mkdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&dto.uuid),
                    e,
                )
            })?;
        let ino = self.inodes.get_or_insert_folder(&scope, &dto.uuid, false);
        self.resolve_attr(ino).await
    }

    pub(crate) async fn rmdir_impl(
        &self,
        parent: u64,
        name_str: &str,
    ) -> std::result::Result<(), i32> {
        let (scope, parent_uuid, read_only) = self.resolve_dir_scope(parent).await?;
        if read_only {
            return Err(libc::EROFS);
        }
        let target = self.get_target(&scope).ok_or_else(|| {
            self.log_missing_target(
                FuseOpContext::new("rmdir")
                    .ino(parent)
                    .name(name_str)
                    .scope(&scope),
            )
        })?;
        let _scope_lock = self
            .acquire_scope_operation_lock(&scope)
            .await
            .map_err(|error| {
                self.map_app_error(
                    FuseOpContext::new("rmdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope),
                    error,
                )
            })?;
        let folder = self
            .repo
            .find_child_folder(&scope, &parent_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rmdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&parent_uuid),
                    e,
                )
            })?
            .ok_or(libc::ENOENT)?;

        let sub_folders = self
            .repo
            .list_child_folders(&scope, &folder.uuid)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rmdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&folder.uuid),
                    e,
                )
            })?;
        let sub_files = self
            .repo
            .list_child_files(&scope, &folder.uuid)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rmdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&folder.uuid),
                    e,
                )
            })?;
        let pending = self
            .temp_write
            .list_pending_creates(&scope, &folder.uuid)
            .await;

        if !sub_folders.is_empty() || !sub_files.is_empty() || !pending.is_empty() {
            return Err(libc::ENOTEMPTY);
        }

        target
            .drive_client
            .move_to_trash("folder", &folder.uuid)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rmdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&folder.uuid),
                    e,
                )
            })?;
        self.repo
            .mark_folder_status(&scope, &folder.uuid, "TRASHED")
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rmdir")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&folder.uuid),
                    e,
                )
            })?;
        self.inodes.remove_folder(&scope, &folder.uuid);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuse_filesystem::test_helpers::make_fs;
    use drive_api::api_dto::{DriveItemStatus, FileSyncDto, FolderSyncDto};
    use drive_api::domain_model::SCOPE_PERSONAL;
    use drive_api::metadata_repository::MetadataRepository;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn exercises_lookup_readdir_mkdir_rmdir_and_virtual_dirs() {
        let server = MockServer::start().await;

        Mock::given(method("POST"))
            .and(path("/folders"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "uuid": "created-dir-1",
                "type": "folder",
                "parentUuid": "root-1",
                "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "Projects",
                "status": "EXISTS"
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/storage/trash/add"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let fix = make_fs(&server.uri(), true).await;

        // Seed folders, files, trashed duplicates, workspace & backup roots
        fix.repo
            .seed_root("workspace:ws-1", "ws-root-1", "Team")
            .await
            .unwrap();
        fix.repo
            .seed_root("backup:dev-1", "bk-root-1", "Laptop")
            .await
            .unwrap();

        fix.repo
            .upsert_folders(
                SCOPE_PERSONAL,
                &[
                    FolderSyncDto {
                        uuid: "sub-1".into(),
                        r#type: "folder".into(),
                        parent_uuid: Some("root-1".into()),
                        bucket: None,
                        user_id: 1,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "Docs".into(),
                        status: Some(DriveItemStatus::Exists),
                        removed: false,
                        deleted: false,
                    },
                    FolderSyncDto {
                        uuid: "tr-dir-111111".into(),
                        r#type: "folder".into(),
                        parent_uuid: Some("root-1".into()),
                        bucket: None,
                        user_id: 1,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "Dup".into(),
                        status: Some(DriveItemStatus::Trashed),
                        removed: true,
                        deleted: false,
                    },
                    FolderSyncDto {
                        uuid: "tr-dir-222222".into(),
                        r#type: "folder".into(),
                        parent_uuid: Some("root-1".into()),
                        bucket: None,
                        user_id: 1,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "Dup".into(),
                        status: Some(DriveItemStatus::Trashed),
                        removed: true,
                        deleted: false,
                    },
                ],
            )
            .await
            .unwrap();

        fix.repo
            .upsert_files(
                SCOPE_PERSONAL,
                &[
                    FileSyncDto {
                        uuid: "f-1".into(),
                        file_id: Some("fid-1".into()),
                        r#type: "txt".into(),
                        size: 10,
                        bucket: "b".into(),
                        folder_uuid: "root-1".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "hello".into(),
                        status: DriveItemStatus::Exists,
                    },
                    FileSyncDto {
                        uuid: "f-child".into(),
                        file_id: Some("fid-c".into()),
                        r#type: "md".into(),
                        size: 5,
                        bucket: "b".into(),
                        folder_uuid: "sub-1".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "readme".into(),
                        status: DriveItemStatus::Exists,
                    },
                    FileSyncDto {
                        uuid: "tf-111111".into(),
                        file_id: None,
                        r#type: "txt".into(),
                        size: 1,
                        bucket: "b".into(),
                        folder_uuid: "tr-dir-111111".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "dup".into(),
                        status: DriveItemStatus::Trashed,
                    },
                    FileSyncDto {
                        uuid: "tf-222222".into(),
                        file_id: None,
                        r#type: "txt".into(),
                        size: 1,
                        bucket: "b".into(),
                        folder_uuid: "root-1".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "dup".into(),
                        status: DriveItemStatus::Trashed,
                    },
                ],
            )
            .await
            .unwrap();

        let pend_sid = fix
            .fs
            .temp_write
            .create_new(SCOPE_PERSONAL, "root-1", "staged.bin")
            .await
            .unwrap();

        // Virtual dir lookups
        assert_eq!(
            fix.fs.lookup_impl(INO_ROOT, ".Trash").await.unwrap().ino.0,
            INO_TRASH
        );
        assert_eq!(
            fix.fs.lookup_impl(INO_ROOT, "Backups").await.unwrap().ino.0,
            INO_BACKUPS
        );
        assert_eq!(
            fix.fs
                .lookup_impl(INO_ROOT, "Workspaces")
                .await
                .unwrap()
                .ino
                .0,
            INO_WORKSPACES
        );

        let ws_attr = fix.fs.lookup_impl(INO_WORKSPACES, "Team").await.unwrap();
        assert_eq!(ws_attr.perm, 0o755);
        assert_eq!(
            fix.fs
                .lookup_impl(INO_WORKSPACES, "Nope")
                .await
                .unwrap_err(),
            libc::ENOENT
        );

        let bk_attr = fix.fs.lookup_impl(INO_BACKUPS, "Laptop").await.unwrap();
        assert_eq!(bk_attr.perm, 0o555);
        assert_eq!(
            fix.fs.lookup_impl(INO_BACKUPS, "Nope").await.unwrap_err(),
            libc::ENOENT
        );

        // Lookup folder, file, pending create, missing, and ENOTDIR on file inode
        let docs_attr = fix.fs.lookup_impl(INO_ROOT, "Docs").await.unwrap();
        let file_attr = fix.fs.lookup_impl(INO_ROOT, "hello.txt").await.unwrap();
        let pend_attr = fix.fs.lookup_impl(INO_ROOT, "staged.bin").await.unwrap();
        assert_eq!(pend_attr.kind, FileType::RegularFile);
        assert_eq!(
            fix.fs.lookup_impl(INO_ROOT, "missing").await.unwrap_err(),
            libc::ENOENT
        );
        assert_eq!(
            fix.fs
                .lookup_impl(file_attr.ino.0, "child")
                .await
                .unwrap_err(),
            libc::ENOTDIR
        );

        // Trash lookup with duplicate name disambiguation
        let tr_folder_attr = fix.fs.lookup_impl(INO_TRASH, "Dup (tr-dir)").await.unwrap();
        assert_eq!(tr_folder_attr.perm, 0o555);
        assert_eq!(
            fix.fs
                .lookup_impl(INO_TRASH, "nonexistent")
                .await
                .unwrap_err(),
            libc::ENOENT
        );

        // readdir on root, virtual dirs, drive folder, trashed folder, and file (ENOTDIR)
        let root_entries = fix.fs.readdir_impl(INO_ROOT).await.unwrap();
        let root_names: Vec<&str> = root_entries.iter().map(|e| e.2.as_str()).collect();
        assert!(root_names.contains(&".Trash"));
        assert!(root_names.contains(&"Docs"));
        assert!(root_names.contains(&"hello.txt"));
        assert!(root_names.contains(&"staged.bin"));

        assert_eq!(fix.fs.readdir_impl(INO_WORKSPACES).await.unwrap().len(), 3);
        assert_eq!(fix.fs.readdir_impl(INO_BACKUPS).await.unwrap().len(), 3);
        assert_eq!(fix.fs.readdir_impl(INO_TRASH).await.unwrap().len(), 6);
        assert_eq!(fix.fs.readdir_impl(docs_attr.ino.0).await.unwrap().len(), 3);
        assert!(fix.fs.readdir_impl(tr_folder_attr.ino.0).await.is_ok());
        assert_eq!(
            fix.fs.readdir_impl(file_attr.ino.0).await.unwrap_err(),
            libc::ENOTDIR
        );

        // resolve_dir_scope read-only & non-dir errors
        assert_eq!(
            fix.fs.resolve_dir_scope(INO_TRASH).await.unwrap_err(),
            libc::EROFS
        );
        assert_eq!(
            fix.fs.resolve_dir_scope(file_attr.ino.0).await.unwrap_err(),
            libc::ENOTDIR
        );

        // mkdir EROFS on backup, EEXIST on existing Docs, and create+rmdir
        assert_eq!(
            fix.fs.mkdir_impl(bk_attr.ino.0, "New").await.unwrap_err(),
            libc::EROFS
        );
        assert_eq!(
            fix.fs.mkdir_impl(INO_ROOT, "Docs").await.unwrap_err(),
            libc::EEXIST
        );
        let mk_attr = fix.fs.mkdir_impl(INO_ROOT, "Projects").await.unwrap();
        assert_eq!(mk_attr.kind, FileType::Directory);

        // rmdir EROFS on backup, ENOTEMPTY on Docs, ENOENT on missing, OK on Projects
        assert_eq!(
            fix.fs.rmdir_impl(bk_attr.ino.0, "x").await.unwrap_err(),
            libc::EROFS
        );
        assert_eq!(
            fix.fs.rmdir_impl(INO_ROOT, "Docs").await.unwrap_err(),
            libc::ENOTEMPTY
        );
        assert_eq!(
            fix.fs.rmdir_impl(INO_ROOT, "NoSuch").await.unwrap_err(),
            libc::ENOENT
        );
        fix.fs.rmdir_impl(INO_ROOT, "Projects").await.unwrap();

        // show_virtual_dirs = false
        let fix_no_virt = make_fs(&server.uri(), false).await;
        let names: Vec<String> = fix_no_virt
            .fs
            .readdir_impl(INO_ROOT)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.2)
            .collect();
        assert!(!names.contains(&".Trash".to_string()));
        fix.fs.temp_write.close_session(pend_sid).await;
    }
}
