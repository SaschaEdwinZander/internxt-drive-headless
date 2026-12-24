use crate::scope_target_resolver::resolve_target;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use drive_api::api_dto::CreateFileDto;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::{
    AccountStatus, BackupSyncSummary, DirListing, DownloadResult, FileRecord, ReadBytesResult,
    ScopeTarget, SearchResults, SyncSummary, TrashedItemKind, UploadResult, backup_scope,
    split_filename,
};
use drive_api::drive_client::DriveClient;
use drive_api::drive_path::{resolve_folder_path, resolve_parent_and_name};
use drive_api::jwt_token::{evaluate_token_status, now_unix_secs};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::process_lock::{ProcessLockGuard, ProcessLockService, scope_operation_lock_name};
use drive_api::service::{DriveService, SyncService};
use drive_api::storage_bridge::StorageBridge;
use drive_api::stored_credentials::StoredCredentials;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::warn;

#[derive(Clone)]
pub struct DriveServiceImpl {
    repo: Arc<dyn MetadataRepository>,
    sync_service: Arc<dyn SyncService>,
    base_bridge: Arc<dyn StorageBridge>,
    process_locks: Option<Arc<dyn ProcessLockService>>,
}

impl DriveServiceImpl {
    pub fn new(
        repo: Arc<dyn MetadataRepository>,
        sync_service: Arc<dyn SyncService>,
        base_bridge: Arc<dyn StorageBridge>,
    ) -> Self {
        Self {
            repo,
            sync_service,
            base_bridge,
            process_locks: None,
        }
    }

    pub fn with_process_locks(mut self, process_locks: Arc<dyn ProcessLockService>) -> Self {
        self.process_locks = Some(process_locks);
        self
    }

    async fn acquire_scope_lock(&self, scope: &str) -> Result<Option<Box<dyn ProcessLockGuard>>> {
        let Some(process_locks) = &self.process_locks else {
            return Ok(None);
        };
        loop {
            if let Some(guard) = process_locks.try_lock(&scope_operation_lock_name(scope))? {
                return Ok(Some(guard));
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    async fn upload_from_path_and_commit(
        &self,
        target: &ScopeTarget,
        local_path: &Path,
        resolved_remote: String,
        size: u64,
    ) -> Result<UploadResult> {
        let _scope_lock = self.acquire_scope_lock(&target.scope).await?;
        self.upload_from_path_and_commit_locked(target, local_path, resolved_remote, size)
            .await
    }

    async fn upload_from_path_and_commit_locked(
        &self,
        target: &ScopeTarget,
        local_path: &Path,
        resolved_remote: String,
        size: u64,
    ) -> Result<UploadResult> {
        let (parent, name) = resolve_parent_and_name(
            self.repo.as_ref(),
            &target.scope,
            &target.root_uuid,
            &resolved_remote,
        )
        .await?;

        if let Ok(limits) = target.drive_client.get_file_limits().await
            && let Some(max_size) = limits.max_upload_file_size
            && size > max_size
        {
            return Err(AppError::Api {
                status: 402,
                message: format!(
                    "File size ({size} bytes) exceeds plan max_upload_file_size ({max_size} bytes)"
                ),
            });
        }

        let file_id = if size > 0 {
            Some(
                target
                    .bridge_client
                    .upload_from_file(
                        &target.bridge_creds,
                        &target.mnemonic,
                        &target.bucket,
                        local_path,
                    )
                    .await?,
            )
        } else {
            None
        };

        let mtime_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

        if let Some(existing) = self
            .repo
            .find_child_file(&target.scope, &parent.uuid, &name)
            .await?
        {
            let dto = target
                .drive_client
                .override_file(&existing.uuid, file_id.as_deref(), size, Some(&mtime_iso))
                .await?;
            self.repo
                .upsert_files(&target.scope, std::slice::from_ref(&dto))
                .await?;
            if !existing.file_id.is_empty() {
                let b = if existing.bucket.is_empty() {
                    target.bucket.as_str()
                } else {
                    existing.bucket.as_str()
                };
                let _ = target
                    .drive_client
                    .delete_file_content(b, &existing.file_id)
                    .await;
            }
            Ok(UploadResult {
                remote_path: resolved_remote,
                size,
                uuid: dto.uuid,
                updated: true,
            })
        } else {
            let (plain_name, ext) = split_filename(&name);
            let dto = target
                .drive_client
                .create_file(&CreateFileDto {
                    bucket: target.bucket.clone(),
                    file_id,
                    encrypt_version: "03-aes".to_string(),
                    folder_uuid: parent.uuid,
                    size,
                    plain_name,
                    r#type: if ext.is_empty() { None } else { Some(ext) },
                    modification_time: Some(mtime_iso),
                })
                .await?;
            self.repo
                .upsert_files(&target.scope, std::slice::from_ref(&dto))
                .await?;
            Ok(UploadResult {
                remote_path: resolved_remote,
                size,
                uuid: dto.uuid,
                updated: false,
            })
        }
    }
}

#[async_trait]
impl DriveService for DriveServiceImpl {
    async fn status(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
    ) -> Result<AccountStatus> {
        let token_status = evaluate_token_status(&creds.new_token, now_unix_secs());
        let usage = client.get_usage().await?;
        let limit = client.get_limit().await?;
        Ok(AccountStatus {
            credentials: creds.clone(),
            token_status,
            usage,
            limit,
        })
    }

    async fn sync(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        workspace: Option<&str>,
        backups: bool,
    ) -> Result<(SyncSummary, Vec<BackupSyncSummary>)> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        let stats = self
            .sync_service
            .sync_scope(
                target.drive_client.as_ref(),
                &target.scope,
                &target.root_uuid,
                target.workspace_id.as_deref(),
            )
            .await?;
        let summary = SyncSummary {
            scope: target.scope,
            stats,
        };

        let mut backup_summaries = Vec::new();
        if backups {
            let devices = client.get_backup_devices_as_folder().await?;
            for dev in devices.into_iter().filter(|d| d.is_active()) {
                let scope = backup_scope(&dev.uuid);
                let st = self
                    .sync_service
                    .sync_folder_tree(client, &scope, &dev.uuid, &dev.plain_name)
                    .await?;
                backup_summaries.push(BackupSyncSummary {
                    device_name: dev.plain_name,
                    device_uuid: dev.uuid,
                    stats: st,
                });
            }
        }

        Ok((summary, backup_summaries))
    }

    async fn ls(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
        no_sync: bool,
    ) -> Result<DirListing> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, no_sync)
            .await?;

        let folder = resolve_folder_path(
            self.repo.as_ref(),
            &target.scope,
            &target.root_uuid,
            remote_path,
        )
        .await?;
        let folders = self
            .repo
            .list_child_folders(&target.scope, &folder.uuid)
            .await?;
        let files = self
            .repo
            .list_child_files(&target.scope, &folder.uuid)
            .await?;

        Ok(DirListing { folders, files })
    }

