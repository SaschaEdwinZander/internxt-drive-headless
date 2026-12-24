use crate::staging_quota_tracker::StagingQuota;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use dashmap::DashMap;
use drive_api::api_dto::{CreateFileDto, FileSyncDto};
use drive_api::app_error::{AppError, Result};
use drive_api::block_cache::BlockCache;
use drive_api::domain_model::{
    FileRecord, ScopeTarget, StagedSnapshot, StagingStats, split_filename,
};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::write_staging::WriteStaging;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Mutex, OwnedMutexGuard, Semaphore};
use tracing::{debug, info, warn};

struct StagedSession {
    scope: String,
    folder_uuid: String,
    file_name: String,
    existing_uuid: Option<String>,
    existing_file_id: Option<String>,
    existing_bucket: Option<String>,
    base_version: Option<StagedFileVersion>,
    temp_path: PathBuf,
    file: Option<tokio::fs::File>,
    hydrated: bool,
    dirty: bool,
    size: u64,
    reserved_bytes: u64,
    mtime: SystemTime,
}

#[derive(Clone, PartialEq, Eq)]
struct StagedFileVersion {
    file_id: String,
    folder_uuid: String,
    full_name: String,
    bucket: String,
    size: i64,
    status: String,
    modification_time: String,
    updated_at: String,
}

impl From<&FileRecord> for StagedFileVersion {
    fn from(file: &FileRecord) -> Self {
        Self {
            file_id: file.file_id.clone(),
            folder_uuid: file.folder_uuid.clone(),
            full_name: file.full_name(),
            bucket: file.bucket.clone(),
            size: file.size,
            status: file.status.clone(),
            modification_time: file.modification_time.clone(),
            updated_at: file.updated_at.clone(),
        }
    }
}

struct SessionEntry {
    lock: Arc<Mutex<StagedSession>>,
}

#[derive(Clone)]
pub struct WriteStagingImpl {
    temp_dir: PathBuf,
    next_id: Arc<AtomicU64>,
    sessions: Arc<DashMap<u64, SessionEntry>>,
    upload_sem: Arc<Semaphore>,
    quota: Arc<StagingQuota>,
}

fn cleanup_stale_staging_files(temp_dir: &Path) {
    let entries = match std::fs::read_dir(temp_dir) {
        Ok(e) => e,
        Err(e) => {
            warn!(
                dir = %temp_dir.display(),
                error = %e,
                "Failed scanning staging directory for orphaned files"
            );
            return;
        }
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("stage_") && name.ends_with(".bin") && path.is_file() {
            match std::fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(e) => {
                    warn!(
                        path = %path.display(),
                        error = %e,
                        "Failed removing orphaned staging file"
                    );
                }
            }
        }
    }
    if removed > 0 {
        info!(
            dir = %temp_dir.display(),
            removed,
            "Cleaned up orphaned staging files on startup"
        );
    }
}

async fn open_stage_file(path: &Path, truncate: bool) -> Result<tokio::fs::File> {
    let f = tokio::fs::OpenOptions::new()
        .create(true)
        .truncate(truncate)
        .read(true)
        .write(true)
        .open(path)
        .await?;
    Ok(f)
}

impl WriteStagingImpl {
    pub fn new(temp_dir: PathBuf, upload_concurrency: usize) -> Result<Self> {
        Self::new_with_quota(temp_dir, upload_concurrency, 0)
    }

    pub fn new_with_quota(
        temp_dir: PathBuf,
        upload_concurrency: usize,
        max_staging_bytes: u64,
    ) -> Result<Self> {
        std::fs::create_dir_all(&temp_dir)?;
        cleanup_stale_staging_files(&temp_dir);
        Ok(Self {
            temp_dir,
            next_id: Arc::new(AtomicU64::new(1)),
            sessions: Arc::new(DashMap::new()),
            upload_sem: Arc::new(Semaphore::new(upload_concurrency.max(1))),
            quota: Arc::new(StagingQuota::new(max_staging_bytes)),
        })
    }

