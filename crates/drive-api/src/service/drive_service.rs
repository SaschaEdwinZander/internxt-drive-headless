use crate::app_error::Result;
use crate::domain_model::{
    AccountStatus, BackupSyncSummary, DirListing, DownloadResult, ReadBytesResult, SearchResults,
    SyncSummary, TrashedItemKind, UploadResult,
};
use crate::drive_client::DriveClient;
use crate::stored_credentials::StoredCredentials;
use async_trait::async_trait;
use std::path::Path;

#[async_trait]
pub trait DriveService: Send + Sync {
    async fn status(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
    ) -> Result<AccountStatus>;

    async fn sync(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        workspace: Option<&str>,
        backups: bool,
    ) -> Result<(SyncSummary, Vec<BackupSyncSummary>)>;

    async fn ls(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
        no_sync: bool,
    ) -> Result<DirListing>;

    async fn search(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        query: &str,
        workspace: Option<&str>,
        no_sync: bool,
        limit: usize,
    ) -> Result<SearchResults>;

    async fn get(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        local_path: Option<&Path>,
        workspace: Option<&str>,
        no_sync: bool,
    ) -> Result<DownloadResult>;

    #[allow(clippy::too_many_arguments)]
    async fn read_bytes(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
        no_sync: bool,
        offset: u64,
        max_bytes: usize,
    ) -> Result<ReadBytesResult>;

    async fn put(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        local_path: &Path,
        remote_path: &str,
        workspace: Option<&str>,
    ) -> Result<UploadResult>;

    async fn put_bytes(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        data: &[u8],
        workspace: Option<&str>,
    ) -> Result<UploadResult>;

    async fn mkdir(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
    ) -> Result<String>;

    async fn rm(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        remote_path: &str,
        workspace: Option<&str>,
    ) -> Result<TrashedItemKind>;

    async fn move_path(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        source_path: &str,
        destination_path: &str,
        workspace: Option<&str>,
        overwrite: bool,
    ) -> Result<()>;

    async fn copy_path(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        source_path: &str,
        destination_path: &str,
        workspace: Option<&str>,
        overwrite: bool,
    ) -> Result<()>;
}