    async fn search(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        query: &str,
        workspace: Option<&str>,
        no_sync: bool,
        limit: usize,
    ) -> Result<SearchResults> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, no_sync)
            .await?;

        let folders = self
            .repo
            .search_folders(&target.scope, query, limit)
            .await?;
        let files = self.repo.search_files(&target.scope, query, limit).await?;
        Ok(SearchResults { folders, files })
    }

    async fn get(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        local_path: Option<&Path>,
        workspace: Option<&str>,
        no_sync: bool,
    ) -> Result<DownloadResult> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, no_sync)
            .await?;

        let (parent, name) = resolve_parent_and_name(
            self.repo.as_ref(),
            &target.scope,
            &target.root_uuid,
            remote_path,
        )
        .await?;
        let file = self
            .repo
            .find_child_file(&target.scope, &parent.uuid, &name)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Remote file not found: {remote_path}")))?;

        let dest: PathBuf = match local_path {
            Some(p) if p.is_dir() => p.join(&name),
            Some(p) => p.to_path_buf(),
            None => PathBuf::from(&name),
        };

        if file.size == 0 || file.file_id.is_empty() {
            tokio::fs::File::create(&dest).await?;
            return Ok(DownloadResult { bytes: 0, dest });
        }

        let bucket = if file.bucket.is_empty() {
            target.bucket.as_str()
        } else {
            file.bucket.as_str()
        };
        let written = target
            .bridge_client
            .download_to_file(
                &target.bridge_creds,
                &target.mnemonic,
                bucket,
                &file.file_id,
                &dest,
            )
            .await?;
        Ok(DownloadResult {
            bytes: written,
            dest,
        })
    }

    async fn read_bytes(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
        no_sync: bool,
        offset: u64,
        max_bytes: usize,
    ) -> Result<ReadBytesResult> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, no_sync)
            .await?;

        let (parent, name) = resolve_parent_and_name(
            self.repo.as_ref(),
            &target.scope,
            &target.root_uuid,
            remote_path,
        )
        .await?;
        let file = self
            .repo
            .find_child_file(&target.scope, &parent.uuid, &name)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Remote file not found: {remote_path}")))?;

        let total_size = file.size.max(0) as u64;
        if total_size == 0 || file.file_id.is_empty() || offset >= total_size || max_bytes == 0 {
            return Ok(ReadBytesResult {
                data: Vec::new(),
                total_size,
                offset,
                truncated: offset < total_size && max_bytes == 0,
            });
        }

        let bucket = if file.bucket.is_empty() {
            target.bucket.as_str()
        } else {
            file.bucket.as_str()
        };
        let remaining = total_size - offset;
        let to_read = (max_bytes as u64).min(remaining) as usize;
        let data = target
            .bridge_client
            .download_range(
                &target.bridge_creds,
                &target.mnemonic,
                bucket,
                &file.file_id,
                offset,
                to_read,
            )
            .await?;
        let truncated = offset + (data.len() as u64) < total_size;
        Ok(ReadBytesResult {
            data,
            total_size,
            offset,
            truncated,
        })
    }

    async fn put(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        local_path: &Path,
        remote_path: &str,
        workspace: Option<&str>,
    ) -> Result<UploadResult> {
        if !local_path.is_file() {
            return Err(AppError::NotFound(format!(
                "Local file not found: {}",
                local_path.display()
            )));
        }
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, false)
            .await?;

        let resolved_remote = if remote_path.ends_with('/') {
            let fname = local_path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| AppError::InvalidPath("Invalid local filename".into()))?;
            format!("{}{}", remote_path, fname)
        } else {
            remote_path.to_string()
        };

        let meta = tokio::fs::metadata(local_path).await?;
        self.upload_from_path_and_commit(&target, local_path, resolved_remote, meta.len())
            .await
    }

    async fn put_bytes(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        data: &[u8],
        workspace: Option<&str>,
    ) -> Result<UploadResult> {
        if remote_path.ends_with('/') {
            return Err(AppError::InvalidPath(
                "Remote path must include a filename".into(),
            ));
        }
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, false)
            .await?;

        let mut tmp = tempfile::NamedTempFile::new()?;
        if !data.is_empty() {
            tmp.write_all(data)?;
            tmp.flush()?;
        }
        self.upload_from_path_and_commit(
            &target,
            tmp.path(),
            remote_path.to_string(),
            data.len() as u64,
        )
        .await
    }

    async fn mkdir(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
    ) -> Result<String> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, false)
            .await?;
        let _scope_lock = self.acquire_scope_lock(&target.scope).await?;

        let (parent, name) = resolve_parent_and_name(
            self.repo.as_ref(),
            &target.scope,
            &target.root_uuid,
            remote_path,
        )
        .await?;
        if self
            .repo
            .find_child_folder(&target.scope, &parent.uuid, &name)
            .await?
            .is_some()
        {
            return Err(AppError::AlreadyExists(format!(
                "Folder already exists: {remote_path}"
            )));
        }
        let dto = target
            .drive_client
            .create_folder(&parent.uuid, &name)
            .await?;
        self.repo
            .upsert_folders(&target.scope, std::slice::from_ref(&dto))
            .await?;
        Ok(dto.uuid)
    }

    async fn rm(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
    ) -> Result<TrashedItemKind> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, false)
            .await?;
        let _scope_lock = self.acquire_scope_lock(&target.scope).await?;

        let (parent, name) = resolve_parent_and_name(
            self.repo.as_ref(),
            &target.scope,
            &target.root_uuid,
            remote_path,
        )
        .await?;
        if let Some(file) = self
            .repo
            .find_child_file(&target.scope, &parent.uuid, &name)
            .await?
        {
            target
                .drive_client
                .move_to_trash("file", &file.uuid)
                .await?;
            self.repo
                .mark_file_status(&target.scope, &file.uuid, "TRASHED")
                .await?;
            return Ok(TrashedItemKind::File);
        }
        if let Some(folder) = self
            .repo
            .find_child_folder(&target.scope, &parent.uuid, &name)
            .await?
        {
            target
                .drive_client
                .move_to_trash("folder", &folder.uuid)
                .await?;
            self.repo
                .mark_folder_status(&target.scope, &folder.uuid, "TRASHED")
                .await?;
            return Ok(TrashedItemKind::Folder);
        }

        Err(AppError::NotFound(format!(
            "Remote item not found: {remote_path}"
        )))
    }

    async fn move_path(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        source_path: &str,
        destination_path: &str,
        workspace: Option<&str>,
        overwrite: bool,
    ) -> Result<()> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, false)
            .await?;
        if target.read_only {
            return Err(AppError::InvalidPath("Scope is read-only".into()));
        }
        let scope_lock = self.acquire_scope_lock(&target.scope).await?;
        let mut remote_changed = false;
        let result = async {
            let (source_parent, source_name) = resolve_parent_and_name(
                self.repo.as_ref(),
                &target.scope,
                &target.root_uuid,
                source_path,
            )
            .await?;
            let (destination_parent, destination_name) = resolve_parent_and_name(
                self.repo.as_ref(),
                &target.scope,
                &target.root_uuid,
                destination_path,
            )
            .await?;
            let source_file = self
                .repo
                .find_child_file(&target.scope, &source_parent.uuid, &source_name)
                .await?;
            let source_folder = self
                .repo
                .find_child_folder(&target.scope, &source_parent.uuid, &source_name)
                .await?;
            if source_file.is_none() && source_folder.is_none() {
                return Err(AppError::NotFound(format!(
                    "Remote item not found: {source_path}"
                )));
            }
            let destination_file = self
                .repo
                .find_child_file(&target.scope, &destination_parent.uuid, &destination_name)
                .await?;
            let destination_folder = self
                .repo
                .find_child_folder(&target.scope, &destination_parent.uuid, &destination_name)
                .await?;

            if source_parent.uuid == destination_parent.uuid && source_name == destination_name {
                return Ok(());
            }
            if source_folder.is_some()
                && destination_path.starts_with(&format!("{}/", source_path.trim_end_matches('/')))
                || destination_folder.is_some()
                    && source_path
                        .starts_with(&format!("{}/", destination_path.trim_end_matches('/')))
            {
                return Err(AppError::InvalidPath("Overlapping trees".into()));
            }
            if !overwrite && (destination_file.is_some() || destination_folder.is_some()) {
                return Err(AppError::AlreadyExists(format!(
                    "Destination already exists: {destination_path}"
                )));
            }

            if let Some(dest_file) = destination_file {
                target
                    .drive_client
                    .move_to_trash("file", &dest_file.uuid)
                    .await?;
                remote_changed = true;
                self.repo
                    .mark_file_status(&target.scope, &dest_file.uuid, "TRASHED")
                    .await?;
            }
            if let Some(dest_folder) = destination_folder {
                target
                    .drive_client
                    .move_to_trash("folder", &dest_folder.uuid)
                    .await?;
                remote_changed = true;
                self.repo
                    .mark_folder_status(&target.scope, &dest_folder.uuid, "TRASHED")
                    .await?;
            }

            if let Some(source) = source_file {
                if source.folder_uuid != destination_parent.uuid {
                    target
                        .drive_client
                        .move_file(&source.uuid, &destination_parent.uuid)
                        .await?;
                    remote_changed = true;
                    self.repo
                        .update_file_folder(&target.scope, &source.uuid, &destination_parent.uuid)
                        .await?;
                }
                if source_name != destination_name {
                    let (plain_name, extension) = split_filename(&destination_name);
                    let dto = target
                        .drive_client
                        .rename_file(&source.uuid, &plain_name, &extension)
                        .await?;
                    remote_changed = true;
                    self.repo
                        .upsert_files(&target.scope, std::slice::from_ref(&dto))
                        .await?;
                    self.repo
                        .update_file_folder(&target.scope, &source.uuid, &destination_parent.uuid)
                        .await?;
                }
                return Ok(());
            }

            let source = source_folder.expect("source folder checked above");
            if source_name == destination_name
                && source.parent_uuid.as_deref() == Some(&destination_parent.uuid)
            {
                return Ok(());
            }
            let mut ancestor = Some(destination_parent.uuid.clone());
            while let Some(uuid) = ancestor {
                if uuid == source.uuid {
                    return Err(AppError::InvalidPath(
                        "A folder cannot be moved into itself or one of its descendants".into(),
                    ));
                }
                ancestor = self
                    .repo
                    .get_folder(&target.scope, &uuid)
                    .await?
                    .and_then(|folder| folder.parent_uuid);
            }
            if source.parent_uuid.as_deref() != Some(&destination_parent.uuid) {
                let dto = target
                    .drive_client
                    .move_folder(&source.uuid, &destination_parent.uuid)
                    .await?;
                remote_changed = true;
                self.repo
                    .upsert_folders(&target.scope, std::slice::from_ref(&dto))
                    .await?;
            }
            if source_name != destination_name {
                let dto = target
                    .drive_client
                    .rename_folder(&source.uuid, &destination_name)
                    .await?;
                remote_changed = true;
                self.repo
                    .upsert_folders(&target.scope, std::slice::from_ref(&dto))
                    .await?;
            }
            Ok(())
        }
        .await;

        if result.is_err() && remote_changed {
            drop(scope_lock);
            if let Err(error) = self
                .sync_service
                .sync_scope(
                    target.drive_client.as_ref(),
                    &target.scope,
                    &target.root_uuid,
                    target.workspace_id.as_deref(),
                )
                .await
            {
                warn!(scope = %target.scope, error = %error, "Failed reconciling metadata after a partial move");
            }
        }
        result
    }

    async fn copy_path(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        source_path: &str,
        destination_path: &str,
        workspace: Option<&str>,
        overwrite: bool,
    ) -> Result<()> {
        self.copy_tree(
            creds,
            client,
            source_path,
            destination_path,
            workspace,
            overwrite,
        )
        .await
    }
}

