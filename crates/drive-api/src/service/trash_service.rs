use crate::app_error::Result;
use crate::domain_model::{TrashedItemKind, TrashedItems};
use crate::drive_client::DriveClient;
use crate::stored_credentials::StoredCredentials;
use async_trait::async_trait;

#[async_trait]
pub trait TrashService: Send + Sync {
    async fn list_trash(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        no_sync: bool,
    ) -> Result<TrashedItems>;

    async fn delete_from_trash(
        &self,
        client: &dyn DriveClient,
        item_type: TrashedItemKind,
        uuid: &str,
    ) -> Result<()>;

    async fn empty_trash(&self, client: &dyn DriveClient) -> Result<()>;
}
