use crate::scope_target_resolver::build_workspace_target;
use async_trait::async_trait;
use drive_api::api_dto::WorkspaceDto;
use drive_api::app_error::Result;
use drive_api::domain_model::SyncStats;
use drive_api::drive_client::DriveClient;
use drive_api::service::{SyncService, WorkspaceService};
use drive_api::storage_bridge::StorageBridge;
use drive_api::stored_credentials::StoredCredentials;
use std::sync::Arc;

#[derive(Clone)]
pub struct WorkspaceServiceImpl {
    sync_service: Arc<dyn SyncService>,
    base_bridge: Arc<dyn StorageBridge>,
}

impl WorkspaceServiceImpl {
    pub fn new(sync_service: Arc<dyn SyncService>, base_bridge: Arc<dyn StorageBridge>) -> Self {
        Self {
            sync_service,
            base_bridge,
        }
    }
}

#[async_trait]
impl WorkspaceService for WorkspaceServiceImpl {
    async fn list_workspaces(&self, client: &dyn DriveClient) -> Result<Vec<WorkspaceDto>> {
        let resp = client.list_workspaces().await?;
        Ok(resp.available_workspaces)
    }

    async fn sync_workspace(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        workspace_id: &str,
    ) -> Result<(WorkspaceDto, SyncStats)> {
        let (target, ws) =
            build_workspace_target(creds, client, self.base_bridge.as_ref(), workspace_id).await?;
        let stats = self
            .sync_service
            .sync_scope(
                target.drive_client.as_ref(),
                &target.scope,
                &target.root_uuid,
                target.workspace_id.as_deref(),
            )
            .await?;
        Ok((ws, stats))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_service_impl::SyncServiceImpl;
    use drive_api::app_config::AppConfig;
    use drive_api::stored_credentials::UserProfile;
    use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn lists_and_syncs_workspace() {
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(path("/workspaces"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "availableWorkspaces": [{
                    "workspaceUser": {"id": "wu1", "key": "k", "workspaceId": "ws1", "rootFolderId": "wroot"},
                    "workspace": {"id": "ws1", "name": "Team", "rootFolderId": "wroot"}
                }]
            }))).mount(&server).await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws1/credentials"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "workspaceId": "ws1", "bucket": "wbk", "workspaceUserId": "wu1", "email": "u@e",
                "credentials": {"networkPass": "np", "networkUser": "nu"}, "tokenHeader": "th"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws1/folders/sync"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws1/files/sync"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": []})),
            )
            .mount(&server)
            .await;

        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        let sync = Arc::new(SyncServiceImpl::new(repo));
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let bridge = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());
        let svc = WorkspaceServiceImpl::new(sync, bridge);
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

        let list = svc.list_workspaces(&client).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].workspace.name, "Team");

        let (ws, stats) = svc.sync_workspace(&creds, &client, "Team").await.unwrap();
        assert_eq!(ws.workspace.id, "ws1");
        assert_eq!(stats.folders_synced, 0);
    }
}
