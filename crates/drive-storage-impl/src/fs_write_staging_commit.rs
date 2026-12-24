use crate::fs_write_staging::{StagedFileVersion, StagedSession, WriteStagingImpl};
use crate::staging_quota_tracker::StagingQuota;
use chrono::{DateTime, SecondsFormat, Utc};
use drive_api::api_dto::{CreateFileDto, FileSyncDto};
use drive_api::app_error::{AppError, Result};
use drive_api::block_cache::BlockCache;
use drive_api::domain_model::{ScopeTarget, split_filename};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::process_lock::{
    DEFAULT_PROCESS_LOCK_POLL_INTERVAL, DEFAULT_PROCESS_LOCK_TIMEOUT, ProcessLockGuard,
    acquire_process_lock, scope_operation_lock_name,
};
use drive_api::write_staging::StagedTempFile;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::io::AsyncWriteExt;
use tracing::{debug, warn};

pub(crate) struct FsStagedTempFile {
    path: PathBuf,
    quota: Arc<StagingQuota>,
    reserved_bytes: u64,
}

impl StagedTempFile for FsStagedTempFile {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FsStagedTempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        self.quota.release(self.reserved_bytes);
    }
}

async fn check_commit_conflict(s: &StagedSession, repo: &dyn MetadataRepository) -> Result<()> {
    if let Some(existing_uuid) = &s.existing_uuid {
        let current = repo.get_file(&s.scope, existing_uuid).await?;
        if current.as_ref().map(StagedFileVersion::from) != s.base_version {
            return Err(AppError::Api {
                status: 409,
                message: "File changed after this write was opened; refresh and retry".into(),
            });
        }
    } else if repo
        .find_child_file(&s.scope, &s.folder_uuid, &s.file_name)
        .await?
        .is_some()
        || repo
            .find_child_folder(&s.scope, &s.folder_uuid, &s.file_name)
            .await?
            .is_some()
    {
        return Err(AppError::Api {
            status: 409,
            message: "A file with this name was created after this write was opened".into(),
        });
    }
    Ok(())
}

impl WriteStagingImpl {
    async fn acquire_scope_lock(&self, scope: &str) -> Result<Option<Box<dyn ProcessLockGuard>>> {
        let Some(process_locks) = &self.process_locks else {
            return Ok(None);
        };
        acquire_process_lock(
            process_locks.as_ref(),
            &scope_operation_lock_name(scope),
            DEFAULT_PROCESS_LOCK_TIMEOUT,
            DEFAULT_PROCESS_LOCK_POLL_INTERVAL,
        )
        .await
        .map(Some)
    }

