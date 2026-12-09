use crate::mcp_server_config::McpServerConfig;
use drive_api::drive_client::DriveClient;
use drive_api::service::{
    AuthService, BackupService, DriveService, TrashService, WorkspaceService,
};
use drive_api::stored_credentials::StoredCredentials;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Clone)]
pub struct McpSessionContext {
    pub auth_service: Arc<dyn AuthService>,
    pub drive_service: Arc<dyn DriveService>,
    pub workspace_service: Arc<dyn WorkspaceService>,
    pub backup_service: Arc<dyn BackupService>,
    pub trash_service: Arc<dyn TrashService>,
    pub client: Arc<dyn DriveClient>,
    pub creds: Arc<RwLock<StoredCredentials>>,
    pub credentials_file: Option<PathBuf>,
    pub config: McpServerConfig,
}

impl McpSessionContext {
    pub async fn current_creds(&self) -> StoredCredentials {
        self.creds.read().await.clone()
    }

    pub fn effective_workspace<'a>(&'a self, requested: Option<&'a str>) -> Option<&'a str> {
        requested.or(self.config.default_workspace.as_deref())
    }

    pub fn effective_no_sync(&self, requested: Option<bool>) -> bool {
        requested.unwrap_or(self.config.no_sync)
    }
}
