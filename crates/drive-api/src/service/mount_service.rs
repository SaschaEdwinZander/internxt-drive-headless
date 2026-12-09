use crate::app_error::Result;
use crate::domain_model::MountContext;
use crate::drive_client::DriveClient;
use crate::stored_credentials::StoredCredentials;
use async_trait::async_trait;

#[async_trait]
pub trait MountService: Send + Sync {
    async fn prepare_mount_context(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        workspace: Option<&str>,
        no_backups: bool,
    ) -> Result<MountContext>;
}
