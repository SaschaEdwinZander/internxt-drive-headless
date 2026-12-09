use crate::api_dto::DeviceAsFolderDto;
use crate::app_error::Result;
use crate::domain_model::{DirListing, RestoreOutcome};
use crate::drive_client::DriveClient;
use crate::stored_credentials::StoredCredentials;
use async_trait::async_trait;
use std::path::Path;

#[async_trait]
pub trait BackupService: Send + Sync {
    async fn list_backups(&self, client: &dyn DriveClient) -> Result<Vec<DeviceAsFolderDto>>;

    async fn ls_backup(
        &self,
        client: &dyn DriveClient,
        device: &str,
        path: &str,
        no_sync: bool,
    ) -> Result<DirListing>;

    #[allow(clippy::too_many_arguments)]
    async fn restore_backup(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        device: &str,
        remote_path: &str,
        local_path: &Path,
        no_sync: bool,
    ) -> Result<RestoreOutcome>;
}
