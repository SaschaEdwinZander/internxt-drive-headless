use crate::fuse_filesystem::InternxtFsImpl;
use crate::fuse_io_diagnostics::FuseOpContext;
use crate::fuse_open_handles::NodeKind;
use chrono::{DateTime, Utc};
use drive_api::domain_model::{FileRecord, FolderRecord};
use fuser::{FileAttr, FileType, INodeNo};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const BLOCK_SIZE_STAT: u32 = 4096;

impl InternxtFsImpl {
    pub(crate) fn dir_attr(
        &self,
        ino: u64,
        read_only: bool,
        mtime: SystemTime,
        ctime: SystemTime,
    ) -> FileAttr {
        FileAttr {
            ino: INodeNo(ino),
            size: 0,
            blocks: 0,
            atime: mtime,
            mtime,
            ctime,
            crtime: ctime,
            kind: FileType::Directory,
            perm: if read_only { 0o555 } else { 0o755 },
            nlink: 2,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: BLOCK_SIZE_STAT,
            flags: 0,
        }
    }

    pub(crate) fn file_attr(
        &self,
        ino: u64,
        size: u64,
        read_only: bool,
        mtime: SystemTime,
        ctime: SystemTime,
    ) -> FileAttr {
        FileAttr {
            ino: INodeNo(ino),
            size,
            blocks: size.div_ceil(512),
            atime: mtime,
            mtime,
            ctime,
            crtime: ctime,
            kind: FileType::RegularFile,
            perm: if read_only { 0o444 } else { 0o644 },
            nlink: 1,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: BLOCK_SIZE_STAT,
            flags: 0,
        }
    }

    pub(crate) fn folder_attr(&self, ino: u64, f: &FolderRecord, read_only: bool) -> FileAttr {
        let mtime = parse_rfc3339_or_now(&f.updated_at);
        let ctime = parse_rfc3339_or_now(&f.created_at);
        self.dir_attr(ino, read_only, mtime, ctime)
    }

    pub(crate) async fn file_attr_live(
        &self,
        ino: u64,
        f: &FileRecord,
        read_only: bool,
    ) -> FileAttr {
        let mut size = f.size.max(0) as u64;
        let mut mtime = parse_rfc3339_or_now(&f.modification_time);
        let ctime = parse_rfc3339_or_now(&f.created_at);

        if let Some(sid) = self.handles.find_staging_for_ino(ino)
            && let Some(snap) = self.temp_write.snapshot(sid).await
        {
            size = snap.size;
            mtime = snap.mtime;
        }
        self.file_attr(ino, size, read_only, mtime, ctime)
    }

    pub(crate) async fn resolve_attr(&self, ino: u64) -> std::result::Result<FileAttr, i32> {
        let node = self.inodes.get(ino).ok_or(libc::ENOENT)?;
        match node {
            NodeKind::VirtualRoot => {
                if let Ok(Some(f)) = self
                    .repo
                    .get_folder(&self.primary_scope, &self.primary_root_uuid)
                    .await
                {
                    Ok(self.folder_attr(ino, &f, false))
                } else {
                    Ok(self.dir_attr(ino, false, UNIX_EPOCH, UNIX_EPOCH))
                }
            }
            NodeKind::VirtualTrashDir
            | NodeKind::VirtualBackupsDir
            | NodeKind::VirtualWorkspacesDir => {
                Ok(self.dir_attr(ino, true, SystemTime::now(), UNIX_EPOCH))
            }
            NodeKind::DriveFolder {
                scope,
                uuid,
                read_only,
            } => {
                let f = self
                    .repo
                    .get_folder(&scope, &uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("getattr")
                                .ino(ino)
                                .scope(&scope)
                                .uuid(&uuid),
                            e,
                        )
                    })?
                    .ok_or(libc::ENOENT)?;
                if f.status != "EXISTS" {
                    return Err(libc::ENOENT);
                }
                Ok(self.folder_attr(ino, &f, read_only))
            }
            NodeKind::DriveFile {
                scope,
                uuid,
                read_only,
            } => {
                let f = self
                    .repo
                    .get_file(&scope, &uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("getattr")
                                .ino(ino)
                                .scope(&scope)
                                .uuid(&uuid),
                            e,
                        )
                    })?
                    .ok_or(libc::ENOENT)?;
                if f.status != "EXISTS" {
                    return Err(libc::ENOENT);
                }
                Ok(self.file_attr_live(ino, &f, read_only).await)
            }
            NodeKind::PendingFile { session_id } => {
                let snap = self
                    .temp_write
                    .snapshot(session_id)
                    .await
                    .ok_or(libc::ENOENT)?;
                Ok(self.file_attr(ino, snap.size, false, snap.mtime, snap.mtime))
            }
            NodeKind::TrashedFolder { scope, uuid } => {
                let f = self
                    .repo
                    .get_folder(&scope, &uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("getattr")
                                .ino(ino)
                                .scope(&scope)
                                .uuid(&uuid),
                            e,
                        )
                    })?
                    .ok_or(libc::ENOENT)?;
                Ok(self.folder_attr(ino, &f, true))
            }
            NodeKind::TrashedFile { scope, uuid } => {
                let f = self
                    .repo
                    .get_file(&scope, &uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("getattr")
                                .ino(ino)
                                .scope(&scope)
                                .uuid(&uuid),
                            e,
                        )
                    })?
                    .ok_or(libc::ENOENT)?;
                Ok(self.file_attr(
                    ino,
                    f.size.max(0) as u64,
                    true,
                    parse_rfc3339_or_now(&f.modification_time),
                    parse_rfc3339_or_now(&f.created_at),
                ))
            }
        }
    }
}

