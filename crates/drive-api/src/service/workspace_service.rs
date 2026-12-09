use crate::api_dto::WorkspaceDto;
use crate::app_error::Result;
use crate::domain_model::SyncStats;
use crate::drive_client::DriveClient;
use crate::stored_credentials::StoredCredentials;
use async_trait::async_trait;

#[async_trait]
pub trait WorkspaceService: Send + Sync {
    async fn list_workspaces(&self, client: &dyn DriveClient) -> Result<Vec<WorkspaceDto>>;

    async fn sync_workspace(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        workspace_id: &str,
    ) -> Result<(WorkspaceDto, SyncStats)>;
}
