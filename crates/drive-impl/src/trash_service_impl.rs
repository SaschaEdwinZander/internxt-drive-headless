use async_trait::async_trait;
use drive_api::app_error::Result;
use drive_api::domain_model::{SCOPE_PERSONAL, TrashedItemKind, TrashedItems};
use drive_api::drive_client::DriveClient;
use drive_api::metadata_repository::MetadataRepository;
use drive_api::service::{SyncService, TrashService};
use drive_api::stored_credentials::StoredCredentials;
use std::sync::Arc;

#[derive(Clone)]
pub struct TrashServiceImpl {
    repo: Arc<dyn MetadataRepository>,
    sync_service: Arc<dyn SyncService>,
}

impl TrashServiceImpl {
    pub fn new(repo: Arc<dyn MetadataRepository>, sync_service: Arc<dyn SyncService>) -> Self {
        Self { repo, sync_service }
    }
}

#[async_trait]
impl TrashService for TrashServiceImpl {
    async fn list_trash(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        no_sync: bool,
    ) -> Result<TrashedItems> {
        if !no_sync {
            self.sync_service
                .sync_scope(client, SCOPE_PERSONAL, &creds.user.root_folder_id, None)
                .await?;
        }
        let folders = self.repo.list_trashed_folders(SCOPE_PERSONAL).await?;
        let files = self.repo.list_trashed_files(SCOPE_PERSONAL).await?;
        Ok(TrashedItems { folders, files })
    }

    async fn delete_from_trash(
        &self,
        client: &dyn DriveClient,
        item_type: TrashedItemKind,
        uuid: &str,
    ) -> Result<()> {
        let kind_str = match item_type {
            TrashedItemKind::File => "file",
            TrashedItemKind::Folder => "folder",
        };
        client.delete_from_trash(kind_str, uuid).await?;
        match item_type {
            TrashedItemKind::File => {
                self.repo
                    .mark_file_status(SCOPE_PERSONAL, uuid, "DELETED")
                    .await?;
            }
            TrashedItemKind::Folder => {
                self.repo
                    .mark_folder_status(SCOPE_PERSONAL, uuid, "DELETED")
                    .await?;
            }
        }
        Ok(())
    }

    async fn empty_trash(&self, client: &dyn DriveClient) -> Result<()> {
        client.clear_trash().await?;
        self.repo.clear_trashed_items(SCOPE_PERSONAL).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_service_impl::SyncServiceImpl;
    use drive_api::api_dto::{DriveItemStatus, FileSyncDto, FolderSyncDto};
    use drive_api::app_config::AppConfig;
    use drive_api::stored_credentials::UserProfile;
    use drive_http_impl::DriveClientImpl;
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn lists_deletes_and_empties_trash() {
        let server = MockServer::start().await;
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
        Mock::given(method("DELETE"))
            .and(path("/storage/trash"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/storage/trash/all"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();
        repo.upsert_folders(
            SCOPE_PERSONAL,
            &[FolderSyncDto {
                uuid: "d-t".into(),
                r#type: "folder".into(),
                parent_uuid: Some("root-1".into()),
                bucket: None,
                user_id: 1,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                plain_name: "TrashDir".into(),
                status: Some(DriveItemStatus::Trashed),
                removed: true,
                deleted: false,
            }],
        )
        .await
        .unwrap();
        repo.upsert_files(
            SCOPE_PERSONAL,
            &[
                FileSyncDto {
                    uuid: "f-t".into(),
                    file_id: Some("bid".into()),
                    r#type: "txt".into(),
                    size: 1,
                    bucket: "b".into(),
                    folder_uuid: "root-1".into(),
                    user_id: 1,
                    modification_time: None,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-01T00:00:00Z".into(),
                    plain_name: "t1".into(),
                    status: DriveItemStatus::Trashed,
                },
                FileSyncDto {
                    uuid: "f-t2".into(),
                    file_id: Some("bid2".into()),
                    r#type: "txt".into(),
                    size: 1,
                    bucket: "b".into(),
                    folder_uuid: "root-1".into(),
                    user_id: 1,
                    modification_time: None,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-01T00:00:00Z".into(),
                    plain_name: "t2".into(),
                    status: DriveItemStatus::Trashed,
                },
            ],
        )
        .await
        .unwrap();

        let sync = Arc::new(SyncServiceImpl::new(repo.clone()));
        let trash = TrashServiceImpl::new(repo.clone(), sync);
        let cfg = AppConfig {
            drive_url: server.uri(),
            ..Default::default()
        };
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let creds = StoredCredentials {
            new_token: "tok".into(),
            mnemonic: "m".into(),
            private_key: None,
            user: UserProfile {
                email: "u@e".into(),
                user_id: "1".into(),
                uuid: "u".into(),
                bridge_user: "bu".into(),
                bucket: "b".into(),
                backups_bucket: None,
                root_folder_id: "root-1".into(),
            },
        };

        let listed = trash.list_trash(&creds, &client, false).await.unwrap();
        assert_eq!(listed.folders.len(), 1);
        assert_eq!(listed.files.len(), 2);

        trash
            .delete_from_trash(&client, TrashedItemKind::File, "f-t")
            .await
            .unwrap();
        trash
            .delete_from_trash(&client, TrashedItemKind::Folder, "d-t")
            .await
            .unwrap();
        assert_eq!(
            trash
                .list_trash(&creds, &client, true)
                .await
                .unwrap()
                .files
                .len(),
            1
        );

        trash.empty_trash(&client).await.unwrap();
        assert!(
            trash
                .list_trash(&creds, &client, true)
                .await
                .unwrap()
                .files
                .is_empty()
        );
    }
}