pub(crate) fn parse_rfc3339_or_now(raw: &str) -> SystemTime {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| SystemTime::from(dt.with_timezone(&Utc)))
        .unwrap_or_else(|_| SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuse_filesystem::test_helpers::make_fs;
    use crate::fuse_open_handles::{INO_BACKUPS, INO_ROOT, INO_TRASH, INO_WORKSPACES, OpenHandle};
    use drive_api::api_dto::{DriveItemStatus, FileSyncDto, FolderSyncDto};
    use drive_api::domain_model::SCOPE_PERSONAL;
    use drive_api::metadata_repository::MetadataRepository;

    #[test]
    fn parses_valid_and_invalid_timestamps() {
        assert!(parse_rfc3339_or_now("2026-01-01T00:00:00Z") > UNIX_EPOCH);
        assert!(parse_rfc3339_or_now("not-a-timestamp") > UNIX_EPOCH);
    }

    #[tokio::test]
    async fn resolves_attributes_for_all_node_kinds() {
        let fix = make_fs("http://127.0.0.1:9", true).await;

        assert_eq!(
            fix.fs.resolve_attr(INO_ROOT).await.unwrap().kind,
            FileType::Directory
        );
        assert_eq!(fix.fs.resolve_attr(INO_TRASH).await.unwrap().perm, 0o555);
        assert_eq!(fix.fs.resolve_attr(INO_BACKUPS).await.unwrap().perm, 0o555);
        assert_eq!(
            fix.fs.resolve_attr(INO_WORKSPACES).await.unwrap().perm,
            0o555
        );
        assert_eq!(
            fix.fs.resolve_attr(999_999).await.unwrap_err(),
            libc::ENOENT
        );

        fix.repo
            .upsert_folders(
                SCOPE_PERSONAL,
                &[
                    FolderSyncDto {
                        uuid: "dir-ok".into(),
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
                        uuid: "dir-tr".into(),
                        r#type: "folder".into(),
                        parent_uuid: Some("root-1".into()),
                        bucket: None,
                        user_id: 1,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "OldDir".into(),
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
                        uuid: "file-ok".into(),
                        file_id: Some("fid-1".into()),
                        r#type: "txt".into(),
                        size: 12,
                        bucket: "b".into(),
                        folder_uuid: "root-1".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "note".into(),
                        status: DriveItemStatus::Exists,
                    },
                    FileSyncDto {
                        uuid: "file-tr".into(),
                        file_id: Some("fid-2".into()),
                        r#type: "txt".into(),
                        size: 5,
                        bucket: "b".into(),
                        folder_uuid: "root-1".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "old".into(),
                        status: DriveItemStatus::Trashed,
                    },
                ],
            )
            .await
            .unwrap();

        let dir_ino = fix
            .fs
            .inodes
            .get_or_insert_folder(SCOPE_PERSONAL, "dir-ok", false);
        assert_eq!(fix.fs.resolve_attr(dir_ino).await.unwrap().perm, 0o755);

        let dir_tr_as_active = fix
            .fs
            .inodes
            .get_or_insert_folder(SCOPE_PERSONAL, "dir-tr", false);
        assert_eq!(
            fix.fs.resolve_attr(dir_tr_as_active).await.unwrap_err(),
            libc::ENOENT
        );

        let f_ino = fix
            .fs
            .inodes
            .get_or_insert_file(SCOPE_PERSONAL, "file-ok", false);
        assert_eq!(fix.fs.resolve_attr(f_ino).await.unwrap().size, 12);

        // Live staging overrides size
        let db_file = fix
            .repo
            .get_file(SCOPE_PERSONAL, "file-ok")
            .await
            .unwrap()
            .unwrap();
        let sid = fix
            .fs
            .temp_write
            .open_existing(&db_file, true)
            .await
            .unwrap();
        let fh = fix.fs.handles.insert(OpenHandle {
            ino: f_ino,
            scope: SCOPE_PERSONAL.into(),
            read_only: false,
            staging_session_id: Some(sid),
            file_record: Some(db_file),
            flush_failed: false,
        });
        assert_eq!(fix.fs.resolve_attr(f_ino).await.unwrap().size, 0);
        fix.fs.handles.remove(fh);
        fix.fs.temp_write.close_session(sid).await;

        let f_tr_as_active = fix
            .fs
            .inodes
            .get_or_insert_file(SCOPE_PERSONAL, "file-tr", false);
        assert_eq!(
            fix.fs.resolve_attr(f_tr_as_active).await.unwrap_err(),
            libc::ENOENT
        );

        let tf_ino = fix
            .fs
            .inodes
            .get_or_insert_trashed_folder(SCOPE_PERSONAL, "dir-tr");
        assert_eq!(fix.fs.resolve_attr(tf_ino).await.unwrap().perm, 0o555);
        let tfile_ino = fix
            .fs
            .inodes
            .get_or_insert_trashed_file(SCOPE_PERSONAL, "file-tr");
        assert_eq!(fix.fs.resolve_attr(tfile_ino).await.unwrap().size, 5);

        let pend_sid = fix
            .fs
            .temp_write
            .create_new(SCOPE_PERSONAL, "root-1", "p.txt")
            .await
            .unwrap();
        let p_ino = fix.fs.inodes.get_or_insert_pending(pend_sid);
        assert_eq!(fix.fs.resolve_attr(p_ino).await.unwrap().size, 0);
        fix.fs.temp_write.close_session(pend_sid).await;
        assert_eq!(fix.fs.resolve_attr(p_ino).await.unwrap_err(), libc::ENOENT);
    }
}