    fn get_lock(&self, session_id: u64) -> Result<Arc<Mutex<StagedSession>>> {
        self.sessions
            .get(&session_id)
            .map(|e| e.lock.clone())
            .ok_or_else(|| AppError::NotFound(format!("Unknown staged session {session_id}")))
    }

    /// Acquires the session mutex while guaranteeing `s.reserved_bytes >= desired_total`,
    /// releasing the mutex before waiting on `self.quota` to prevent deadlocks.
    async fn lock_and_reserve(
        &self,
        session_id: u64,
        desired_total: u64,
    ) -> Result<OwnedMutexGuard<StagedSession>> {
        let lock = self.get_lock(session_id)?;
        loop {
            let s = lock.clone().lock_owned().await;
            if !self.sessions.contains_key(&session_id) {
                return Err(AppError::NotFound(format!(
                    "Unknown staged session {session_id}"
                )));
            }
            if desired_total <= s.reserved_bytes {
                return Ok(s);
            }
            let delta = desired_total - s.reserved_bytes;
            let held = s.reserved_bytes;
            drop(s);

            self.quota.reserve(delta, held).await;

            let mut s = lock.clone().lock_owned().await;
            if !self.sessions.contains_key(&session_id) {
                self.quota.release(delta);
                return Err(AppError::NotFound(format!(
                    "Unknown staged session {session_id}"
                )));
            }
            s.reserved_bytes = s.reserved_bytes.saturating_add(delta);
            if desired_total <= s.reserved_bytes {
                return Ok(s);
            }
        }
    }

    fn shrink_reservation(&self, s: &mut StagedSession, new_total: u64) {
        if s.reserved_bytes > new_total {
            let excess = s.reserved_bytes - new_total;
            s.reserved_bytes = new_total;
            self.quota.release(excess);
        }
    }

    async fn ensure_hydrated_locked(s: &mut StagedSession, target: &ScopeTarget) -> Result<()> {
        if s.hydrated {
            if s.file.is_none() {
                s.file = Some(open_stage_file(&s.temp_path, false).await?);
            }
            return Ok(());
        }
        if let Some(fid) = &s.existing_file_id
            && s.size > 0
        {
            let bucket = s.existing_bucket.as_deref().unwrap_or(&target.bucket);
            target
                .bridge_client
                .download_to_file(
                    &target.bridge_creds,
                    &target.mnemonic,
                    bucket,
                    fid,
                    &s.temp_path,
                )
                .await?;
            s.file = Some(open_stage_file(&s.temp_path, false).await?);
        } else {
            s.file = Some(open_stage_file(&s.temp_path, true).await?);
        }
        s.hydrated = true;
        Ok(())
    }
}

#[async_trait]
impl WriteStaging for WriteStagingImpl {
    fn stats(&self) -> StagingStats {
        StagingStats {
            active_sessions: self.sessions.len(),
            staged_bytes: self.quota.used_bytes(),
            max_bytes: self.quota.max_bytes(),
        }
    }

