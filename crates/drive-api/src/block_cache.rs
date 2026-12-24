use crate::app_error::Result;
use crate::domain_model::BridgeCredentials;
use crate::storage_bridge::StorageBridge;
use async_trait::async_trait;
use std::sync::Arc;

#[async_trait]
pub trait BlockCache: Send + Sync {
    fn invalidate_file(&self, file_id: &str);

    #[allow(clippy::too_many_arguments)]
    async fn read_range(
        &self,
        bridge: Arc<dyn StorageBridge>,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        version: &str,
        total_size: u64,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>>;
}
