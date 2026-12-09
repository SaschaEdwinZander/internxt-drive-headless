use crate::app_error::Result;
use crate::domain_model::{ScopeTarget, SyncStats};
use crate::drive_client::DriveClient;
use async_trait::async_trait;

#[async_trait]
pub trait SyncService: Send + Sync {
    async fn sync_scope(
        &self,
        client: &dyn DriveClient,
        scope: &str,
        root_uuid: &str,
        workspace_id: Option<&str>,
    ) -> Result<SyncStats>;

    async fn sync_folder_tree(
        &self,
        client: &dyn DriveClient,
        scope: &str,
        root_uuid: &str,
        root_name: &str,
    ) -> Result<SyncStats>;

    async fn ensure_synced_if_needed(&self, target: &ScopeTarget, no_sync: bool) -> Result<()>;
}