impl DriveServiceImpl {
    async fn copy_file_to_path_locked(
        &self,
        target: &ScopeTarget,
        source: &FileRecord,
        destination_path: &str,
    ) -> Result<()> {
        let staged_copy = tempfile::NamedTempFile::new()?;
        if source.size > 0 && source.file_id.is_empty() {
            return Err(AppError::InvalidPath("Missing source content".into()));
        }
        if source.size > 0 && !source.file_id.is_empty() {
            let bucket = if source.bucket.is_empty() {
                target.bucket.as_str()
            } else {
                source.bucket.as_str()
            };
            target
                .bridge_client
                .download_to_file(
                    &target.bridge_creds,
                    &target.mnemonic,
                    bucket,
                    &source.file_id,
                    staged_copy.path(),
                )
                .await?;
        }
        self.upload_from_path_and_commit_locked(
            target,
            staged_copy.path(),
            destination_path.to_string(),
            source.size.max(0) as u64,
        )
        .await?;
        Ok(())
    }

    async fn copy_tree(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        source_path: &str,
        destination_path: &str,
        workspace: Option<&str>,
        overwrite: bool,
    ) -> Result<()> {
        let client_arc = client.with_workspace_header(None);
        let target = resolve_target(creds, &client_arc, &self.base_bridge, workspace).await?;
        self.sync_service
            .ensure_synced_if_needed(&target, false)
            .await?;
        if target.read_only {
            return Err(AppError::InvalidPath("Scope is read-only".into()));
        }
        let scope_lock = self.acquire_scope_lock(&target.scope).await?;
        let mut remote_changed = false;
        let result = async {
            let (source_parent, source_name) = resolve_parent_and_name(
                self.repo.as_ref(),
                &target.scope,
                &target.root_uuid,
                source_path,
            )
            .await?;
            let (destination_parent, destination_name) = resolve_parent_and_name(
                self.repo.as_ref(),
                &target.scope,
                &target.root_uuid,
                destination_path,
            )
            .await?;
            let source_file = self
                .repo
                .find_child_file(&target.scope, &source_parent.uuid, &source_name)
                .await?;
            let source_folder = self
                .repo
                .find_child_folder(&target.scope, &source_parent.uuid, &source_name)
                .await?;
            if source_file.is_none() && source_folder.is_none() {
                return Err(AppError::NotFound(format!(
                    "Remote item not found: {source_path}"
                )));
            }
            let destination_file = self
                .repo
                .find_child_file(&target.scope, &destination_parent.uuid, &destination_name)
                .await?;
            let destination_folder = self
                .repo
                .find_child_folder(&target.scope, &destination_parent.uuid, &destination_name)
                .await?;

            if let Some(source) = &source_file {
                if destination_file
                    .as_ref()
                    .is_some_and(|dest| dest.uuid == source.uuid)
                {
                    return Ok(());
                }
                if destination_folder.is_some() {
                    return Err(AppError::AlreadyExists(format!(
                        "A folder already exists at the destination: {destination_path}"
                    )));
                }
                if destination_file.is_some() && !overwrite {
                    return Err(AppError::AlreadyExists(format!(
                        "Destination already exists: {destination_path}"
                    )));
                }
                remote_changed = true;
                return self
                    .copy_file_to_path_locked(&target, source, destination_path)
                    .await;
            }

            let source = source_folder.expect("source folder checked above");
            if source_path.starts_with(&format!("{}/", destination_path.trim_end_matches('/'))) {
                return Err(AppError::InvalidPath("Overlapping trees".into()));
            }
            if destination_folder
                .as_ref()
                .is_some_and(|dest| dest.uuid == source.uuid)
            {
                return Ok(());
            }
            if destination_file.is_some() && !overwrite {
                return Err(AppError::AlreadyExists(format!(
                    "Destination already exists: {destination_path}"
                )));
            }
            if destination_folder.is_some() && !overwrite {
                return Err(AppError::AlreadyExists(format!(
                    "Destination already exists: {destination_path}"
                )));
            }

            let mut ancestor = Some(destination_parent.uuid.clone());
            while let Some(uuid) = ancestor {
                if uuid == source.uuid {
                    return Err(AppError::InvalidPath(
                        "A folder cannot be copied into itself or one of its descendants".into(),
                    ));
                }
                ancestor = self
                    .repo
                    .get_folder(&target.scope, &uuid)
                    .await?
                    .and_then(|folder| folder.parent_uuid);
            }

            if let Some(dest_file) = destination_file {
                target
                    .drive_client
                    .move_to_trash("file", &dest_file.uuid)
                    .await?;
                remote_changed = true;
                self.repo
                    .mark_file_status(&target.scope, &dest_file.uuid, "TRASHED")
                    .await?;
            }
            if let Some(dest_folder) = destination_folder {
                target
                    .drive_client
                    .move_to_trash("folder", &dest_folder.uuid)
                    .await?;
                remote_changed = true;
                self.repo
                    .mark_folder_status(&target.scope, &dest_folder.uuid, "TRASHED")
                    .await?;
            }

            let root_copy = target
                .drive_client
                .create_folder(&destination_parent.uuid, &destination_name)
                .await?;
            remote_changed = true;
            let root_copy_uuid = root_copy.uuid.clone();
            self.repo
                .upsert_folders(&target.scope, std::slice::from_ref(&root_copy))
                .await?;

            let mut pending = vec![(source.uuid, root_copy_uuid, destination_path.to_string())];
            while let Some((source_uuid, destination_uuid, destination_dir)) = pending.pop() {
                for child in self
                    .repo
                    .list_child_folders(&target.scope, &source_uuid)
                    .await?
                {
                    let copied = target
                        .drive_client
                        .create_folder(&destination_uuid, &child.plain_name)
                        .await?;
                    remote_changed = true;
                    let copied_uuid = copied.uuid.clone();
                    self.repo
                        .upsert_folders(&target.scope, std::slice::from_ref(&copied))
                        .await?;
                    pending.push((
                        child.uuid,
                        copied_uuid,
                        join_remote_path(&destination_dir, &child.plain_name),
                    ));
                }
                for file in self
                    .repo
                    .list_child_files(&target.scope, &source_uuid)
                    .await?
                {
                    remote_changed = true;
                    self.copy_file_to_path_locked(
                        &target,
                        &file,
                        &join_remote_path(&destination_dir, &file.full_name()),
                    )
                    .await?;
                }
            }
            Ok(())
        }
        .await;

        if result.is_err() && remote_changed {
            drop(scope_lock);
            if let Err(error) = self
                .sync_service
                .sync_scope(
                    target.drive_client.as_ref(),
                    &target.scope,
                    &target.root_uuid,
                    target.workspace_id.as_deref(),
                )
                .await
            {
                warn!(scope = %target.scope, error = %error, "Failed reconciling metadata after a partial copy");
            }
        }
        result
    }
}