    async fn create_new(&self, scope: &str, folder_uuid: &str, file_name: &str) -> Result<u64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let temp_path = self.temp_dir.join(format!("stage_{id}.bin"));
        let file = open_stage_file(&temp_path, true).await?;
        let session = StagedSession {
            scope: scope.to_string(),
            folder_uuid: folder_uuid.to_string(),
            file_name: file_name.to_string(),
            existing_uuid: None,
            existing_file_id: None,
            existing_bucket: None,
            base_version: None,
            temp_path,
            file: Some(file),
            hydrated: true,
            dirty: true,
            size: 0,
            reserved_bytes: 0,
            mtime: SystemTime::now(),
        };
        self.sessions.insert(
            id,
            SessionEntry {
                lock: Arc::new(Mutex::new(session)),
            },
        );
        Ok(id)
    }

    async fn open_existing(&self, file: &FileRecord, truncate: bool) -> Result<u64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let temp_path = self.temp_dir.join(format!("stage_{id}.bin"));
        let is_empty_remote = file.size <= 0 || file.file_id.is_empty();
        let hydrated = truncate || is_empty_remote;
        let dirty = truncate && file.size > 0;
        let size = if truncate { 0 } else { file.size.max(0) as u64 };

        let open_file = if hydrated {
            Some(open_stage_file(&temp_path, true).await?)
        } else {
            None
        };

        let mtime = DateTime::parse_from_rfc3339(&file.modification_time)
            .map(|dt| SystemTime::from(dt.with_timezone(&Utc)))
            .unwrap_or_else(|_| SystemTime::now());

        let session = StagedSession {
            scope: file.scope.clone(),
            folder_uuid: file.folder_uuid.clone(),
            file_name: file.full_name(),
            existing_uuid: Some(file.uuid.clone()),
            existing_file_id: if file.file_id.is_empty() {
                None
            } else {
                Some(file.file_id.clone())
            },
            existing_bucket: Some(file.bucket.clone()),
            base_version: Some(StagedFileVersion::from(file)),
            temp_path,
            file: open_file,
            hydrated,
            dirty,
            size,
            reserved_bytes: 0,
            mtime,
        };
        self.sessions.insert(
            id,
            SessionEntry {
                lock: Arc::new(Mutex::new(session)),
            },
        );
        Ok(id)
    }

    async fn snapshot(&self, session_id: u64) -> Option<StagedSnapshot> {
        let entry = self.sessions.get(&session_id)?;
        let lock = entry.lock.clone();
        drop(entry);
        let s = lock.lock().await;
        Some(StagedSnapshot {
            session_id,
            scope: s.scope.clone(),
            folder_uuid: s.folder_uuid.clone(),
            file_name: s.file_name.clone(),
            existing_uuid: s.existing_uuid.clone(),
            size: s.size,
            mtime: s.mtime,
            dirty: s.dirty,
        })
    }

    async fn find_pending_create(
        &self,
        scope: &str,
        folder_uuid: &str,
        file_name: &str,
    ) -> Option<StagedSnapshot> {
        let keys: Vec<u64> = self.sessions.iter().map(|e| *e.key()).collect();
        for k in keys {
            if let Some(snap) = self.snapshot(k).await
                && snap.existing_uuid.is_none()
                && snap.scope == scope
                && snap.folder_uuid == folder_uuid
                && snap.file_name == file_name
            {
                return Some(snap);
            }
        }
        None
    }

    async fn list_pending_creates(&self, scope: &str, folder_uuid: &str) -> Vec<StagedSnapshot> {
        let keys: Vec<u64> = self.sessions.iter().map(|e| *e.key()).collect();
        let mut out = Vec::new();
        for k in keys {
            if let Some(snap) = self.snapshot(k).await
                && snap.existing_uuid.is_none()
                && snap.scope == scope
                && snap.folder_uuid == folder_uuid
            {
                out.push(snap);
            }
        }
        out
    }

    async fn update_location(&self, session_id: u64, new_folder_uuid: &str, new_name: &str) {
        if let Some(entry) = self.sessions.get(&session_id) {
            let lock = entry.lock.clone();
            drop(entry);
            let mut s = lock.lock().await;
            s.folder_uuid = new_folder_uuid.to_string();
            s.file_name = new_name.to_string();
        }
    }

    async fn set_mtime(&self, session_id: u64, mtime: SystemTime) {
        if let Some(entry) = self.sessions.get(&session_id) {
            let lock = entry.lock.clone();
            drop(entry);
            let mut s = lock.lock().await;
            s.mtime = mtime;
        }
    }

    async fn read(
        &self,
        session_id: u64,
        target: &ScopeTarget,
        read_cache: &dyn BlockCache,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>> {
        let lock = self.get_lock(session_id)?;
        let mut s = lock.lock().await;

        if len == 0 || offset >= s.size {
            return Ok(Vec::new());
        }

        if !s.hydrated
            && !s.dirty
            && let Some(fid) = &s.existing_file_id
        {
            let bucket = s
                .existing_bucket
                .as_deref()
                .unwrap_or(&target.bucket)
                .to_string();
            let total_size = s.size;
            let fid = fid.clone();
            let version = format!(
                "{}:{}",
                s.base_version
                    .as_ref()
                    .map(|base| base.updated_at.as_str())
                    .unwrap_or_default(),
                total_size
            );
            drop(s);
            return read_cache
                .read_range(
                    target.bridge_client.clone(),
                    &target.bridge_creds,
                    &target.mnemonic,
                    &bucket,
                    &fid,
                    &version,
                    total_size,
                    offset,
                    len,
                )
                .await;
        }

        if s.file.is_none() {
            s.file = Some(open_stage_file(&s.temp_path, false).await?);
        }
        let to_read = (len as u64).min(s.size - offset) as usize;
        let f = s.file.as_mut().expect("stage file opened");
        f.flush().await?;
        f.seek(std::io::SeekFrom::Start(offset)).await?;
        let mut buf = vec![0u8; to_read];
        let mut total_read = 0usize;
        while total_read < to_read {
            let n = f.read(&mut buf[total_read..]).await?;
            if n == 0 {
                break;
            }
            total_read += n;
        }
        buf.truncate(total_read);
        Ok(buf)
    }

    async fn write(
        &self,
        session_id: u64,
        target: &ScopeTarget,
        offset: u64,
        data: &[u8],
    ) -> Result<usize> {
        if target.read_only {
            return Err(AppError::InvalidPath("Scope is read-only".into()));
        }

        let end = offset.saturating_add(data.len() as u64);
        let initial_desired = {
            let lock = self.get_lock(session_id)?;
            let s = lock.lock().await;
            s.size.max(end)
        };
        let mut s = self.lock_and_reserve(session_id, initial_desired).await?;
        // Re-check desired total in case `s.size` grew while we awaited quota
        let final_desired = s.size.max(end);
        if final_desired > s.reserved_bytes {
            drop(s);
            s = self.lock_and_reserve(session_id, final_desired).await?;
        }

        Self::ensure_hydrated_locked(&mut s, target).await?;

        let f = s.file.as_mut().expect("hydrated stage file");
        f.seek(std::io::SeekFrom::Start(offset)).await?;
        f.write_all(data).await?;
        f.flush().await?;

        if end > s.size {
            s.size = end;
        }
        s.dirty = true;
        s.mtime = SystemTime::now();
        Ok(data.len())
    }

    async fn truncate(&self, session_id: u64, target: &ScopeTarget, new_size: u64) -> Result<()> {
        if target.read_only {
            return Err(AppError::InvalidPath("Scope is read-only".into()));
        }

        if new_size == 0 {
            let lock = self.get_lock(session_id)?;
            let mut s = lock.lock().await;
            if let Some(ref mut f) = s.file {
                f.flush().await?;
                f.set_len(0).await?;
            } else {
                s.file = Some(open_stage_file(&s.temp_path, true).await?);
            }
            self.shrink_reservation(&mut s, 0);
            s.hydrated = true;
            s.size = 0;
            s.dirty = true;
            s.mtime = SystemTime::now();
            return Ok(());
        }

        let initial_desired = {
            let lock = self.get_lock(session_id)?;
            let s = lock.lock().await;
            s.size.max(new_size)
        };
        let mut s = self.lock_and_reserve(session_id, initial_desired).await?;
        Self::ensure_hydrated_locked(&mut s, target).await?;
        let f = s.file.as_mut().expect("hydrated stage file");
        f.flush().await?;
        f.set_len(new_size).await?;
        self.shrink_reservation(&mut s, new_size);
        s.size = new_size;
        s.dirty = true;
        s.mtime = SystemTime::now();
        Ok(())
    }

    async fn commit(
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

            s.existing_file_id = dto.file_id.clone();
            s.existing_bucket = Some(dto.bucket.clone());
            s.size = dto.size;
            s.dirty = false;
            s.base_version = repo
                .get_file(&s.scope, &dto.uuid)
                .await?
                .as_ref()
                .map(StagedFileVersion::from);
            dto
        } else {
            let (plain_name, ext) = split_filename(&s.file_name);
            let create_dto = CreateFileDto {
                bucket: target.bucket.clone(),
                file_id: uploaded_file_id,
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
            s.existing_file_id = dto.file_id.clone();
            s.existing_bucket = Some(dto.bucket.clone());
            s.size = dto.size;
            s.dirty = false;
            s.base_version = repo
                .get_file(&s.scope, &dto.uuid)
                .await?
                .as_ref()
                .map(StagedFileVersion::from);
            dto
        };

        debug!(uuid = %saved_dto.uuid, size = saved_dto.size, "Committed staged file");
        Ok(Some(saved_dto))
    }

    async fn close_session(&self, session_id: u64) {
        if let Some((_, entry)) = self.sessions.remove(&session_id) {
            let mut s = entry.lock.lock().await;
            s.file = None;
            let _ = tokio::fs::remove_file(&s.temp_path).await;
            let released = s.reserved_bytes;
            s.reserved_bytes = 0;
            self.quota.release(released);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_block_cache::BlockCacheImpl;
    use drive_api::api_dto::DriveItemStatus;
    use drive_api::app_config::AppConfig;
    use drive_api::domain_model::{BridgeCredentials, SCOPE_PERSONAL};
    use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[tokio::test]
    async fn stages_writes_uploads_and_commits_new_and_zero_byte_files() {
        let server = MockServer::start().await;
        let bucket_id = "bbbbbbbbbbbbbbbbbbbbbbbb";

        Mock::given(method("GET"))
            .and(path("/files/limits"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "maxUploadFileSize": 104857600,
                "photosAccess": false
            })))
            .mount(&server)
            .await;

        let put_url = format!("{}/s3/upload-1", server.uri());
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/start")))
            .and(query_param("multiparts", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{ "uuid": "u-1", "url": put_url }]
            })))
            .mount(&server)
            .await;

        Mock::given(method("PUT"))
            .and(path("/s3/upload-1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/finish")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "bridge-fid-99"
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(move |req: &wiremock::Request| {
                let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                let sz = body["size"].as_u64().unwrap_or(0);
                let name = body["plainName"].as_str().unwrap_or("hello");
                ResponseTemplate::new(201).set_body_json(serde_json::json!({
                    "uuid": if sz == 0 { "file-uuid-zero" } else { "file-uuid-1" },
                    "fileId": body["fileId"],
                    "type": body["type"],
                    "size": sz,
                    "bucket": bucket_id,
                    "folderUuid": body["folderUuid"],
                    "userId": 1,
                    "createdAt": "2026-11-17T20:00:00Z",
                    "updatedAt": "2026-11-17T20:00:00Z",
                    "plainName": name,
                    "status": "EXISTS"
                }))
            })
            .mount(&server)
            .await;

        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let drive_client = Arc::new(DriveClientImpl::new(&cfg, Some("tok".into())).unwrap());
        let bridge_client = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());

        let target = ScopeTarget {
            scope: SCOPE_PERSONAL.into(),
            root_uuid: "root-1".into(),
            bucket: bucket_id.into(),
            workspace_id: None,
            drive_client,
            bridge_client,
            bridge_creds: BridgeCredentials {
                bridge_user: "u".into(),
                bridge_pass: "p".into(),
            },
            mnemonic: MNEMONIC.into(),
            read_only: false,
        };

        let repo = MetadataRepositoryImpl::open_in_memory().await.unwrap();
        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();

        let tmp = TempDir::new().unwrap();
        let cache = BlockCacheImpl::new(tmp.path().join("blocks"), 65536, 0, 1024 * 1024).unwrap();
        let mgr = WriteStagingImpl::new(tmp.path().join("tmp"), 2).unwrap();

        let sid = mgr
            .create_new(SCOPE_PERSONAL, "root-1", "hello.txt")
            .await
            .unwrap();
        mgr.write(sid, &target, 0, b"hello world").await.unwrap();
        let read_back = mgr.read(sid, &target, &cache, 6, 5).await.unwrap();
        assert_eq!(&read_back, b"world");

        let dto = mgr
            .commit(sid, &target, &repo, &cache)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(dto.uuid, "file-uuid-1");
        assert_eq!(dto.status, DriveItemStatus::Exists);

        let db_file = repo
            .find_child_file(SCOPE_PERSONAL, "root-1", "hello.txt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(db_file.file_id, "bridge-fid-99");
        mgr.close_session(sid).await;

        // Pending create management + zero-byte commit + read_only + existing file override
        let sid2 = mgr
            .create_new(SCOPE_PERSONAL, "root-1", "empty.txt")
            .await
            .unwrap();
        assert!(
            mgr.find_pending_create(SCOPE_PERSONAL, "root-1", "empty.txt")
                .await
                .is_some()
        );
        assert_eq!(
            mgr.list_pending_creates(SCOPE_PERSONAL, "root-1")
                .await
                .len(),
            1
        );

        mgr.update_location(sid2, "sub-1", "renamed.txt").await;
        let now = SystemTime::now();
        mgr.set_mtime(sid2, now).await;
        let snap2 = mgr.snapshot(sid2).await.unwrap();
        assert_eq!(snap2.folder_uuid, "sub-1");
        assert_eq!(snap2.file_name, "renamed.txt");

        let mut ro_target = target.clone();
        ro_target.read_only = true;
        assert!(mgr.write(sid2, &ro_target, 0, b"x").await.is_err());
        assert!(mgr.truncate(sid2, &ro_target, 0).await.is_err());
        assert!(mgr.commit(sid2, &ro_target, &repo, &cache).await.is_err());

        // Clean zero-byte truncate and commit (skips bridge upload)
        mgr.write(sid2, &target, 0, b"abc").await.unwrap();
        mgr.truncate(sid2, &target, 0).await.unwrap();
        assert_eq!(mgr.snapshot(sid2).await.unwrap().size, 0);
        mgr.truncate(sid2, &target, 4).await.unwrap();
        assert_eq!(mgr.snapshot(sid2).await.unwrap().size, 4);
        mgr.truncate(sid2, &target, 0).await.unwrap();

        let zero_dto = mgr
            .commit(sid2, &target, &repo, &cache)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(zero_dto.size, 0);
        // Clean session commit returns Ok(None)
        assert!(
            mgr.commit(sid2, &target, &repo, &cache)
                .await
                .unwrap()
                .is_none()
        );
        mgr.close_session(sid2).await;

        // Existing file open_existing + override_file + delete_file_content
        Mock::given(method("PUT"))
            .and(path("/files/file-uuid-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uuid": "file-uuid-1",
                "fileId": "bridge-fid-99",
                "type": "txt",
                "size": 5,
                "bucket": bucket_id,
                "folderUuid": "root-1",
                "userId": 1,
                "createdAt": "2026-11-17T20:00:00Z",
                "updatedAt": "2026-11-17T20:05:00Z",
                "plainName": "hello",
                "status": "EXISTS"
            })))
            .mount(&server)
            .await;

        Mock::given(method("DELETE"))
            .and(path(format!("/buckets/{bucket_id}/files/bridge-fid-99")))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let sid3 = mgr.open_existing(&db_file, true).await.unwrap();
        mgr.write(sid3, &target, 0, b"patch").await.unwrap();
        let ov = mgr
            .commit(sid3, &target, &repo, &cache)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ov.size, 5);
        mgr.close_session(sid3).await;
    }

    #[tokio::test]
    async fn refuses_to_commit_when_another_writer_changed_the_file() {
        let server = MockServer::start().await;
        let bucket_id = "bbbbbbbbbbbbbbbbbbbbbbbb";
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let target = ScopeTarget {
            scope: SCOPE_PERSONAL.into(),
            root_uuid: "root-1".into(),
            bucket: bucket_id.into(),
            workspace_id: None,
            drive_client: Arc::new(DriveClientImpl::new(&cfg, Some("tok".into())).unwrap()),
            bridge_client: Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap()),
            bridge_creds: BridgeCredentials {
                bridge_user: "u".into(),
                bridge_pass: "p".into(),
            },
            mnemonic: MNEMONIC.into(),
            read_only: false,
        };
        let repo = MetadataRepositoryImpl::open_in_memory().await.unwrap();
        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();
        let original = FileSyncDto {
            uuid: "file-1".into(),
            file_id: Some("bridge-old".into()),
            r#type: "txt".into(),
            size: 3,
            bucket: bucket_id.into(),
            folder_uuid: "root-1".into(),
            user_id: 1,
            modification_time: Some("2026-01-01T00:00:00Z".into()),
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            plain_name: "file".into(),
            status: DriveItemStatus::Exists,
        };
        repo.upsert_files(SCOPE_PERSONAL, std::slice::from_ref(&original))
            .await
            .unwrap();
        let original_record = repo
            .get_file(SCOPE_PERSONAL, "file-1")
            .await
            .unwrap()
            .unwrap();

        let temp = TempDir::new().unwrap();
        let cache = BlockCacheImpl::new(temp.path().join("blocks"), 65536, 0, 1024).unwrap();
        let staging = WriteStagingImpl::new(temp.path().join("staging"), 1).unwrap();
        let session_id = staging.open_existing(&original_record, true).await.unwrap();
        staging
            .write(session_id, &target, 0, b"replacement")
            .await
            .unwrap();

        let mut concurrent_update = original;
        concurrent_update.file_id = Some("bridge-new".into());
        concurrent_update.size = 11;
        concurrent_update.updated_at = "2026-01-02T00:00:00Z".into();
        repo.upsert_files(SCOPE_PERSONAL, &[concurrent_update])
            .await
            .unwrap();

        let error = staging
            .commit(session_id, &target, &repo, &cache)
            .await
            .unwrap_err();
        assert!(matches!(error, AppError::Api { status: 409, .. }));
        assert!(server.received_requests().await.unwrap().is_empty());
        staging.close_session(session_id).await;
    }

    #[tokio::test]
    async fn cleans_up_orphaned_stage_files_on_startup_and_enforces_quota_backpressure() {
        let tmp = TempDir::new().unwrap();
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();
        let orphan = stage_dir.join("stage_42.bin");
        let keep = stage_dir.join("other.txt");
        std::fs::write(&orphan, b"leftover").unwrap();
        std::fs::write(&keep, b"keep-me").unwrap();

        let mgr = WriteStagingImpl::new_with_quota(stage_dir.clone(), 2, 16).unwrap();
        assert!(!orphan.exists(), "orphan stage_*.bin should be removed");
        assert!(keep.exists(), "unrelated files must be preserved");
        assert_eq!(
            mgr.stats(),
            StagingStats {
                active_sessions: 0,
                staged_bytes: 0,
                max_bytes: 16,
            }
        );

        let cfg = AppConfig::default();
        let target = ScopeTarget {
            scope: SCOPE_PERSONAL.into(),
            root_uuid: "root-1".into(),
            bucket: "b".into(),
            workspace_id: None,
            drive_client: Arc::new(DriveClientImpl::new(&cfg, None).unwrap()),
            bridge_client: Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap()),
            bridge_creds: BridgeCredentials {
                bridge_user: "u".into(),
                bridge_pass: "p".into(),
            },
            mnemonic: MNEMONIC.into(),
            read_only: false,
        };

        let s1 = mgr
            .create_new(SCOPE_PERSONAL, "root-1", "a.bin")
            .await
            .unwrap();
        mgr.write(s1, &target, 0, &[1u8; 12]).await.unwrap();
        assert_eq!(mgr.stats().active_sessions, 1);
        assert_eq!(mgr.stats().staged_bytes, 12);

        let s2 = mgr
            .create_new(SCOPE_PERSONAL, "root-1", "b.bin")
            .await
            .unwrap();
        let mgr_bg = mgr.clone();
        let target_bg = target.clone();
        let write_s2 = tokio::spawn(async move {
            mgr_bg.write(s2, &target_bg, 0, &[2u8; 10]).await.unwrap();
        });

        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(
            !write_s2.is_finished(),
            "second session should wait when 12 + 10 > 16"
        );

        // Truncating s1 to 0 releases its 12 bytes and unblocks s2
        mgr.truncate(s1, &target, 0).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), write_s2)
            .await
            .expect("second write should unblock after s1 releases quota")
            .unwrap();
        assert_eq!(mgr.stats().staged_bytes, 10);

        mgr.close_session(s1).await;
        mgr.close_session(s2).await;
        assert_eq!(mgr.stats().active_sessions, 0);
        assert_eq!(mgr.stats().staged_bytes, 0);
    }
}