    pub(crate) async fn commit_staged(
        &self,
        session_id: u64,
        target: &ScopeTarget,
        repo: &dyn MetadataRepository,
        read_cache: &dyn BlockCache,
    ) -> Result<Option<FileSyncDto>> {
        let lock = self.get_lock(session_id)?;
        let mut s = lock.lock().await;
        if !s.dirty {
            return Ok(None);
        }
        if target.read_only {
            return Err(AppError::InvalidPath("Scope is read-only".into()));
        }

        // Fast optimistic conflict check before uploading to the Bridge.
        check_commit_conflict(&s, repo).await?;

        if let Some(ref mut f) = s.file {
            f.flush().await?;
        }

        let _permit = self
            .upload_sem
            .acquire()
            .await
            .map_err(|e| AppError::Bridge(format!("Upload semaphore closed: {e}")))?;

        let meta = tokio::fs::metadata(&s.temp_path).await?;
        let current_size = meta.len();

        if let Ok(limits) = target.drive_client.get_file_limits().await
            && let Some(max_size) = limits.max_upload_file_size
            && current_size > max_size
        {
            return Err(AppError::Api {
                status: 402,
                message: format!(
                    "File size ({current_size} bytes) exceeds plan max_upload_file_size ({max_size} bytes)"
                ),
            });
        }

        let mtime_dt: DateTime<Utc> = s.mtime.into();
        let mtime_iso = mtime_dt.to_rfc3339_opts(SecondsFormat::Millis, true);

        // Perform the Bridge upload outside the cross-process scope lock.
        let uploaded_file_id = if current_size > 0 {
            let fid = target
                .bridge_client
                .upload_from_file(
                    &target.bridge_creds,
                    &target.mnemonic,
                    &target.bucket,
                    &s.temp_path,
                )
                .await?;
            Some(fid)
        } else {
            None
        };

        let _scope_lock = self.acquire_scope_lock(&target.scope).await?;
        let commit_result = async {
            // Re-verify conflict state under the scope lock before mutating Drive metadata.
            check_commit_conflict(&s, repo).await?;

            let saved_dto = if let Some(existing_uuid) = s.existing_uuid.clone() {
                let old_file_id = s.existing_file_id.clone();
                let old_bucket = s
                    .existing_bucket
                    .clone()
                    .unwrap_or_else(|| target.bucket.clone());

                let dto = target
                    .drive_client
                    .override_file(
                        &existing_uuid,
                        uploaded_file_id.as_deref(),
                        current_size,
                        Some(&mtime_iso),
                    )
                    .await?;

                repo.upsert_files(&target.scope, std::slice::from_ref(&dto))
                    .await?;

                if let Some(old_fid) = old_file_id
                    && !old_fid.is_empty()
                {
                    read_cache.invalidate_file(&old_fid);
                    if let Err(e) = target
                        .drive_client
                        .delete_file_content(&old_bucket, &old_fid)
                        .await
                    {
                        warn!(old_fid, error = %e, "Failed deleting superseded bucket object (non-fatal)");
                    }
                }
                dto
            } else {
                let (plain_name, ext) = split_filename(&s.file_name);
                let create_dto = CreateFileDto {
                    bucket: target.bucket.clone(),
                    file_id: uploaded_file_id.clone(),
                    encrypt_version: "03-aes".to_string(),
                    folder_uuid: s.folder_uuid.clone(),
                    size: current_size,
                    plain_name,
                    r#type: if ext.is_empty() { None } else { Some(ext) },
                    modification_time: Some(mtime_iso),
                };
                let dto = target.drive_client.create_file(&create_dto).await?;
                repo.upsert_files(&target.scope, std::slice::from_ref(&dto))
                    .await?;
                s.existing_uuid = Some(dto.uuid.clone());
                dto
            };

            s.existing_file_id = saved_dto.file_id.clone();
            s.existing_bucket = Some(saved_dto.bucket.clone());
            s.size = saved_dto.size;
            s.dirty = false;
            s.base_version = repo
                .get_file(&s.scope, &saved_dto.uuid)
                .await?
                .as_ref()
                .map(StagedFileVersion::from);

            debug!(uuid = %saved_dto.uuid, size = saved_dto.size, "Committed staged file");
            Ok(Some(saved_dto))
        }
        .await;

        if commit_result.is_err()
            && let Some(fid) = &uploaded_file_id
            && let Err(e) = target
                .drive_client
                .delete_file_content(&target.bucket, fid)
                .await
        {
            warn!(fid, error = %e, "Failed deleting orphaned bucket object after commit conflict/error");
        }
        commit_result
    }

    pub(crate) async fn close_session_impl(&self, session_id: u64) {
        if let Some((_, entry)) = self.sessions.remove(&session_id) {
            let mut s = entry.lock.lock().await;
            s.file = None;
            let _ = tokio::fs::remove_file(&s.temp_path).await;
            let released = s.reserved_bytes;
            s.reserved_bytes = 0;
            self.quota.release(released);
        }
    }

    pub(crate) async fn allocate_temp_file_impl(
        &self,
        reserved_bytes: u64,
    ) -> Result<Box<dyn StagedTempFile>> {
        self.quota.reserve(reserved_bytes, 0).await;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let path = self
            .temp_dir
            .join(format!("stage_copy_{}_{id}.bin", std::process::id()));
        if let Err(err) = tokio::fs::File::create(&path).await {
            self.quota.release(reserved_bytes);
            return Err(err.into());
        }
        Ok(Box::new(FsStagedTempFile {
            path,
            quota: self.quota.clone(),
            reserved_bytes,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive_api::write_staging::WriteStaging;
    use tempfile::TempDir;

    #[tokio::test]
    async fn allocate_temp_file_tracks_quota_and_cleans_up_on_drop() {
        let tmp = TempDir::new().unwrap();
        let stage_dir = tmp.path().join("staging");
        let staging = WriteStagingImpl::new_with_quota(stage_dir.clone(), 2, 1024).unwrap();

        let temp = staging.allocate_temp_file(256).await.unwrap();
        let temp_path = temp.path().to_path_buf();
        assert!(temp_path.starts_with(&stage_dir));
        assert!(temp_path.exists());
        assert_eq!(staging.stats().staged_bytes, 256);

        drop(temp);
        assert!(!temp_path.exists());
        assert_eq!(staging.stats().staged_bytes, 0);
    }
}