fn join_remote_path(parent: &str, name: &str) -> String {
    format!("{}/{}", parent.trim_end_matches('/'), name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_service_impl::SyncServiceImpl;
    use drive_api::api_dto::{DriveItemStatus, FileSyncDto, FolderSyncDto};
    use drive_api::app_config::AppConfig;
    use drive_api::domain_model::SyncStats;
    use drive_api::service::SyncService;
    use drive_api::stored_credentials::UserProfile;
    use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use std::sync::Mutex;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    struct NoopSyncService;

    #[async_trait]
    impl SyncService for NoopSyncService {
        async fn sync_scope(
            &self,
            _client: &dyn DriveClient,
            _scope: &str,
            _root_uuid: &str,
            _workspace_id: Option<&str>,
        ) -> Result<SyncStats> {
            Ok(SyncStats::default())
        }

        async fn sync_folder_tree(
            &self,
            _client: &dyn DriveClient,
            _scope: &str,
            _root_uuid: &str,
            _root_name: &str,
        ) -> Result<SyncStats> {
            Ok(SyncStats::default())
        }

        async fn ensure_synced_if_needed(
            &self,
            _target: &ScopeTarget,
            _no_sync: bool,
        ) -> Result<()> {
            Ok(())
        }
    }

    fn test_credentials(bucket_id: &str) -> StoredCredentials {
        StoredCredentials {
            new_token: "tok".into(),
            mnemonic: MNEMONIC.into(),
            private_key: None,
            user: UserProfile {
                email: "user@example.com".into(),
                user_id: "user-1".into(),
                uuid: "uuid-1".into(),
                bridge_user: "bridge-user".into(),
                bucket: bucket_id.into(),
                backups_bucket: None,
                root_folder_id: "root-1".into(),
            },
        }
    }

    fn test_file(
        uuid: &str,
        name: &str,
        file_id: Option<&str>,
        size: u64,
        folder_uuid: &str,
        bucket_id: &str,
    ) -> FileSyncDto {
        FileSyncDto {
            uuid: uuid.into(),
            file_id: file_id.map(str::to_string),
            r#type: "txt".into(),
            size,
            bucket: bucket_id.into(),
            folder_uuid: folder_uuid.into(),
            user_id: 1,
            modification_time: Some("2026-01-01T00:00:00Z".into()),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            plain_name: name.into(),
            status: DriveItemStatus::Exists,
        }
    }

    #[tokio::test]
    async fn moves_files_with_separate_move_and_rename_calls() {
        let server = MockServer::start().await;
        let bucket_id = "eeeeeeeeeeeeeeeeeeeeeeee";
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let moved_file = serde_json::json!({
            "uuid": "file-1", "fileId": "bridge-file-1", "type": "txt", "size": 12,
            "bucket": bucket_id, "folderUuid": "folder-1", "userId": 1,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
            "plainName": "renamed", "status": "EXISTS"
        });
        Mock::given(method("PATCH"))
            .and(path("/files/file-1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/files/file-1/meta"))
            .respond_with(ResponseTemplate::new(200).set_body_json(moved_file))
            .mount(&server)
            .await;

        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        repo.seed_root("personal", "root-1", "Root").await.unwrap();
        repo.upsert_folders(
            "personal",
            &[FolderSyncDto {
                uuid: "folder-1".into(),
                r#type: "folder".into(),
                parent_uuid: Some("root-1".into()),
                bucket: Some(bucket_id.into()),
                user_id: 1,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                plain_name: "folder".into(),
                status: Some(DriveItemStatus::Exists),
                removed: false,
                deleted: false,
            }],
        )
        .await
        .unwrap();
        repo.upsert_files(
            "personal",
            &[test_file(
                "file-1",
                "source",
                Some("bridge-file-1"),
                12,
                "root-1",
                bucket_id,
            )],
        )
        .await
        .unwrap();
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let bridge = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());
        let service = DriveServiceImpl::new(repo.clone(), Arc::new(NoopSyncService), bridge);

        service
            .move_path(
                &test_credentials(bucket_id),
                &client,
                "/source.txt",
                "/folder/renamed.txt",
                None,
                false,
            )
            .await
            .unwrap();

        let moved = repo
            .find_child_file("personal", "folder-1", "renamed.txt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(moved.file_id, "bridge-file-1");
        server.reset().await;
        Mock::given(method("PATCH"))
            .and(path("/files/file-1"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/files/file-1/meta"))
            .respond_with(ResponseTemplate::new(409))
            .mount(&server)
            .await;
        assert!(
            service
                .move_path(
                    &test_credentials(bucket_id),
                    &client,
                    "/folder/renamed.txt",
                    "/final.txt",
                    None,
                    false
                )
                .await
                .is_err()
        );
        assert!(
            repo.find_child_file("personal", "root-1", "renamed.txt")
                .await
                .unwrap()
                .is_some()
        );
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().any(|request| request.method == "PATCH"));
        assert!(
            requests
                .iter()
                .any(|request| request.url.path() == "/files/file-1/meta")
        );
    }

    #[tokio::test]
    async fn copies_empty_files_via_disk_staging_and_rejects_conflicts() {
        let server = MockServer::start().await;
        let bucket_id = "eeeeeeeeeeeeeeeeeeeeeeee";
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        Mock::given(method("GET"))
            .and(path("/files/limits"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "maxUploadFileSize": 1048576,
                "photosAccess": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "uuid": "copy-1", "type": "txt", "size": 0,
                "bucket": bucket_id, "folderUuid": "root-1", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
                "plainName": "copy", "status": "EXISTS"
            })))
            .mount(&server)
            .await;

        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        repo.seed_root("personal", "root-1", "Root").await.unwrap();
        repo.upsert_files(
            "personal",
            &[
                test_file("empty-1", "empty", None, 0, "root-1", bucket_id),
                test_file("occupied-1", "occupied", None, 0, "root-1", bucket_id),
            ],
        )
        .await
        .unwrap();
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let bridge = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());
        let service = DriveServiceImpl::new(repo.clone(), Arc::new(NoopSyncService), bridge);
        let creds = test_credentials(bucket_id);

        assert!(
            service
                .copy_path(&creds, &client, "/empty.txt", "/occupied.txt", None, false)
                .await
                .is_err()
        );
        service
            .copy_path(&creds, &client, "/empty.txt", "/copy.txt", None, false)
            .await
            .unwrap();

        let result = repo.get_file("personal", "copy-1").await.unwrap().unwrap();
        assert_eq!(result.uuid, "copy-1");
        assert_eq!(result.size, 0);
        assert!(
            repo.find_child_file("personal", "root-1", "copy.txt")
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn exercises_drive_service_crud_search_read_write_and_sync() {
        let server = MockServer::start().await;
        let bucket_id = "eeeeeeeeeeeeeeeeeeeeeeee";
        let stored_cipher: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let stored_index: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let stored_hash: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"drive": 5, "backup": 0, "mail": 0, "total": 5}),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/limit"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"maxSpaceBytes": 100})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/sync"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/files/sync"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/backup/deviceAsFolder"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/files/limits"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"maxUploadFileSize": 1048576, "photosAccess": false}),
            ))
            .mount(&server)
            .await;

        let put_url = format!("{}/s3/up", server.uri());
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/start")))
            .and(query_param("multiparts", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{"uuid": "su-1", "url": put_url}]
            })))
            .mount(&server)
            .await;
        let sc_put = stored_cipher.clone();
        Mock::given(method("PUT"))
            .and(path("/s3/up"))
            .respond_with(move |req: &Request| {
                *sc_put.lock().unwrap() = req.body.clone();
                ResponseTemplate::new(200)
            })
            .mount(&server)
            .await;
        let si_fin = stored_index.clone();
        let sh_fin = stored_hash.clone();
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/finish")))
            .respond_with(move |req: &Request| {
                let v: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                *si_fin.lock().unwrap() = v["index"].as_str().unwrap().to_string();
                *sh_fin.lock().unwrap() = v["shards"][0]["hash"].as_str().unwrap().to_string();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "bridge-fid-1"}))
            })
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "uuid": "file-uuid-1", "fileId": "bridge-fid-1", "type": "txt", "size": 11,
                "bucket": bucket_id, "folderUuid": "root-1", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "hello", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/files/file-uuid-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uuid": "file-uuid-1", "fileId": "bridge-fid-1", "type": "txt", "size": 14,
                "bucket": bucket_id, "folderUuid": "root-1", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:01:00Z",
                "plainName": "hello", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!("/files/{bucket_id}/bridge-fid-1")))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let sc_info = stored_cipher.clone();
        let si_info = stored_index.clone();
        let sh_info = stored_hash.clone();
        let dl_url = format!("{}/s3/dl", server.uri());
        Mock::given(method("GET")).and(path(format!("/buckets/{bucket_id}/files/bridge-fid-1/info")))
            .respond_with(move |_req: &Request| {
                let len = sc_info.lock().unwrap().len();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "bucket": bucket_id, "index": si_info.lock().unwrap().clone(), "size": len, "version": 2,
                    "shards": [{"index": 0, "size": len, "hash": sh_info.lock().unwrap().clone(), "url": dl_url}]
                }))
            }).mount(&server).await;
        let sc_get = stored_cipher.clone();
        Mock::given(method("GET"))
            .and(path("/s3/dl"))
            .respond_with(move |req: &Request| {
                let data = sc_get.lock().unwrap().clone();
                if let Some(range) = req.headers.get("range").and_then(|v| v.to_str().ok()) {
                    let (a, b) = range
                        .strip_prefix("bytes=")
                        .unwrap()
                        .split_once('-')
                        .unwrap();
                    ResponseTemplate::new(206).set_body_bytes(
                        data[a.parse::<usize>().unwrap()..=b.parse::<usize>().unwrap()].to_vec(),
                    )
                } else {
                    ResponseTemplate::new(200).set_body_bytes(data)
                }
            })
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/folders"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "uuid": "dir-1", "type": "folder", "parentUuid": "root-1", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "Projects", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/storage/trash/add"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        let sync = Arc::new(SyncServiceImpl::new(repo.clone()));
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let bridge = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());
        let svc = DriveServiceImpl::new(repo, sync, bridge);
        let creds = StoredCredentials {
            new_token: "tok".into(),
            mnemonic: MNEMONIC.into(),
            private_key: None,
            user: UserProfile {
                email: "u@e".into(),
                user_id: "1".into(),
                uuid: "u".into(),
                bridge_user: "bu".into(),
                bucket: bucket_id.into(),
                backups_bucket: None,
                root_folder_id: "root-1".into(),
            },
        };

        let status = svc.status(&creds, &client).await.unwrap();
        assert_eq!(status.usage.total, 5);
        assert_eq!(status.limit.max_space_bytes, 100);

        let (sum, bks) = svc.sync(&creds, &client, None, true).await.unwrap();
        assert_eq!(sum.scope, "personal");
        assert!(bks.is_empty());

        // put_bytes create + overwrite
        assert!(
            svc.put_bytes(&creds, &client, "/dir/", b"x", None)
                .await
                .is_err()
        );
        let up = svc
            .put_bytes(&creds, &client, "/hello.txt", b"hello world", None)
            .await
            .unwrap();
        assert!(!up.updated);
        assert_eq!(up.uuid, "file-uuid-1");

        // put from local file overwrites existing
        let tmp = TempDir::new().unwrap();
        let local_src = tmp.path().join("hello.txt");
        std::fs::write(&local_src, b"hello updated!").unwrap();
        let up2 = svc
            .put(&creds, &client, &local_src, "/", None)
            .await
            .unwrap();
        assert!(up2.updated);
        assert!(
            svc.put(
                &creds,
                &client,
                &tmp.path().join("nope.txt"),
                "/nope.txt",
                None
            )
            .await
            .is_err()
        );

        // read_bytes (partial + truncated) and get to local dir
        let partial = svc
            .read_bytes(&creds, &client, "/hello.txt", None, true, 0, 5)
            .await
            .unwrap();
        assert_eq!(partial.data, b"hello");
        assert!(partial.truncated);
        let zero_read = svc
            .read_bytes(&creds, &client, "/hello.txt", None, true, 0, 0)
            .await
            .unwrap();
        assert!(zero_read.data.is_empty());

        let dl_res = svc
            .get(&creds, &client, "/hello.txt", Some(tmp.path()), None, true)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dl_res.dest).unwrap(), b"hello updated!");

        // mkdir (create + already exists) & ls & search & rm (file + folder + missing)
        assert_eq!(
            svc.mkdir(&creds, &client, "/Projects", None).await.unwrap(),
            "dir-1"
        );
        assert!(svc.mkdir(&creds, &client, "/Projects", None).await.is_err());
        let listing = svc.ls(&creds, &client, "/", None, true).await.unwrap();
        assert_eq!(listing.folders.len(), 1);
        assert_eq!(listing.files.len(), 1);
        let found = svc
            .search(&creds, &client, "proj", None, true, 10)
            .await
            .unwrap();
        assert_eq!(found.folders.len(), 1);

        assert_eq!(
            svc.rm(&creds, &client, "/hello.txt", None).await.unwrap(),
            TrashedItemKind::File
        );
        assert_eq!(
            svc.rm(&creds, &client, "/Projects", None).await.unwrap(),
            TrashedItemKind::Folder
        );
        assert!(svc.rm(&creds, &client, "/Missing", None).await.is_err());
    }
}
