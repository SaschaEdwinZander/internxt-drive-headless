use crate::app_error::Result;
use crate::domain_model::{BridgeCredentials, DownloadShard};
use async_trait::async_trait;
use std::path::Path;
use std::sync::Arc;

#[async_trait]
pub trait StorageBridge: Send + Sync {
    fn with_workspace_header(&self, workspace_header: Option<String>) -> Arc<dyn StorageBridge>;

    async fn get_download_info(
        &self,
        creds: &BridgeCredentials,
        bucket_id: &str,
        file_id: &str,
    ) -> Result<(String, u64, Vec<DownloadShard>)>;

    async fn download_range(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>>;

    #[allow(clippy::too_many_arguments)]
    async fn download_range_with_info(
        &self,
        mnemonic: &str,
        bucket_id: &str,
        index_hex: &str,
        total_size: u64,
        shards: &[DownloadShard],
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>>;

    async fn download_to_file(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        dest_path: &Path,
    ) -> Result<u64>;

    async fn upload_from_file(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        src_path: &Path,
    ) -> Result<String>;
}
