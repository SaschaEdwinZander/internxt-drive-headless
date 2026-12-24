use crate::drive_service_impl::DriveServiceImpl;
use crate::scope_target_resolver::resolve_target;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::split_filename;
use drive_api::drive_client::DriveClient;
use drive_api::drive_path::resolve_parent_and_name;
use drive_api::stored_credentials::StoredCredentials;
use tracing::warn;

impl DriveServiceImpl {
    pub(crate) async fn move_path_impl(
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

            // Validate cycles, overlaps, and type compatibility BEFORE trashing any destination.
            if source_file.is_some() && destination_folder.is_some() {
                return Err(AppError::AlreadyExists(format!(
                    "A folder already exists at the destination: {destination_path}"
                )));
            }
            if source_folder.is_some() && destination_file.is_some() {
                return Err(AppError::AlreadyExists(format!(
                    "A file already exists at the destination: {destination_path}"
                )));
            }
            if source_folder.is_some()
                && destination_path.starts_with(&format!("{}/", source_path.trim_end_matches('/')))
                || destination_folder.is_some()
                    && source_path
                        .starts_with(&format!("{}/", destination_path.trim_end_matches('/')))
            {
                return Err(AppError::InvalidPath("Overlapping trees".into()));
            }
            if let Some(source) = &source_folder {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_service_impl::SyncServiceImpl;
    use drive_api::api_dto::{FileSyncDto, FolderSyncDto};
    use drive_api::app_config::AppConfig;
    use drive_api::domain_model::SCOPE_PERSONAL;
    use drive_api::metadata_repository::MetadataRepository;
    use drive_api::stored_credentials::UserProfile;
    use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use serde_json::json;
    use std::sync::Arc;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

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
                bucket: "bbbbbbbbbbbbbbbbbbbbbbbb".into(),
                backups_bucket: None,
                root_folder_id: "root".into(),
            },
        }
    }

    async fn setup_service(
        server: &MockServer,
    ) -> (
        DriveServiceImpl,
        Arc<MetadataRepositoryImpl>,
        DriveClientImpl,
    ) {
        for url in ["/folders/sync", "/files/sync"] {
            Mock::given(method("GET"))
                .and(path(url))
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
        let bridge = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        (
            DriveServiceImpl::new(repo.clone(), sync, bridge),
            repo,
            client,
        )
    }

    #[tokio::test]
    async fn move_folder_into_descendant_rejects_without_trashing_destination() {
        let server = MockServer::start().await;
        let (service, repo, client) = setup_service(&server).await;
        let folders: Vec<FolderSyncDto> = serde_json::from_value(json!([
            {"uuid": "parent", "plainName": "parent", "parentUuid": "root", "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"},
            {"uuid": "child", "plainName": "child", "parentUuid": "parent", "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"},
            {"uuid": "dest", "plainName": "dest", "parentUuid": "child", "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"}
        ]))
        .unwrap();
        repo.upsert_folders(SCOPE_PERSONAL, &folders).await.unwrap();

        let err = service
            .move_path_impl(
                &test_creds(),
                &client,
                "/parent",
                "/parent/child/dest",
                None,
                true,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::InvalidPath(_)));
        let requests = server.received_requests().await.unwrap();
        assert!(
            !requests
                .iter()
                .any(|r| r.url.path() == "/storage/trash/add")
        );
        assert_eq!(
            repo.get_folder(SCOPE_PERSONAL, "dest")
                .await
                .unwrap()
                .unwrap()
                .status,
            "EXISTS"
        );
    }

    #[tokio::test]
    async fn move_file_over_folder_rejects_without_trashing_folder() {
        let server = MockServer::start().await;
        let (service, repo, client) = setup_service(&server).await;
        let folder: FolderSyncDto = serde_json::from_value(json!({
            "uuid": "dir", "plainName": "dir", "parentUuid": "root",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        let file: FileSyncDto = serde_json::from_value(json!({
            "uuid": "f1", "fileId": "cid", "folderUuid": "root", "plainName": "note",
            "type": "txt", "size": 3, "bucket": "bbbbbbbbbbbbbbbbbbbbbbbb",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        repo.upsert_folders(SCOPE_PERSONAL, &[folder])
            .await
            .unwrap();
        repo.upsert_files(SCOPE_PERSONAL, &[file]).await.unwrap();

        let err = service
            .move_path_impl(&test_creds(), &client, "/note.txt", "/dir", None, true)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::AlreadyExists(_)));
        let requests = server.received_requests().await.unwrap();
        assert!(
            !requests
                .iter()
                .any(|r| r.url.path() == "/storage/trash/add")
        );
    }
}
