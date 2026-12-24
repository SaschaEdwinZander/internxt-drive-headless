use crate::drive_service_impl::DriveServiceImpl;
use crate::scope_target_resolver::resolve_target;
use chrono::{SecondsFormat, Utc};
use drive_api::api_dto::CreateFileDto;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::{FileRecord, ScopeTarget, split_filename};
use drive_api::drive_client::DriveClient;
use drive_api::drive_path::resolve_parent_and_name;
use drive_api::stored_credentials::StoredCredentials;
use drive_api::write_staging::StagedTempFile;
use std::path::Path;
use tracing::warn;

enum CopyStage {
    Managed(Box<dyn StagedTempFile>),
    Fallback(tempfile::NamedTempFile),
}

impl CopyStage {
    fn path(&self) -> &Path {
        match self {
            Self::Managed(file) => file.path(),
            Self::Fallback(file) => file.path(),
        }
    }
}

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
        let staged_copy = if size > 0 {
            let stage = match &self.staging {
                Some(staging) => CopyStage::Managed(staging.allocate_temp_file(size).await?),
                None => CopyStage::Fallback(tempfile::NamedTempFile::new()?),
            };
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
                    stage.path(),
                )
                .await?;
            Some(stage)
        } else {
            None
        };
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
        let uploaded_file_id = if let Some(stage) = staged_copy.as_ref() {
            Some(
                target
                    .bridge_client
                    .upload_from_file(
                        &target.bridge_creds,
                        &target.mnemonic,
                        &target.bucket,
                        stage.path(),
                    )
                    .await?,
            )
        } else {
            None
        };
        drop(staged_copy);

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_service_impl::SyncServiceImpl;
    use async_trait::async_trait;
    use drive_api::api_dto::{FileSyncDto, FolderSyncDto};
    use drive_api::app_config::AppConfig;
    use drive_api::block_cache::BlockCache;
    use drive_api::domain_model::{
        BridgeCredentials, DownloadShard, SCOPE_PERSONAL, StagedSnapshot, StagingStats,
    };
    use drive_api::metadata_repository::MetadataRepository;
    use drive_api::storage_bridge::StorageBridge;
    use drive_api::stored_credentials::UserProfile;
    use drive_api::write_staging::WriteStaging;
    use drive_http_impl::DriveClientImpl;
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::SystemTime;
    use tokio::sync::Mutex;
    use wiremock::matchers::{method, path as wire_path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const BUCKET: &str = "bbbbbbbbbbbbbbbbbbbbbbbb";

    struct FakeBridge {
        payload: Vec<u8>,
        uploads: AtomicUsize,
    }

    #[async_trait]
    impl StorageBridge for FakeBridge {
        fn with_workspace_header(
            &self,
            _workspace_header: Option<String>,
        ) -> Arc<dyn StorageBridge> {
            Arc::new(Self {
                payload: self.payload.clone(),
                uploads: AtomicUsize::new(self.uploads.load(Ordering::Relaxed)),
            })
        }

        async fn get_download_info(
            &self,
            _creds: &BridgeCredentials,
            _bucket_id: &str,
            _file_id: &str,
        ) -> Result<(String, u64, Vec<DownloadShard>)> {
            unimplemented!()
        }

        async fn download_range(
            &self,
            _creds: &BridgeCredentials,
            _mnemonic: &str,
            _bucket_id: &str,
            _file_id: &str,
            _offset: u64,
            _length: usize,
        ) -> Result<Vec<u8>> {
            unimplemented!()
        }

        async fn download_range_with_info(
            &self,
            _mnemonic: &str,
            _bucket_id: &str,
            _index_hex: &str,
            _total_size: u64,
            _shards: &[DownloadShard],
            _offset: u64,
            _length: usize,
        ) -> Result<Vec<u8>> {
            unimplemented!()
        }

        async fn download_to_file(
            &self,
            _creds: &BridgeCredentials,
            _mnemonic: &str,
            _bucket_id: &str,
            _file_id: &str,
            dest_path: &Path,
        ) -> Result<u64> {
            tokio::fs::write(dest_path, &self.payload).await?;
            Ok(self.payload.len() as u64)
        }

        async fn upload_from_file(
            &self,
            _creds: &BridgeCredentials,
            _mnemonic: &str,
            _bucket_id: &str,
            src_path: &Path,
        ) -> Result<String> {
            let bytes = tokio::fs::read(src_path).await?;
            assert_eq!(bytes, self.payload);
            let n = self.uploads.fetch_add(1, Ordering::Relaxed) + 1;
            Ok(format!("uploaded-{n}"))
        }
    }

    struct MockTempFile {
        path: PathBuf,
        dropped: Arc<AtomicUsize>,
    }

    impl StagedTempFile for MockTempFile {
        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for MockTempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    struct MockWriteStaging {
        dir: tempfile::TempDir,
        allocated: Arc<Mutex<Vec<u64>>>,
        dropped: Arc<AtomicUsize>,
        next: AtomicUsize,
    }

    #[async_trait]
    impl WriteStaging for MockWriteStaging {
        async fn create_new(
            &self,
            _scope: &str,
            _folder_uuid: &str,
            _file_name: &str,
        ) -> Result<u64> {
            unimplemented!()
        }
        async fn open_existing(&self, _file: &FileRecord, _truncate: bool) -> Result<u64> {
            unimplemented!()
        }
        async fn snapshot(&self, _session_id: u64) -> Option<StagedSnapshot> {
            unimplemented!()
        }
        async fn find_pending_create(
            &self,
            _scope: &str,
            _folder_uuid: &str,
            _file_name: &str,
        ) -> Option<StagedSnapshot> {
            unimplemented!()
        }
        async fn list_pending_creates(
            &self,
            _scope: &str,
            _folder_uuid: &str,
        ) -> Vec<StagedSnapshot> {
            unimplemented!()
        }
        async fn update_location(&self, _session_id: u64, _new_folder_uuid: &str, _new_name: &str) {
            unimplemented!()
        }
        async fn set_mtime(&self, _session_id: u64, _mtime: SystemTime) {
            unimplemented!()
        }
        async fn read(
            &self,
            _session_id: u64,
            _target: &ScopeTarget,
            _read_cache: &dyn BlockCache,
            _offset: u64,
            _len: usize,
        ) -> Result<Vec<u8>> {
            unimplemented!()
        }
        async fn write(
            &self,
            _session_id: u64,
            _target: &ScopeTarget,
            _offset: u64,
            _data: &[u8],
        ) -> Result<usize> {
            unimplemented!()
        }
        async fn truncate(
            &self,
            _session_id: u64,
            _target: &ScopeTarget,
            _new_size: u64,
        ) -> Result<()> {
            unimplemented!()
        }
        async fn commit(
            &self,
            _session_id: u64,
            _target: &ScopeTarget,
            _repo: &dyn MetadataRepository,
            _read_cache: &dyn BlockCache,
        ) -> Result<Option<drive_api::api_dto::FileSyncDto>> {
            unimplemented!()
        }
        async fn close_session(&self, _session_id: u64) {
            unimplemented!()
        }
        async fn allocate_temp_file(&self, reserved_bytes: u64) -> Result<Box<dyn StagedTempFile>> {
            self.allocated.lock().await.push(reserved_bytes);
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            let file_path = self.dir.path().join(format!("copy-{id}.bin"));
            tokio::fs::File::create(&file_path).await?;
            Ok(Box::new(MockTempFile {
                path: file_path,
                dropped: self.dropped.clone(),
            }))
        }
        fn stats(&self) -> StagingStats {
            StagingStats::default()
        }
    }

    fn test_creds() -> StoredCredentials {
        StoredCredentials {
            new_token: "tok".into(),
            mnemonic: "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about".into(),
            private_key: None,
            user: UserProfile {
                email: "u@example.com".into(),
                user_id: "u1".into(),
                uuid: "uuid-1".into(),
                bridge_user: "bu".into(),
                bucket: BUCKET.into(),
                backups_bucket: None,
                root_folder_id: "root".into(),
            },
        }
    }

    async fn setup_service(
        server: &MockServer,
        payload: Vec<u8>,
    ) -> (
        DriveServiceImpl,
        Arc<MetadataRepositoryImpl>,
        DriveClientImpl,
        Arc<Mutex<Vec<u64>>>,
        Arc<AtomicUsize>,
    ) {
        for url in ["/folders/sync", "/files/sync"] {
            Mock::given(method("GET"))
                .and(wire_path(url))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    if url.contains("folders") { "folders" } else { "files" }: []
                })))
                .mount(server)
                .await;
        }
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        repo.seed_root(SCOPE_PERSONAL, "root", "Root")
            .await
            .unwrap();
        let sync = Arc::new(SyncServiceImpl::new(repo.clone()));
        let bridge: Arc<dyn StorageBridge> = Arc::new(FakeBridge {
            payload,
            uploads: AtomicUsize::new(0),
        });
        let allocated = Arc::new(Mutex::new(Vec::new()));
        let dropped = Arc::new(AtomicUsize::new(0));
        let staging: Arc<dyn WriteStaging> = Arc::new(MockWriteStaging {
            dir: tempfile::tempdir().unwrap(),
            allocated: allocated.clone(),
            dropped: dropped.clone(),
            next: AtomicUsize::new(0),
        });
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let service = DriveServiceImpl::new(repo.clone(), sync, bridge).with_staging(staging);
        (service, repo, client, allocated, dropped)
    }

    fn file_dto(
        uuid: &str,
        file_id: &str,
        folder_uuid: &str,
        name: &str,
        size: u64,
    ) -> FileSyncDto {
        serde_json::from_value(json!({
            "uuid": uuid, "fileId": file_id, "folderUuid": folder_uuid,
            "plainName": name, "type": "txt", "size": size, "bucket": BUCKET,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn copy_file_uses_write_staging_and_drops_temp_file() {
        let server = MockServer::start().await;
        let payload = b"hello world".to_vec();
        let (service, repo, client, allocated, dropped) =
            setup_service(&server, payload.clone()).await;
        repo.upsert_files(
            SCOPE_PERSONAL,
            &[file_dto(
                "src",
                "src-fid",
                "root",
                "note",
                payload.len() as u64,
            )],
        )
        .await
        .unwrap();
        Mock::given(method("POST"))
            .and(wire_path("/files"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(file_dto(
                "dst",
                "uploaded-1",
                "root",
                "copy",
                payload.len() as u64
            ))))
            .mount(&server)
            .await;

        service
            .copy_path_impl(
                &test_creds(),
                &client,
                "/note.txt",
                "/copy.txt",
                None,
                false,
            )
            .await
            .unwrap();

        assert_eq!(*allocated.lock().await, vec![payload.len() as u64]);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        let copied = repo
            .find_child_file(SCOPE_PERSONAL, "root", "copy.txt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(copied.uuid, "dst");
        assert_eq!(copied.file_id, "uploaded-1");
    }

    #[tokio::test]
    async fn copy_file_respects_overwrite_flag_and_deletes_superseded_content() {
        let server = MockServer::start().await;
        let payload = b"updated".to_vec();
        let (service, repo, client, allocated, dropped) =
            setup_service(&server, payload.clone()).await;
        repo.upsert_files(
            SCOPE_PERSONAL,
            &[
                file_dto("src", "src-fid", "root", "source", payload.len() as u64),
                file_dto("dst", "old-fid", "root", "dest", 3),
            ],
        )
        .await
        .unwrap();

        let err = service
            .copy_path_impl(
                &test_creds(),
                &client,
                "/source.txt",
                "/dest.txt",
                None,
                false,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::AlreadyExists(_)));
        assert!(allocated.lock().await.is_empty());

        Mock::given(method("PUT"))
            .and(wire_path("/files/dst"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(file_dto(
                "dst",
                "uploaded-1",
                "root",
                "dest",
                payload.len() as u64
            ))))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(wire_path(format!("/files/{BUCKET}/old-fid")))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;

        service
            .copy_path_impl(
                &test_creds(),
                &client,
                "/source.txt",
                "/dest.txt",
                None,
                true,
            )
            .await
            .unwrap();

        assert_eq!(*allocated.lock().await, vec![payload.len() as u64]);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        let requests = server.received_requests().await.unwrap();
        assert!(
            requests
                .iter()
                .any(|r| r.method == "DELETE" && r.url.path() == format!("/files/{BUCKET}/old-fid"))
        );
    }

    #[tokio::test]
    async fn copy_folder_copies_tree_and_rejects_descendant_target() {
        let server = MockServer::start().await;
        let payload = b"nested".to_vec();
        let (service, repo, client, allocated, dropped) =
            setup_service(&server, payload.clone()).await;
        let src_dir: FolderSyncDto = serde_json::from_value(json!({
            "uuid": "src-dir", "plainName": "src", "parentUuid": "root",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let dst_dir: FolderSyncDto = serde_json::from_value(json!({
            "uuid": "dst-dir", "plainName": "dst", "parentUuid": "root",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        repo.upsert_folders(SCOPE_PERSONAL, &[src_dir])
            .await
            .unwrap();
        repo.upsert_files(
            SCOPE_PERSONAL,
            &[file_dto(
                "f1",
                "fid-1",
                "src-dir",
                "item",
                payload.len() as u64,
            )],
        )
        .await
        .unwrap();

        let err = service
            .copy_path_impl(&test_creds(), &client, "/src", "/src/sub", None, false)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::InvalidPath(_)));

        Mock::given(method("POST"))
            .and(wire_path("/folders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(dst_dir)))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(wire_path("/files"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!(file_dto(
                "f2",
                "uploaded-1",
                "dst-dir",
                "item",
                payload.len() as u64
            ))))
            .mount(&server)
            .await;

        service
            .copy_path_impl(&test_creds(), &client, "/src", "/dst", None, false)
            .await
            .unwrap();

        assert_eq!(*allocated.lock().await, vec![payload.len() as u64]);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        assert!(
            repo.find_child_file(SCOPE_PERSONAL, "dst-dir", "item.txt")
                .await
                .unwrap()
                .is_some()
        );
    }
}
