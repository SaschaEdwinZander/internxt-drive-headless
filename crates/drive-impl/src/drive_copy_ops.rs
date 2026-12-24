use crate::drive_service_impl::DriveServiceImpl;
use crate::scope_target_resolver::resolve_target;
use chrono::{SecondsFormat, Utc};
use drive_api::api_dto::CreateFileDto;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::{FileRecord, ScopeTarget, split_filename};
use drive_api::drive_client::DriveClient;
use drive_api::drive_path::resolve_parent_and_name;
use drive_api::stored_credentials::StoredCredentials;
use tracing::warn;

fn join_remote_path(parent: &str, name: &str) -> String {
    format!("{}/{}", parent.trim_end_matches('/'), name)
}

impl DriveServiceImpl {
    pub(crate) async fn copy_path_impl(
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

        let (initial_source_file, initial_source_folder) = {
            let _scope_lock = self.acquire_scope_lock(&target.scope).await?;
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
            } else {
                let source = source_folder.as_ref().expect("source folder checked above");
                if source_path.starts_with(&format!("{}/", destination_path.trim_end_matches('/')))
                {
                    return Err(AppError::InvalidPath("Overlapping trees".into()));
                }
                if destination_folder
                    .as_ref()
                    .is_some_and(|dest| dest.uuid == source.uuid)
                {
                    return Ok(());
                }
                if (destination_file.is_some() || destination_folder.is_some()) && !overwrite {
                    return Err(AppError::AlreadyExists(format!(
                        "Destination already exists: {destination_path}"
                    )));
                }
                let mut ancestor = Some(destination_parent.uuid.clone());
                while let Some(uuid) = ancestor {
                    if uuid == source.uuid {
                        return Err(AppError::InvalidPath(
                            "A folder cannot be copied into itself or one of its descendants"
                                .into(),
                        ));
                    }
                    ancestor = self
                        .repo
                        .get_folder(&target.scope, &uuid)
                        .await?
                        .and_then(|folder| folder.parent_uuid);
                }
            }
            (source_file, source_folder)
        };

        if let Some(source) = initial_source_file {
            return self
                .copy_file_to_path(&target, &source, destination_path, overwrite)
                .await;
        }

        let source = initial_source_folder.expect("source folder checked above");
        self.copy_folder_tree(&target, source.uuid, destination_path, overwrite)
            .await
    }

    async fn copy_folder_tree(
        &self,
        target: &ScopeTarget,
        source_root_uuid: String,
        destination_path: &str,
        overwrite: bool,
    ) -> Result<()> {
        let mut remote_changed = false;
        let result = async {
            let root_copy_uuid = {
                let _scope_lock = self.acquire_scope_lock(&target.scope).await?;
                let (destination_parent, destination_name) = resolve_parent_and_name(
                    self.repo.as_ref(),
                    &target.scope,
                    &target.root_uuid,
                    destination_path,
                )
                .await?;
                let destination_file = self
                    .repo
                    .find_child_file(&target.scope, &destination_parent.uuid, &destination_name)
                    .await?;
                let destination_folder = self
                    .repo
                    .find_child_folder(&target.scope, &destination_parent.uuid, &destination_name)
                    .await?;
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
                let root_copy = target
                    .drive_client
                    .create_folder(&destination_parent.uuid, &destination_name)
                    .await?;
                remote_changed = true;
                let root_copy_uuid = root_copy.uuid.clone();
                self.repo
                    .upsert_folders(&target.scope, std::slice::from_ref(&root_copy))
                    .await?;
                root_copy_uuid
            };

            let mut pending = vec![(
                source_root_uuid,
                root_copy_uuid,
                destination_path.to_string(),
            )];
            while let Some((source_uuid, destination_uuid, destination_dir)) = pending.pop() {
                let files_to_copy = {
                    let _scope_lock = self.acquire_scope_lock(&target.scope).await?;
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
                    self.repo
                        .list_child_files(&target.scope, &source_uuid)
                        .await?
                };
                for file in files_to_copy {
                    remote_changed = true;
                    self.copy_file_to_path(
                        target,
                        &file,
                        &join_remote_path(&destination_dir, &file.full_name()),
                        overwrite,
                    )
                    .await?;
                }
            }
            Ok(())
        }
        .await;

        if result.is_err()
            && remote_changed
            && let Err(error) = self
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
        result
    }

    async fn copy_file_to_path(
        &self,
        target: &ScopeTarget,
        source: &FileRecord,
        destination_path: &str,
        overwrite: bool,
    ) -> Result<()> {
        if source.size > 0 && source.file_id.is_empty() {
            return Err(AppError::InvalidPath("Missing source content".into()));
        }
        let size = source.size.max(0) as u64;
        if self.staging_max_bytes > 0 && size > self.staging_max_bytes {
            return Err(AppError::Io(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                format!(
                    "File size ({size} bytes) exceeds staging limit ({} bytes)",
                    self.staging_max_bytes
                ),
            )));
        }
        let staged_copy = match &self.staging_dir {
            Some(dir) => {
                std::fs::create_dir_all(dir)?;
                tempfile::NamedTempFile::new_in(dir)?
            }
            None => tempfile::NamedTempFile::new()?,
        };
        if size > 0 {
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
        let uploaded_file_id = if size > 0 {
            Some(
                target
                    .bridge_client
                    .upload_from_file(
                        &target.bridge_creds,
                        &target.mnemonic,
                        &target.bucket,
                        staged_copy.path(),
                    )
                    .await?,
            )
        } else {
            None
        };

        let _scope_lock = self.acquire_scope_lock(&target.scope).await?;
        let commit_result = async {
            let (parent, name) = resolve_parent_and_name(
                self.repo.as_ref(),
                &target.scope,
                &target.root_uuid,
                destination_path,
            )
            .await?;
            if self
                .repo
                .find_child_folder(&target.scope, &parent.uuid, &name)
                .await?
                .is_some()
            {
                return Err(AppError::AlreadyExists(format!(
                    "A folder already exists at the destination: {destination_path}"
                )));
            }
            let existing = self
                .repo
                .find_child_file(&target.scope, &parent.uuid, &name)
                .await?;
            if existing.is_some() && !overwrite {
                return Err(AppError::AlreadyExists(format!(
                    "Destination already exists: {destination_path}"
                )));
            }
            let mtime_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            if let Some(existing) = existing {
                let dto = target
                    .drive_client
                    .override_file(
                        &existing.uuid,
                        uploaded_file_id.as_deref(),
                        size,
                        Some(&mtime_iso),
                    )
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
            } else {
                let (plain_name, ext) = split_filename(&name);
                let dto = target
                    .drive_client
                    .create_file(&CreateFileDto {
                        bucket: target.bucket.clone(),
                        file_id: uploaded_file_id.clone(),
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
            }
            Ok(())
        }
        .await;

        if commit_result.is_err()
            && let Some(fid) = &uploaded_file_id
        {
            let _ = target
                .drive_client
                .delete_file_content(&target.bucket, fid)
                .await;
        }
        commit_result
    }
}
