use crate::fuse_filesystem::InternxtFsImpl;
use crate::fuse_io_diagnostics::FuseOpContext;
use crate::fuse_open_handles::{NodeKind, OpenHandle};
use chrono::{DateTime, SecondsFormat, Utc};
use drive_api::domain_model::split_filename;
use fuser::{FileAttr, TimeOrNow};
use std::time::{Duration, Instant, SystemTime};
use tracing::warn;

impl InternxtFsImpl {
    pub(crate) async fn commit_and_promote(
        &self,
        op: &'static str,
        ino: u64,
        fh: Option<u64>,
        session_id: u64,
        scope: &str,
    ) -> std::result::Result<(), i32> {
        let mut ctx = FuseOpContext::new(op)
            .ino(ino)
            .scope(scope)
            .session_id(session_id);
        if let Some(fh_val) = fh {
            ctx = ctx.fh(fh_val);
        }
        let target = self
            .get_target(scope)
            .ok_or_else(|| self.log_missing_target(ctx.clone()))?;
        let _scope_lock = self
            .acquire_scope_operation_lock(scope)
            .await
            .map_err(|error| self.map_app_error(ctx.clone(), error))?;
        match self
            .temp_write
            .commit(
                session_id,
                &target,
                self.repo.as_ref(),
                self.read_cache.as_ref(),
            )
            .await
        {
            Ok(Some(dto)) => {
                if matches!(self.inodes.get(ino), Some(NodeKind::PendingFile { .. })) {
                    self.inodes.promote_pending_to_file(
                        session_id,
                        &target.scope,
                        &dto.uuid,
                        target.read_only,
                    );
                }
                self.log_io_lifecycle(ctx.uuid(&dto.uuid), "committed staged file");
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(e) => Err(self.map_app_error(ctx, e)),
        }
    }

    pub(crate) async fn setattr_impl(
        &self,
        ino: u64,
        size: Option<u64>,
        mtime: Option<TimeOrNow>,
        fh: Option<u64>,
    ) -> std::result::Result<FileAttr, i32> {
        let node = self.inodes.get(ino).ok_or(libc::ENOENT)?;
        let _scope_lock = if let NodeKind::DriveFile { scope, .. } = &node {
            self.acquire_scope_operation_lock(scope)
                .await
                .map_err(|error| {
                    self.map_app_error(FuseOpContext::new("setattr").ino(ino).scope(scope), error)
                })?
        } else {
            None
        };

        if let Some(new_size) = size {
            let mut handled = false;
            let active_sid = fh
                .and_then(|h| self.handles.get(h))
                .and_then(|oh| oh.staging_session_id)
                .or_else(|| self.handles.find_staging_for_ino(ino));

            if let Some(sid) = active_sid {
                let snap = self.temp_write.snapshot(sid).await.ok_or(libc::ENOENT)?;
                let target = self.get_target(&snap.scope).ok_or_else(|| {
                    self.log_missing_target(
                        FuseOpContext::new("setattr")
                            .ino(ino)
                            .scope(&snap.scope)
                            .session_id(sid),
                    )
                })?;
                self.temp_write
                    .truncate(sid, &target, new_size)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("setattr")
                                .ino(ino)
                                .scope(&snap.scope)
                                .session_id(sid),
                            e,
                        )
                    })?;
                handled = true;
            } else if let NodeKind::PendingFile { session_id } = node {
                let snap = self
                    .temp_write
                    .snapshot(session_id)
                    .await
                    .ok_or(libc::ENOENT)?;
                let target = self.get_target(&snap.scope).ok_or_else(|| {
                    self.log_missing_target(
                        FuseOpContext::new("setattr")
                            .ino(ino)
                            .scope(&snap.scope)
                            .session_id(session_id),
                    )
                })?;
                self.temp_write
                    .truncate(session_id, &target, new_size)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("setattr")
                                .ino(ino)
                                .scope(&snap.scope)
                                .session_id(session_id),
                            e,
                        )
                    })?;
                handled = true;
            }

            if !handled {
                match &node {
                    NodeKind::DriveFile {
                        scope,
                        uuid,
                        read_only,
                    } => {
                        if *read_only {
                            return Err(libc::EROFS);
                        }
                        let target = self.get_target(scope).ok_or_else(|| {
                            self.log_missing_target(
                                FuseOpContext::new("setattr")
                                    .ino(ino)
                                    .scope(scope)
                                    .uuid(uuid),
                            )
                        })?;
                        let rec = self
                            .repo
                            .get_file(scope, uuid)
                            .await
                            .map_err(|e| {
                                self.map_app_error(
                                    FuseOpContext::new("setattr")
                                        .ino(ino)
                                        .scope(scope)
                                        .uuid(uuid),
                                    e,
                                )
                            })?
                            .ok_or(libc::ENOENT)?;

                        if new_size == 0 {
                            let old_fid = rec.file_id.clone();
                            let old_bucket = rec.bucket.clone();
                            let dto = target
                                .drive_client
                                .override_file(uuid, None, 0, None)
                                .await
                                .map_err(|e| {
                                    self.map_app_error(
                                        FuseOpContext::new("setattr")
                                            .ino(ino)
                                            .scope(scope)
                                            .uuid(uuid),
                                        e,
                                    )
                                })?;
                            self.repo.upsert_files(scope, &[dto]).await.map_err(|e| {
                                self.map_app_error(
                                    FuseOpContext::new("setattr")
                                        .ino(ino)
                                        .scope(scope)
                                        .uuid(uuid),
                                    e,
                                )
                            })?;
                            if !old_fid.is_empty() {
                                self.read_cache.invalidate_file(&old_fid);
                                let _ = target
                                    .drive_client
                                    .delete_file_content(&old_bucket, &old_fid)
                                    .await;
                            }
                        } else {
                            let sid =
                                self.temp_write
                                    .open_existing(&rec, false)
                                    .await
                                    .map_err(|e| {
                                        self.map_app_error(
                                            FuseOpContext::new("setattr")
                                                .ino(ino)
                                                .scope(scope)
                                                .uuid(uuid),
                                            e,
                                        )
                                    })?;
                            let op_res = async {
                                self.temp_write.truncate(sid, &target, new_size).await?;
                                self.temp_write
                                    .commit(
                                        sid,
                                        &target,
                                        self.repo.as_ref(),
                                        self.read_cache.as_ref(),
                                    )
                                    .await
                            }
                            .await;
                            self.temp_write.close_session(sid).await;
                            op_res.map_err(|e| {
                                self.map_app_error(
                                    FuseOpContext::new("setattr")
                                        .ino(ino)
                                        .scope(scope)
                                        .uuid(uuid)
                                        .session_id(sid),
                                    e,
                                )
                            })?;
                        }
                    }
                    _ => return Err(libc::EROFS),
                }
            }
        }

        if let Some(mt) = mtime {
            let sys_time = match mt {
                TimeOrNow::SpecificTime(t) => t,
                TimeOrNow::Now => SystemTime::now(),
            };
            if let Some(sid) = fh
                .and_then(|h| self.handles.get(h))
                .and_then(|oh| oh.staging_session_id)
                .or_else(|| self.handles.find_staging_for_ino(ino))
                .or(match &node {
                    NodeKind::PendingFile { session_id } => Some(*session_id),
                    _ => None,
                })
            {
                self.temp_write.set_mtime(sid, sys_time).await;
            } else if let NodeKind::DriveFile {
                scope,
                uuid,
                read_only,
            } = &node
                && !*read_only
            {
                let dt: DateTime<Utc> = sys_time.into();
                let iso = dt.to_rfc3339_opts(SecondsFormat::Millis, true);
                if let Err(e) = self.repo.update_file_mtime(scope, uuid, &iso).await {
                    if self.options.ignore_metadata_errors && size.is_none() {
                        warn!(
                            ino,
                            scope,
                            uuid,
                            error = %e,
                            "Ignoring metadata mtime update error (--ignore-metadata-errors)"
                        );
                    } else {
                        return Err(self.map_app_error(
                            FuseOpContext::new("setattr")
                                .ino(ino)
                                .scope(scope)
                                .uuid(uuid),
                            e,
                        ));
                    }
                }
            }
        }

        self.resolve_attr(ino).await
    }

    pub(crate) async fn unlink_impl(
        &self,
        parent: u64,
        name_str: &str,
    ) -> std::result::Result<(), i32> {
        let (scope, parent_uuid, read_only) = self.resolve_dir_scope(parent).await?;
        if read_only {
            return Err(libc::EROFS);
        }

        if let Some(snap) = self
            .temp_write
            .find_pending_create(&scope, &parent_uuid, name_str)
            .await
        {
            self.inodes.remove_pending(snap.session_id);
            self.temp_write.close_session(snap.session_id).await;
            self.log_io_lifecycle(
                FuseOpContext::new("unlink")
                    .ino(parent)
                    .name(name_str)
                    .scope(&scope)
                    .session_id(snap.session_id),
                "unlinked pending file",
            );
            return Ok(());
        }

        let target = self.get_target(&scope).ok_or_else(|| {
            self.log_missing_target(
                FuseOpContext::new("unlink")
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
                    FuseOpContext::new("unlink")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope),
                    error,
                )
            })?;
        let file = match self
            .repo
            .find_child_file(&scope, &parent_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("unlink")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&parent_uuid),
                    e,
                )
            })? {
            Some(f) => f,
            None => {
                if self
                    .repo
                    .find_child_folder(&scope, &parent_uuid, name_str)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("unlink")
                                .ino(parent)
                                .name(name_str)
                                .scope(&scope)
                                .uuid(&parent_uuid),
                            e,
                        )
                    })?
                    .is_some()
                {
                    return Err(libc::EISDIR);
                }
                return Err(libc::ENOENT);
            }
        };

        target
            .drive_client
            .move_to_trash("file", &file.uuid)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("unlink")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&file.uuid),
                    e,
                )
            })?;
        self.repo
            .mark_file_status(&scope, &file.uuid, "TRASHED")
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("unlink")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&file.uuid),
                    e,
                )
            })?;
        self.inodes.remove_file(&scope, &file.uuid);
        if !file.file_id.is_empty() {
            self.read_cache.invalidate_file(&file.file_id);
        }
        self.log_io_lifecycle(
            FuseOpContext::new("unlink")
                .ino(parent)
                .name(name_str)
                .scope(&scope)
                .uuid(&file.uuid),
            "trashed file",
        );
        Ok(())
    }

    pub(crate) async fn rename_impl(
        &self,
        parent: u64,
        src_name: &str,
        newparent: u64,
        dst_name: &str,
        noreplace: bool,
    ) -> std::result::Result<(), i32> {
        let (src_scope, src_parent_uuid, src_ro) = self.resolve_dir_scope(parent).await?;
        let (dst_scope, dst_parent_uuid, dst_ro) = self.resolve_dir_scope(newparent).await?;
        if src_ro || dst_ro {
            return Err(libc::EROFS);
        }
        if src_scope != dst_scope {
            return Err(libc::EXDEV);
        }
        let target = self.get_target(&src_scope).ok_or_else(|| {
            self.log_missing_target(
                FuseOpContext::new("rename")
                    .ino(parent)
                    .name(src_name)
                    .scope(&src_scope),
            )
        })?;
        let _scope_lock = self
            .acquire_scope_operation_lock(&src_scope)
            .await
            .map_err(|error| {
                self.map_app_error(
                    FuseOpContext::new("rename")
                        .ino(parent)
                        .name(src_name)
                        .scope(&src_scope),
                    error,
                )
            })?;

        let dst_existing_folder = self
            .repo
            .find_child_folder(&dst_scope, &dst_parent_uuid, dst_name)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rename")
                        .ino(newparent)
                        .name(dst_name)
                        .scope(&dst_scope)
                        .uuid(&dst_parent_uuid),
                    e,
                )
            })?;
        let dst_existing_file = self
            .repo
            .find_child_file(&dst_scope, &dst_parent_uuid, dst_name)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rename")
                        .ino(newparent)
                        .name(dst_name)
                        .scope(&dst_scope)
                        .uuid(&dst_parent_uuid),
                    e,
                )
            })?;

        if noreplace && (dst_existing_folder.is_some() || dst_existing_file.is_some()) {
            return Err(libc::EEXIST);
        }

        if let Some(src_folder) = self
            .repo
            .find_child_folder(&src_scope, &src_parent_uuid, src_name)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rename")
                        .ino(parent)
                        .name(src_name)
                        .scope(&src_scope)
                        .uuid(&src_parent_uuid),
                    e,
                )
            })?
        {
            if dst_existing_file.is_some() || dst_existing_folder.is_some() {
                return Err(libc::EEXIST);
            }
            if src_parent_uuid != dst_parent_uuid {
                let dto = target
                    .drive_client
                    .move_folder(&src_folder.uuid, &dst_parent_uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(parent)
                                .name(src_name)
                                .scope(&src_scope)
                                .uuid(&src_folder.uuid),
                            e,
                        )
                    })?;
                self.repo
                    .upsert_folders(&src_scope, &[dto])
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(parent)
                                .name(src_name)
                                .scope(&src_scope)
                                .uuid(&src_folder.uuid),
                            e,
                        )
                    })?;
            }
            if src_name != dst_name {
                let dto = target
                    .drive_client
                    .rename_folder(&src_folder.uuid, dst_name)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(parent)
                                .name(dst_name)
                                .scope(&src_scope)
                                .uuid(&src_folder.uuid),
                            e,
                        )
                    })?;
                self.repo
                    .upsert_folders(&src_scope, &[dto])
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(parent)
                                .name(dst_name)
                                .scope(&src_scope)
                                .uuid(&src_folder.uuid),
                            e,
                        )
                    })?;
            }
            return Ok(());
        }

        if let Some(src_file) = self
            .repo
            .find_child_file(&src_scope, &src_parent_uuid, src_name)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("rename")
                        .ino(parent)
                        .name(src_name)
                        .scope(&src_scope)
                        .uuid(&src_parent_uuid),
                    e,
                )
            })?
        {
            if dst_existing_folder.is_some() {
                return Err(libc::EISDIR);
            }
            if let Some(existing_dst) = dst_existing_file
                && existing_dst.uuid != src_file.uuid
            {
                target
                    .drive_client
                    .move_to_trash("file", &existing_dst.uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(newparent)
                                .name(dst_name)
                                .scope(&dst_scope)
                                .uuid(&existing_dst.uuid),
                            e,
                        )
                    })?;
                self.repo
                    .mark_file_status(&dst_scope, &existing_dst.uuid, "TRASHED")
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(newparent)
                                .name(dst_name)
                                .scope(&dst_scope)
                                .uuid(&existing_dst.uuid),
                            e,
                        )
                    })?;
                self.inodes.remove_file(&dst_scope, &existing_dst.uuid);
                if !existing_dst.file_id.is_empty() {
                    self.read_cache.invalidate_file(&existing_dst.file_id);
                }
            }

            if src_parent_uuid != dst_parent_uuid {
                target
                    .drive_client
                    .move_file(&src_file.uuid, &dst_parent_uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(parent)
                                .name(src_name)
                                .scope(&src_scope)
                                .uuid(&src_file.uuid),
                            e,
                        )
                    })?;
                self.repo
                    .update_file_folder(&src_scope, &src_file.uuid, &dst_parent_uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(parent)
                                .name(src_name)
                                .scope(&src_scope)
                                .uuid(&src_file.uuid),
                            e,
                        )
                    })?;
            }
            if src_name != dst_name {
                let (plain, ext) = split_filename(dst_name);
                let dto = target
                    .drive_client
                    .rename_file(&src_file.uuid, &plain, &ext)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(newparent)
                                .name(dst_name)
                                .scope(&src_scope)
                                .uuid(&src_file.uuid),
                            e,
                        )
                    })?;
                self.repo
                    .upsert_files(&src_scope, &[dto])
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(newparent)
                                .name(dst_name)
                                .scope(&src_scope)
                                .uuid(&src_file.uuid),
                            e,
                        )
                    })?;
            }
            self.log_io_lifecycle(
                FuseOpContext::new("rename")
                    .ino(newparent)
                    .name(dst_name)
                    .scope(&dst_scope)
                    .uuid(&src_file.uuid),
                "renamed committed file",
            );
            return Ok(());
        }

        if let Some(snap) = self
            .temp_write
            .find_pending_create(&src_scope, &src_parent_uuid, src_name)
            .await
        {
            if dst_existing_folder.is_some() {
                return Err(libc::EISDIR);
            }
            if let Some(existing_dst) = dst_existing_file {
                target
                    .drive_client
                    .move_to_trash("file", &existing_dst.uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(newparent)
                                .name(dst_name)
                                .scope(&dst_scope)
                                .uuid(&existing_dst.uuid)
                                .session_id(snap.session_id),
                            e,
                        )
                    })?;
                self.repo
                    .mark_file_status(&dst_scope, &existing_dst.uuid, "TRASHED")
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("rename")
                                .ino(newparent)
                                .name(dst_name)
                                .scope(&dst_scope)
                                .uuid(&existing_dst.uuid)
                                .session_id(snap.session_id),
                            e,
                        )
                    })?;
                self.inodes.remove_file(&dst_scope, &existing_dst.uuid);
                if !existing_dst.file_id.is_empty() {
                    self.read_cache.invalidate_file(&existing_dst.file_id);
                }
            }
            if let Some(dst_pending) = self
                .temp_write
                .find_pending_create(&dst_scope, &dst_parent_uuid, dst_name)
                .await
                && dst_pending.session_id != snap.session_id
            {
                if noreplace {
                    return Err(libc::EEXIST);
                }
                self.inodes.remove_pending(dst_pending.session_id);
                self.temp_write.close_session(dst_pending.session_id).await;
            }
            self.temp_write
                .update_location(snap.session_id, &dst_parent_uuid, dst_name)
                .await;
            self.log_io_lifecycle(
                FuseOpContext::new("rename")
                    .ino(newparent)
                    .name(dst_name)
                    .scope(&dst_scope)
                    .session_id(snap.session_id),
                "renamed pending file",
            );
            return Ok(());
        }

        Err(libc::ENOENT)
    }

    pub(crate) async fn create_impl(
        &self,
        parent: u64,
        name_str: &str,
    ) -> std::result::Result<(FileAttr, u64), i32> {
        let (scope, parent_uuid, read_only) = self.resolve_dir_scope(parent).await?;
        if read_only {
            return Err(libc::EROFS);
        }

        if let Some(existing) = self
            .repo
            .find_child_file(&scope, &parent_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("create")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&parent_uuid),
                    e,
                )
            })?
        {
            let ino = self
                .inodes
                .get_or_insert_file(&scope, &existing.uuid, false);
            let sid = self
                .temp_write
                .open_existing(&existing, true)
                .await
                .map_err(|e| {
                    self.map_app_error(
                        FuseOpContext::new("create")
                            .ino(ino)
                            .name(name_str)
                            .scope(&scope)
                            .uuid(&existing.uuid),
                        e,
                    )
                })?;
            let existing_uuid = existing.uuid.clone();
            let fh = self.handles.insert(OpenHandle {
                ino,
                scope: scope.clone(),
                read_only: false,
                staging_session_id: Some(sid),
                file_record: Some(existing),
                flush_failed: false,
            });
            self.log_io_lifecycle(
                FuseOpContext::new("create")
                    .ino(ino)
                    .fh(fh)
                    .name(name_str)
                    .scope(&scope)
                    .uuid(&existing_uuid)
                    .session_id(sid),
                "opened existing file for truncate-create",
            );
            let attr = self.resolve_attr(ino).await?;
            return Ok((attr, fh));
        }

        let sid = self
            .temp_write
            .create_new(&scope, &parent_uuid, name_str)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("create")
                        .ino(parent)
                        .name(name_str)
                        .scope(&scope)
                        .uuid(&parent_uuid),
                    e,
                )
            })?;
        let ino = self.inodes.get_or_insert_pending(sid);
        let fh = self.handles.insert(OpenHandle {
            ino,
            scope: scope.clone(),
            read_only: false,
            staging_session_id: Some(sid),
            file_record: None,
            flush_failed: false,
        });
        self.log_io_lifecycle(
            FuseOpContext::new("create")
                .ino(ino)
                .fh(fh)
                .name(name_str)
                .scope(&scope)
                .session_id(sid),
            "created pending file",
        );
        let attr = self.resolve_attr(ino).await?;
        Ok((attr, fh))
    }

    pub(crate) async fn open_impl(
        &self,
        ino: u64,
        want_write: bool,
        truncate: bool,
    ) -> std::result::Result<u64, i32> {
        match self.inodes.get(ino).ok_or(libc::ENOENT)? {
            NodeKind::PendingFile { session_id } => {
                let snap = self
                    .temp_write
                    .snapshot(session_id)
                    .await
                    .ok_or(libc::ENOENT)?;
                if truncate {
                    let target = self.get_target(&snap.scope).ok_or_else(|| {
                        self.log_missing_target(
                            FuseOpContext::new("open")
                                .ino(ino)
                                .scope(&snap.scope)
                                .session_id(session_id),
                        )
                    })?;
                    self.temp_write
                        .truncate(session_id, &target, 0)
                        .await
                        .map_err(|e| {
                            self.map_app_error(
                                FuseOpContext::new("open")
                                    .ino(ino)
                                    .scope(&snap.scope)
                                    .session_id(session_id),
                                e,
                            )
                        })?;
                }
                let fh = self.handles.insert(OpenHandle {
                    ino,
                    scope: snap.scope.clone(),
                    read_only: false,
                    staging_session_id: Some(session_id),
                    file_record: None,
                    flush_failed: false,
                });
                self.log_io_lifecycle(
                    FuseOpContext::new("open")
                        .ino(ino)
                        .fh(fh)
                        .scope(&snap.scope)
                        .session_id(session_id),
                    "opened pending file",
                );
                Ok(fh)
            }
            NodeKind::DriveFile {
                scope,
                uuid,
                read_only,
            } => {
                if read_only && (want_write || truncate) {
                    return Err(libc::EROFS);
                }
                let rec = self
                    .repo
                    .get_file(&scope, &uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("open")
                                .ino(ino)
                                .scope(&scope)
                                .uuid(&uuid),
                            e,
                        )
                    })?
                    .ok_or(libc::ENOENT)?;
                if rec.status != "EXISTS" {
                    return Err(libc::ENOENT);
                }

                let staging_session_id = if want_write || truncate {
                    if let Some(existing_sid) = self.handles.find_staging_for_ino(ino) {
                        if truncate {
                            let target = self.get_target(&scope).ok_or_else(|| {
                                self.log_missing_target(
                                    FuseOpContext::new("open")
                                        .ino(ino)
                                        .scope(&scope)
                                        .uuid(&uuid)
                                        .session_id(existing_sid),
                                )
                            })?;
                            self.temp_write
                                .truncate(existing_sid, &target, 0)
                                .await
                                .map_err(|e| {
                                    self.map_app_error(
                                        FuseOpContext::new("open")
                                            .ino(ino)
                                            .scope(&scope)
                                            .uuid(&uuid)
                                            .session_id(existing_sid),
                                        e,
                                    )
                                })?;
                        }
                        Some(existing_sid)
                    } else {
                        let sid = self
                            .temp_write
                            .open_existing(&rec, truncate)
                            .await
                            .map_err(|e| {
                                self.map_app_error(
                                    FuseOpContext::new("open")
                                        .ino(ino)
                                        .scope(&scope)
                                        .uuid(&uuid),
                                    e,
                                )
                            })?;
                        Some(sid)
                    }
                } else {
                    self.handles.find_staging_for_ino(ino)
                };

                let fh = self.handles.insert(OpenHandle {
                    ino,
                    scope: scope.clone(),
                    read_only,
                    staging_session_id,
                    file_record: Some(rec),
                    flush_failed: false,
                });
                let mut ctx = FuseOpContext::new("open")
                    .ino(ino)
                    .fh(fh)
                    .scope(&scope)
                    .uuid(&uuid);
                if let Some(sid) = staging_session_id {
                    ctx = ctx.session_id(sid);
                }
                self.log_io_lifecycle(ctx, if want_write { "opened rw" } else { "opened ro" });
                Ok(fh)
            }
            NodeKind::TrashedFile { scope, uuid } => {
                if want_write || truncate {
                    return Err(libc::EROFS);
                }
                let rec = self
                    .repo
                    .get_file(&scope, &uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("open")
                                .ino(ino)
                                .scope(&scope)
                                .uuid(&uuid),
                            e,
                        )
                    })?
                    .ok_or(libc::ENOENT)?;
                let fh = self.handles.insert(OpenHandle {
                    ino,
                    scope,
                    read_only: true,
                    staging_session_id: None,
                    file_record: Some(rec),
                    flush_failed: false,
                });
                Ok(fh)
            }
            NodeKind::VirtualRoot
            | NodeKind::VirtualTrashDir
            | NodeKind::VirtualBackupsDir
            | NodeKind::VirtualWorkspacesDir
            | NodeKind::DriveFolder { .. }
            | NodeKind::TrashedFolder { .. } => Err(libc::EISDIR),
        }
    }

    pub(crate) async fn read_impl(
        &self,
        ino: u64,
        fh: u64,
        off: u64,
        size: u32,
    ) -> std::result::Result<Vec<u8>, i32> {
        let handle = self.handles.get(fh).ok_or(libc::EBADF)?;
        let target = self.get_target(&handle.scope).ok_or_else(|| {
            self.log_missing_target(
                FuseOpContext::new("read")
                    .ino(ino)
                    .fh(fh)
                    .scope(&handle.scope),
            )
        })?;

        if let Some(sid) = handle.staging_session_id {
            return self
                .temp_write
                .read(sid, &target, self.read_cache.as_ref(), off, size as usize)
                .await
                .map_err(|e| {
                    self.map_app_error(
                        FuseOpContext::new("read")
                            .ino(ino)
                            .fh(fh)
                            .scope(&handle.scope)
                            .session_id(sid),
                        e,
                    )
                });
        }

        let rec = match handle.file_record {
            Some(r) => r,
            None => match self.inodes.get(ino) {
                Some(NodeKind::DriveFile { scope, uuid, .. })
                | Some(NodeKind::TrashedFile { scope, uuid }) => self
                    .repo
                    .get_file(&scope, &uuid)
                    .await
                    .map_err(|e| {
                        self.map_app_error(
                            FuseOpContext::new("read")
                                .ino(ino)
                                .fh(fh)
                                .scope(&scope)
                                .uuid(&uuid),
                            e,
                        )
                    })?
                    .ok_or(libc::ENOENT)?,
                _ => return Err(libc::ENOENT),
            },
        };

        if rec.size <= 0 || rec.file_id.is_empty() || off >= rec.size as u64 {
            return Ok(Vec::new());
        }

        let bucket = if rec.bucket.is_empty() {
            target.bucket.as_str()
        } else {
            rec.bucket.as_str()
        };
        let cache_version = format!("{}:{}", rec.updated_at, rec.size);
        self.read_cache
            .read_range(
                target.bridge_client.clone(),
                &target.bridge_creds,
                &target.mnemonic,
                bucket,
                &rec.file_id,
                &cache_version,
                rec.size as u64,
                off,
                size as usize,
            )
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("read")
                        .ino(ino)
                        .fh(fh)
                        .scope(&handle.scope)
                        .uuid(&rec.uuid),
                    e,
                )
            })
    }

    pub(crate) async fn write_impl(
        &self,
        fh: u64,
        off: u64,
        data: &[u8],
    ) -> std::result::Result<usize, i32> {
        let handle = self.handles.get(fh).ok_or(libc::EBADF)?;
        if handle.read_only {
            return Err(libc::EROFS);
        }
        let sid = handle.staging_session_id.ok_or(libc::EACCES)?;
        let target = self.get_target(&handle.scope).ok_or_else(|| {
            self.log_missing_target(
                FuseOpContext::new("write")
                    .ino(handle.ino)
                    .fh(fh)
                    .scope(&handle.scope)
                    .session_id(sid),
            )
        })?;
        self.temp_write
            .write(sid, &target, off, data)
            .await
            .map_err(|e| {
                self.map_app_error(
                    FuseOpContext::new("write")
                        .ino(handle.ino)
                        .fh(fh)
                        .scope(&handle.scope)
                        .session_id(sid),
                    e,
                )
            })
    }

    pub(crate) async fn flush_impl(&self, ino: u64, fh: u64) -> std::result::Result<(), i32> {
        let Some(handle) = self.handles.get(fh) else {
            return Ok(());
        };
        if !self.options.sync_on_close {
            if let Some(sid) = handle.staging_session_id {
                self.log_io_lifecycle(
                    FuseOpContext::new("flush")
                        .ino(ino)
                        .fh(fh)
                        .scope(&handle.scope)
                        .session_id(sid),
                    "deferred commit to release (sync_on_close=false)",
                );
            }
            return Ok(());
        }
        if let Some(sid) = handle.staging_session_id {
            if let Err(errno) = self
                .commit_and_promote("flush", ino, Some(fh), sid, &handle.scope)
                .await
            {
                self.handles.mark_flush_failed(fh);
                return Err(errno);
            }
            if let Some(NodeKind::DriveFile { scope, uuid, .. }) = self.inodes.get(ino)
                && let Ok(Some(rec)) = self.repo.get_file(&scope, &uuid).await
            {
                self.handles.update_record(fh, rec);
            }
        }
        Ok(())
    }

    pub(crate) async fn fsync_impl(&self, ino: u64, fh: u64) -> std::result::Result<(), i32> {
        let Some(handle) = self.handles.get(fh) else {
            return Ok(());
        };
        if let Some(sid) = handle.staging_session_id {
            self.commit_and_promote("fsync", ino, Some(fh), sid, &handle.scope)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn release_impl(&self, ino: u64, fh: u64) {
        let Some(handle) = self.handles.remove(fh) else {
            return;
        };
        if let Some(sid) = handle.staging_session_id {
            if handle.flush_failed {
                warn!(
                    ino,
                    fh,
                    sid,
                    scope = %handle.scope,
                    "Skipping duplicate commit on release after failed flush"
                );
            } else if let Err(errno) = self
                .commit_and_promote("release", ino, Some(fh), sid, &handle.scope)
                .await
            {
                warn!(
                    ino,
                    fh,
                    sid,
                    errno,
                    scope = %handle.scope,
                    "Commit on release failed"
                );
            }
            if self.handles.count_using_session(sid) == 0 {
                self.temp_write.close_session(sid).await;
                if matches!(
                    self.inodes.get(ino),
                    Some(NodeKind::PendingFile { session_id }) if session_id == sid
                ) {
                    self.inodes.remove_pending(sid);
                }
                self.log_io_lifecycle(
                    FuseOpContext::new("release")
                        .ino(ino)
                        .fh(fh)
                        .scope(&handle.scope)
                        .session_id(sid),
                    "closed staging session",
                );
            }
        }
    }

    pub(crate) async fn statfs_impl(&self) -> (u64, u64) {
        let mut guard = self.statfs_cache.lock().await;
        if let Some((at, max_b, used_b)) = *guard
            && at.elapsed() < Duration::from_secs(30)
        {
            return (max_b, used_b);
        }
        let target = self.get_target(&self.primary_scope);
        let (max_b, used_b) = if let Some(t) = target {
            let lim = t
                .drive_client
                .get_limit()
                .await
                .map(|l| l.max_space_bytes)
                .unwrap_or(10 * 1024 * 1024 * 1024);
            let usage = t
                .drive_client
                .get_usage()
                .await
                .map(|u| u.total)
                .unwrap_or(0);
            (lim, usage)
        } else {
            (10 * 1024 * 1024 * 1024, 0)
        };
        *guard = Some((Instant::now(), max_b, used_b));
        (max_b, used_b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuse_filesystem::test_helpers::{BUCKET_ID, MNEMONIC, make_fs};
    use crate::fuse_open_handles::{INO_ROOT, INO_TRASH};
    use drive_api::api_dto::{DriveItemStatus, FileSyncDto, FolderSyncDto};
    use drive_api::crypto::aes_ctr_cipher::CtrStreamCipher;
    use drive_api::crypto::file_key_derivation::{generate_file_key, shard_hash_bytes};
    use drive_api::domain_model::SCOPE_PERSONAL;
    use drive_api::metadata_repository::MetadataRepository;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn exercises_full_file_lifecycle_read_write_setattr_unlink_rename_and_statfs() {
        let server = MockServer::start().await;

        // Statfs mocks
        Mock::given(method("GET"))
            .and(path("/users/limit"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "maxSpaceBytes": 2_000_000_000u64
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "total": 123_456u64, "drive": 123_456u64, "backup": 0, "mail": 0
            })))
            .mount(&server)
            .await;

        // Bridge upload mocks (used by commit on flush/release/setattr)
        let put_url = format!("{}/s3/up", server.uri());
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{BUCKET_ID}/files/start")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{"uuid": "su-1", "url": put_url}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/s3/up"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{BUCKET_ID}/files/finish")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "new-bridge-fid"
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(|req: &wiremock::Request| {
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                ResponseTemplate::new(201).set_body_json(serde_json::json!({
                    "uuid": "created-file-1",
                    "fileId": body["fileId"],
                    "type": body["type"],
                    "size": body["size"],
                    "bucket": BUCKET_ID,
                    "folderUuid": body["folderUuid"],
                    "userId": 1,
                    "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                    "plainName": body["plainName"],
                    "status": "EXISTS"
                }))
            })
            .mount(&server)
            .await;

        Mock::given(method("PUT"))
            .and(path("/files/created-file-1"))
            .respond_with(|req: &wiremock::Request| {
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "uuid": "created-file-1",
                    "fileId": body["fileId"],
                    "type": "txt",
                    "size": body["size"],
                    "bucket": BUCKET_ID,
                    "folderUuid": "root-1",
                    "userId": 1,
                    "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                    "plainName": "created",
                    "status": "EXISTS"
                }))
            })
            .mount(&server)
            .await;

        Mock::given(method("DELETE"))
            .and(path(format!("/buckets/{BUCKET_ID}/files/new-bridge-fid")))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        // Remote file download mocks for read_impl on existing DriveFile
        let index_bytes = [0x33u8; 32];
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = generate_file_key(MNEMONIC, BUCKET_ID, &index_bytes).unwrap();
        let remote_plain = b"remote-file-payload".to_vec();
        let mut remote_ct = remote_plain.clone();
        CtrStreamCipher::new(&key, &iv).apply_in_place(&mut remote_ct);
        let to_hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let remote_hash = to_hex(&shard_hash_bytes(&remote_ct));

        Mock::given(method("GET"))
            .and(path(format!("/buckets/{BUCKET_ID}/files/rem-fid/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "bucket": BUCKET_ID,
                "index": to_hex(&index_bytes),
                "size": remote_plain.len(),
                "version": 2,
                "shards": [{"index": 0, "size": remote_ct.len(), "hash": remote_hash, "url": format!("{}/s3/rem", server.uri())}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/s3/rem"))
            .respond_with(move |req: &wiremock::Request| {
                if let Some(r) = req.headers.get("range").and_then(|v| v.to_str().ok()) {
                    let (s, e) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                    ResponseTemplate::new(206).set_body_bytes(
                        remote_ct[s.parse::<usize>().unwrap()..=e.parse::<usize>().unwrap()]
                            .to_vec(),
                    )
                } else {
                    ResponseTemplate::new(200).set_body_bytes(remote_ct.clone())
                }
            })
            .mount(&server)
            .await;

        // Move/rename/trash mocks
        Mock::given(method("PUT"))
            .and(path("/files/rem-1/meta"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uuid": "rem-1", "fileId": "rem-fid", "type": "md", "size": remote_plain.len(),
                "bucket": BUCKET_ID, "folderUuid": "sub-1", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "moved", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/files/rem-1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/folders/sub-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uuid": "sub-1", "type": "folder", "parentUuid": "sub-2", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "Dest", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/folders/sub-1/meta"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uuid": "sub-1", "type": "folder", "parentUuid": "sub-2", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "DestRenamed", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/storage/trash/add"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let fix = make_fs(&server.uri(), true).await;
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
                        plain_name: "Dest".into(),
                        status: Some(DriveItemStatus::Exists),
                        removed: false,
                        deleted: false,
                    },
                    FolderSyncDto {
                        uuid: "sub-2".into(),
                        r#type: "folder".into(),
                        parent_uuid: Some("root-1".into()),
                        bucket: None,
                        user_id: 1,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "Other".into(),
                        status: Some(DriveItemStatus::Exists),
                        removed: false,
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
                        uuid: "rem-1".into(),
                        file_id: Some("rem-fid".into()),
                        r#type: "txt".into(),
                        size: remote_plain.len() as u64,
                        bucket: BUCKET_ID.into(),
                        folder_uuid: "root-1".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "remote".into(),
                        status: DriveItemStatus::Exists,
                    },
                    FileSyncDto {
                        uuid: "trashed-1".into(),
                        file_id: None,
                        r#type: "txt".into(),
                        size: 0,
                        bucket: BUCKET_ID.into(),
                        folder_uuid: "root-1".into(),
                        user_id: 1,
                        modification_time: None,
                        created_at: "2026-01-01T00:00:00Z".into(),
                        updated_at: "2026-01-01T00:00:00Z".into(),
                        plain_name: "gone".into(),
                        status: DriveItemStatus::Trashed,
                    },
                ],
            )
            .await
            .unwrap();

        // 1. statfs (uncached + cached)
        assert_eq!(fix.fs.statfs_impl().await, (2_000_000_000, 123_456));
        assert_eq!(fix.fs.statfs_impl().await, (2_000_000_000, 123_456));

        // 2. create_impl -> write_impl -> read_impl -> setattr_impl -> fsync -> flush -> release
        assert_eq!(
            fix.fs.create_impl(INO_TRASH, "x").await.unwrap_err(),
            libc::EROFS
        );
        let (c_attr, c_fh) = fix.fs.create_impl(INO_ROOT, "created.txt").await.unwrap();
        assert_eq!(
            fix.fs.write_impl(c_fh, 0, b"hello fuse!").await.unwrap(),
            11
        );
        assert_eq!(
            fix.fs.write_impl(999_999, 0, b"x").await.unwrap_err(),
            libc::EBADF
        );
        assert_eq!(
            fix.fs.read_impl(c_attr.ino.0, c_fh, 6, 5).await.unwrap(),
            b"fuse!"
        );
        assert_eq!(
            fix.fs
                .read_impl(c_attr.ino.0, 999_999, 0, 5)
                .await
                .unwrap_err(),
            libc::EBADF
        );

        // open pending file while still pending (with truncate=true)
        let p_fh2 = fix.fs.open_impl(c_attr.ino.0, true, true).await.unwrap();
        assert_eq!(fix.fs.write_impl(p_fh2, 0, b"new data").await.unwrap(), 8);
        let sattr = fix
            .fs
            .setattr_impl(c_attr.ino.0, Some(4), Some(TimeOrNow::Now), Some(p_fh2))
            .await
            .unwrap();
        assert_eq!(sattr.size, 4);

        fix.fs.fsync_impl(c_attr.ino.0, p_fh2).await.unwrap();
        fix.fs.flush_impl(c_attr.ino.0, c_fh).await.unwrap();
        fix.fs.release_impl(c_attr.ino.0, p_fh2).await;
        fix.fs.release_impl(c_attr.ino.0, c_fh).await;
        // Double release/flush/fsync missing handle are no-ops
        fix.fs.flush_impl(c_attr.ino.0, 999_999).await.unwrap();
        fix.fs.fsync_impl(c_attr.ino.0, 999_999).await.unwrap();
        fix.fs.release_impl(c_attr.ino.0, 999_999).await;

        // Now node is promoted to DriveFile: create_impl on existing opens for write + truncate
        let (_ow_attr, ow_fh) = fix.fs.create_impl(INO_ROOT, "created.txt").await.unwrap();
        fix.fs.write_impl(ow_fh, 0, b"re-written").await.unwrap();
        fix.fs.release_impl(c_attr.ino.0, ow_fh).await;

        // DriveFile setattr with size=0, size=3, and mtime
        let s0 = fix
            .fs
            .setattr_impl(
                c_attr.ino.0,
                Some(0),
                Some(TimeOrNow::SpecificTime(SystemTime::UNIX_EPOCH)),
                None,
            )
            .await
            .unwrap();
        assert_eq!(s0.size, 0);
        let s3 = fix
            .fs
            .setattr_impl(c_attr.ino.0, Some(3), None, None)
            .await
            .unwrap();
        assert_eq!(s3.size, 3);
        assert_eq!(
            fix.fs
                .setattr_impl(INO_TRASH, Some(0), None, None)
                .await
                .unwrap_err(),
            libc::EROFS
        );

        // 3. open_impl + read_impl on remote DriveFile, TrashedFile, and dirs (EISDIR)
        let rem_ino = fix
            .fs
            .inodes
            .get_or_insert_file(SCOPE_PERSONAL, "rem-1", false);
        let ro_fh = fix.fs.open_impl(rem_ino, false, false).await.unwrap();
        assert_eq!(
            fix.fs.write_impl(ro_fh, 0, b"x").await.unwrap_err(),
            libc::EACCES
        );
        let rdata = fix.fs.read_impl(rem_ino, ro_fh, 0, 6).await.unwrap();
        assert_eq!(&rdata, b"remote");
        assert!(
            fix.fs
                .read_impl(rem_ino, ro_fh, 1000, 10)
                .await
                .unwrap()
                .is_empty()
        );
        fix.fs.release_impl(rem_ino, ro_fh).await;

        let ro_node = fix
            .fs
            .inodes
            .get_or_insert_file("backup:dev-1", "rem-1", true);
        assert_eq!(
            fix.fs.open_impl(ro_node, true, false).await.unwrap_err(),
            libc::EROFS
        );
        assert_eq!(
            fix.fs.open_impl(INO_ROOT, false, false).await.unwrap_err(),
            libc::EISDIR
        );

        let tf_ino = fix
            .fs
            .inodes
            .get_or_insert_trashed_file(SCOPE_PERSONAL, "trashed-1");
        assert_eq!(
            fix.fs.open_impl(tf_ino, true, false).await.unwrap_err(),
            libc::EROFS
        );
        let tf_fh = fix.fs.open_impl(tf_ino, false, false).await.unwrap();
        assert!(
            fix.fs
                .read_impl(tf_ino, tf_fh, 0, 10)
                .await
                .unwrap()
                .is_empty()
        );
        fix.fs.release_impl(tf_ino, tf_fh).await;

        // 4. Pending unlink, pending rename, file move+rename+overwrite, folder move+rename, cross-scope EXDEV
        let p_sid = fix
            .fs
            .temp_write
            .create_new(SCOPE_PERSONAL, "root-1", "temp.txt")
            .await
            .unwrap();
        let sub1_ino = fix
            .fs
            .inodes
            .get_or_insert_folder(SCOPE_PERSONAL, "sub-1", false);
        let sub2_ino = fix
            .fs
            .inodes
            .get_or_insert_folder(SCOPE_PERSONAL, "sub-2", false);
        fix.fs
            .rename_impl(INO_ROOT, "temp.txt", INO_ROOT, "temp2.txt", false)
            .await
            .unwrap();
        fix.fs.unlink_impl(INO_ROOT, "temp2.txt").await.unwrap();
        fix.fs.temp_write.close_session(p_sid).await;

        // File noreplace error, dir collision EISDIR, then overwrite + move+rename
        assert_eq!(
            fix.fs
                .rename_impl(INO_ROOT, "remote.txt", INO_ROOT, "created.txt", true)
                .await
                .unwrap_err(),
            libc::EEXIST
        );
        assert_eq!(
            fix.fs
                .rename_impl(INO_ROOT, "remote.txt", INO_ROOT, "Dest", false)
                .await
                .unwrap_err(),
            libc::EISDIR
        );
        fix.fs
            .rename_impl(INO_ROOT, "remote.txt", sub1_ino, "moved.md", false)
            .await
            .unwrap();

        // Cross-scope EXDEV
        let ws_root_ino = fix
            .fs
            .inodes
            .get_or_insert_folder("workspace:ws-1", "ws-root-1", false);
        assert_eq!(
            fix.fs
                .rename_impl(sub1_ino, "moved.md", ws_root_ino, "x.md", false)
                .await
                .unwrap_err(),
            libc::EXDEV
        );
        assert_eq!(
            fix.fs
                .rename_impl(INO_ROOT, "nope", INO_ROOT, "y", false)
                .await
                .unwrap_err(),
            libc::ENOENT
        );

        // Folder rename + move
        assert_eq!(
            fix.fs
                .rename_impl(INO_ROOT, "Dest", INO_ROOT, "Other", false)
                .await
                .unwrap_err(),
            libc::EEXIST
        );
        fix.fs
            .rename_impl(INO_ROOT, "Dest", sub2_ino, "DestRenamed", false)
            .await
            .unwrap();

        // unlink_impl errors and success
        assert_eq!(
            fix.fs.unlink_impl(INO_TRASH, "x").await.unwrap_err(),
            libc::EROFS
        );
        assert_eq!(
            fix.fs.unlink_impl(INO_ROOT, "Other").await.unwrap_err(),
            libc::EISDIR
        );
        assert_eq!(
            fix.fs.unlink_impl(INO_ROOT, "NoFile").await.unwrap_err(),
            libc::ENOENT
        );
        fix.fs.unlink_impl(sub1_ino, "moved.md").await.unwrap();
    }

    #[tokio::test]
    async fn failed_flush_does_not_reattempt_commit_on_release_and_cleans_up_pending() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = MockServer::start().await;
        let start_calls = Arc::new(AtomicUsize::new(0));
        let start_calls_clone = start_calls.clone();

        Mock::given(method("GET"))
            .and(path("/files/limits"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "maxUploadFileSize": 104857600,
                "photosAccess": false
            })))
            .mount(&server)
            .await;

        // Return non-retryable 400 so each commit attempt invokes startUpload exactly once
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{BUCKET_ID}/files/start")))
            .respond_with(move |_req: &wiremock::Request| {
                start_calls_clone.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(400).set_body_string("bad request")
            })
            .mount(&server)
            .await;

        let fix = make_fs(&server.uri(), false).await;
        let (attr, fh) = fix.fs.create_impl(INO_ROOT, "broken.bin").await.unwrap();
        fix.fs.write_impl(fh, 0, b"payload").await.unwrap();

        let errno = fix.fs.flush_impl(attr.ino.0, fh).await.unwrap_err();
        assert_eq!(errno, libc::EIO);
        assert_eq!(start_calls.load(Ordering::SeqCst), 1);

        // release_impl must NOT retry the failed upload, and must clean up staging + pending inode
        fix.fs.release_impl(attr.ino.0, fh).await;
        assert_eq!(
            start_calls.load(Ordering::SeqCst),
            1,
            "release must not duplicate a failed flush commit"
        );
        assert_eq!(fix.fs.temp_write.stats().active_sessions, 0);
        assert!(fix.fs.inodes.get(attr.ino.0).is_none());
    }

    #[tokio::test]
    async fn sync_on_close_false_defers_commit_to_release_and_pending_rename_overwrites_existing() {
        use crate::fuse_filesystem::{FuseMountOptions, test_helpers::make_fs_with_options};

        let server = MockServer::start().await;
        let put_url = format!("{}/s3/up2", server.uri());

        Mock::given(method("GET"))
            .and(path("/files/limits"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "maxUploadFileSize": 104857600,
                "photosAccess": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{BUCKET_ID}/files/start")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{"uuid": "su-2", "url": put_url}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/s3/up2"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{BUCKET_ID}/files/finish")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "fid-new-2"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/storage/trash/add"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(|req: &wiremock::Request| {
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                ResponseTemplate::new(201).set_body_json(serde_json::json!({
                    "uuid": "file-replaced-2",
                    "fileId": body["fileId"],
                    "type": body["type"],
                    "size": body["size"],
                    "bucket": BUCKET_ID,
                    "folderUuid": body["folderUuid"],
                    "userId": 1,
                    "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z",
                    "plainName": body["plainName"],
                    "status": "EXISTS"
                }))
            })
            .mount(&server)
            .await;

        let fix = make_fs_with_options(
            &server.uri(),
            false,
            FuseMountOptions {
                sync_on_close: false,
                ignore_metadata_errors: true,
                fuse_debug_io: true,
            },
        )
        .await;

        // Existing target file and folder
        fix.repo
            .upsert_folders(
                SCOPE_PERSONAL,
                &[FolderSyncDto {
                    uuid: "dir-existing".into(),
                    r#type: "folder".into(),
                    parent_uuid: Some("root-1".into()),
                    bucket: None,
                    user_id: 1,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-01T00:00:00Z".into(),
                    plain_name: "Dir".into(),
                    status: Some(DriveItemStatus::Exists),
                    removed: false,
                    deleted: false,
                }],
            )
            .await
            .unwrap();
        fix.repo
            .upsert_files(
                SCOPE_PERSONAL,
                &[FileSyncDto {
                    uuid: "old-target-uuid".into(),
                    file_id: Some("old-fid".into()),
                    r#type: "txt".into(),
                    size: 3,
                    bucket: BUCKET_ID.into(),
                    folder_uuid: "root-1".into(),
                    user_id: 1,
                    modification_time: None,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-01T00:00:00Z".into(),
                    plain_name: "target".into(),
                    status: DriveItemStatus::Exists,
                }],
            )
            .await
            .unwrap();

        // Simulate rsync temp file pattern while sync_on_close=false:
        // create .target.tmp -> write -> flush (deferred!) -> rename over target.txt -> release (commits!)
        let (attr, fh) = fix
            .fs
            .create_impl(INO_ROOT, ".target.txt.tmp")
            .await
            .unwrap();
        fix.fs.write_impl(fh, 0, b"new-content").await.unwrap();
        fix.fs.flush_impl(attr.ino.0, fh).await.unwrap();

        // Still pending after flush because sync_on_close=false
        assert!(matches!(
            fix.fs.inodes.get(attr.ino.0),
            Some(NodeKind::PendingFile { .. })
        ));

        // Renaming pending over existing directory fails with EISDIR
        assert_eq!(
            fix.fs
                .rename_impl(INO_ROOT, ".target.txt.tmp", INO_ROOT, "Dir", false)
                .await
                .unwrap_err(),
            libc::EISDIR
        );

        // Renaming pending over existing file trashes old target and updates pending location
        fix.fs
            .rename_impl(INO_ROOT, ".target.txt.tmp", INO_ROOT, "target.txt", false)
            .await
            .unwrap();
        let old = fix
            .repo
            .get_file(SCOPE_PERSONAL, "old-target-uuid")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old.status, "TRASHED");

        // Release commits under the renamed target.txt name
        fix.fs.release_impl(attr.ino.0, fh).await;
        let committed = fix
            .repo
            .find_child_file(SCOPE_PERSONAL, "root-1", "target.txt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(committed.uuid, "file-replaced-2");
        assert_eq!(committed.size, 11);
    }
}
