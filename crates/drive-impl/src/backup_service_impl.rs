use async_trait::async_trait;
use drive_api::api_dto::DeviceAsFolderDto;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::{BridgeCredentials, DirListing, RestoreOutcome, backup_scope};
use drive_api::drive_client::DriveClient;
use drive_api::drive_path::{resolve_folder_path, resolve_parent_and_name};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::service::{BackupService, SyncService};
use drive_api::storage_bridge::StorageBridge;
use drive_api::stored_credentials::StoredCredentials;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct BackupServiceImpl {
    repo: Arc<dyn MetadataRepository>,
    sync_service: Arc<dyn SyncService>,
    base_bridge: Arc<dyn StorageBridge>,
}

impl BackupServiceImpl {
    pub fn new(
        repo: Arc<dyn MetadataRepository>,
        sync_service: Arc<dyn SyncService>,
        base_bridge: Arc<dyn StorageBridge>,
    ) -> Self {
        Self {
            repo,
            sync_service,
            base_bridge,
        }
    }

    async fn find_backup_device(
        &self,
        client: &dyn DriveClient,
        device: &str,
    ) -> Result<DeviceAsFolderDto> {
        let devices = client.get_backup_devices_as_folder().await?;
        devices
            .into_iter()
            .find(|d| d.is_active() && (d.uuid == device || d.plain_name == device))
            .ok_or_else(|| AppError::NotFound(format!("Backup device '{device}' not found")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn restore_folder_recursive(
        &self,
        bridge_creds: &BridgeCredentials,
        mnemonic: &str,
        default_bucket: &str,
        scope: &str,
        folder_uuid: &str,
        dest_dir: &Path,
    ) -> Result<usize> {
        tokio::fs::create_dir_all(dest_dir).await?;
        let mut count = 0usize;

        let files = self.repo.list_child_files(scope, folder_uuid).await?;
        for f in files {
            let target_path = dest_dir.join(f.full_name());
            if f.size == 0 || f.file_id.is_empty() {
                tokio::fs::File::create(&target_path).await?;
            } else {
                let b = if f.bucket.is_empty() {
                    default_bucket
                } else {
                    f.bucket.as_str()
                };
                self.base_bridge
                    .download_to_file(bridge_creds, mnemonic, b, &f.file_id, &target_path)
                    .await?;
            }
            count += 1;
        }

        let sub_folders = self.repo.list_child_folders(scope, folder_uuid).await?;
        for sub in sub_folders {
            let sub_dest = dest_dir.join(&sub.plain_name);
            count += Box::pin(self.restore_folder_recursive(
                bridge_creds,
                mnemonic,
                default_bucket,
                scope,
                &sub.uuid,
                &sub_dest,
            ))
            .await?;
        }

        Ok(count)
    }
}

#[async_trait]
impl BackupService for BackupServiceImpl {
    async fn list_backups(&self, client: &dyn DriveClient) -> Result<Vec<DeviceAsFolderDto>> {
        let devices = client.get_backup_devices_as_folder().await?;
        Ok(devices.into_iter().filter(|d| d.is_active()).collect())
    }

    async fn ls_backup(
        &self,
        client: &dyn DriveClient,
        device: &str,
        path: &str,
        no_sync: bool,
    ) -> Result<DirListing> {
        let dev = self.find_backup_device(client, device).await?;
        let scope = backup_scope(&dev.uuid);
        if !no_sync || self.repo.get_folder(&scope, &dev.uuid).await?.is_none() {
            self.sync_service
                .sync_folder_tree(client, &scope, &dev.uuid, &dev.plain_name)
                .await?;
        }
        let folder = resolve_folder_path(self.repo.as_ref(), &scope, &dev.uuid, path).await?;
        let folders = self.repo.list_child_folders(&scope, &folder.uuid).await?;
        let files = self.repo.list_child_files(&scope, &folder.uuid).await?;
        Ok(DirListing { folders, files })
    }

    async fn restore_backup(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        device: &str,
        remote_path: &str,
        local_path: &Path,
        no_sync: bool,
    ) -> Result<RestoreOutcome> {
        let dev = self.find_backup_device(client, device).await?;
        let scope = backup_scope(&dev.uuid);
        if !no_sync || self.repo.get_folder(&scope, &dev.uuid).await?.is_none() {
            self.sync_service
                .sync_folder_tree(client, &scope, &dev.uuid, &dev.plain_name)
                .await?;
        }
        let bridge_creds = BridgeCredentials {
            bridge_user: creds.user.bridge_user.clone(),
            bridge_pass: creds.user.user_id.clone(),
        };
        let default_bucket = dev
            .bucket
            .clone()
            .or_else(|| creds.user.backups_bucket.clone())
            .unwrap_or_else(|| creds.user.bucket.clone());

        if let Ok(folder) =
            resolve_folder_path(self.repo.as_ref(), &scope, &dev.uuid, remote_path).await
        {
            let count = self
                .restore_folder_recursive(
                    &bridge_creds,
                    &creds.mnemonic,
                    &default_bucket,
                    &scope,
                    &folder.uuid,
                    local_path,
                )
                .await?;
            Ok(RestoreOutcome::RestoredFolder {
                files: count,
                dest: local_path.to_path_buf(),
            })
        } else {
            let (parent, name) =
                resolve_parent_and_name(self.repo.as_ref(), &scope, &dev.uuid, remote_path).await?;
            let file = self
                .repo
                .find_child_file(&scope, &parent.uuid, &name)
                .await?
                .ok_or_else(|| {
                    AppError::NotFound(format!("Backup item not found: {remote_path}"))
                })?;
            let dest = if local_path.is_dir() {
                local_path.join(&name)
            } else {
                local_path.to_path_buf()
            };
            if file.size == 0 || file.file_id.is_empty() {
                tokio::fs::File::create(&dest).await?;
            } else {
                let b = if file.bucket.is_empty() {
                    default_bucket.as_str()
                } else {
                    file.bucket.as_str()
                };
                self.base_bridge
                    .download_to_file(&bridge_creds, &creds.mnemonic, b, &file.file_id, &dest)
                    .await?;
            }
            Ok(RestoreOutcome::RestoredFile { dest })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_service_impl::SyncServiceImpl;
    use drive_api::app_config::AppConfig;
    use drive_api::crypto::aes_ctr_cipher::CtrStreamCipher;
    use drive_api::crypto::file_key_derivation::{generate_file_key, shard_hash_bytes};
    use drive_api::stored_credentials::UserProfile;
    use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[tokio::test]
    async fn lists_browses_and_restores_backups_recursively() {
        let server = MockServer::start().await;
        let bucket_id = "dddddddddddddddddddddddd";
        let index_bytes = [0x44u8; 32];
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = generate_file_key(MNEMONIC, bucket_id, &index_bytes).unwrap();
        let plain = b"backed-up-content".to_vec();
        let mut ct = plain.clone();
        CtrStreamCipher::new(&key, &iv).apply_in_place(&mut ct);
        let to_hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let hash = to_hex(&shard_hash_bytes(&ct));

        Mock::given(method("GET")).and(path("/backup/deviceAsFolder"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"uuid": "dev-1", "plainName": "Laptop", "bucket": bucket_id, "removed": false, "deleted": false}
            ]))).mount(&server).await;
        Mock::given(method("GET")).and(path("/folders/v2/content/dev-1/folders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "folders": [{"uuid": "sub-1", "type": "folder", "parentUuid": "dev-1", "userId": 1, "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z", "plainName": "Docs", "status": "EXISTS"}]
            }))).mount(&server).await;
        Mock::given(method("GET")).and(path("/folders/v2/content/dev-1/files"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "files": [{"uuid": "bf-1", "fileId": "fid-1", "type": "txt", "size": plain.len(), "bucket": bucket_id, "folderUuid": "dev-1", "userId": 1, "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z", "plainName": "note", "status": "EXISTS"}]
            }))).mount(&server).await;
        Mock::given(method("GET"))
            .and(path("/folders/v2/content/sub-1/folders"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/folders/v2/content/sub-1/files"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "files": [{"uuid": "bf-0", "fileId": "", "type": "", "size": 0, "bucket": bucket_id, "folderUuid": "sub-1", "userId": 1, "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z", "plainName": "empty", "status": "EXISTS"}]
            }))).mount(&server).await;
        Mock::given(method("GET")).and(path(format!("/buckets/{bucket_id}/files/fid-1/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "bucket": bucket_id, "index": to_hex(&index_bytes), "size": plain.len(), "version": 2,
                "shards": [{"index": 0, "size": ct.len(), "hash": hash, "url": format!("{}/s3/bk1", server.uri())}]
            }))).mount(&server).await;
        Mock::given(method("GET"))
            .and(path("/s3/bk1"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(ct))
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
        let svc = BackupServiceImpl::new(repo, sync, bridge);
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
                root_folder_id: "root".into(),
            },
        };

        let devs = svc.list_backups(&client).await.unwrap();
        assert_eq!(devs.len(), 1);
        let listing = svc.ls_backup(&client, "Laptop", "/", false).await.unwrap();
        assert_eq!(listing.folders.len(), 1);
        assert_eq!(listing.files.len(), 1);

        let tmp = TempDir::new().unwrap();
        let out_dir = tmp.path().join("restored_tree");
        let res_dir = svc
            .restore_backup(&creds, &client, "Laptop", "/", &out_dir, true)
            .await
            .unwrap();
        assert!(matches!(
            res_dir,
            RestoreOutcome::RestoredFolder { files: 2, .. }
        ));
        assert_eq!(std::fs::read(out_dir.join("note.txt")).unwrap(), plain);
        assert_eq!(std::fs::read(out_dir.join("Docs/empty")).unwrap().len(), 0);

        let single_out = tmp.path().join("single.txt");
        let res_file = svc
            .restore_backup(&creds, &client, "dev-1", "/note.txt", &single_out, true)
            .await
            .unwrap();
        assert!(matches!(res_file, RestoreOutcome::RestoredFile { .. }));
        assert_eq!(std::fs::read(&single_out).unwrap(), plain);

        assert!(
            svc.ls_backup(&client, "missing-dev", "/", true)
                .await
                .is_err()
        );
    }
}
