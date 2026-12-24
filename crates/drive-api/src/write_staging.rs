use crate::api_dto::FileSyncDto;
use crate::app_error::Result;
use crate::block_cache::BlockCache;
use crate::domain_model::{FileRecord, ScopeTarget, StagedSnapshot, StagingStats};
use crate::metadata_repository::MetadataRepository;
use async_trait::async_trait;
use std::path::Path;
use std::time::SystemTime;

pub trait StagedTempFile: Send + Sync {
    fn path(&self) -> &Path;
}

#[async_trait]
pub trait WriteStaging: Send + Sync {
    async fn create_new(&self, scope: &str, folder_uuid: &str, file_name: &str) -> Result<u64>;

    async fn open_existing(&self, file: &FileRecord, truncate: bool) -> Result<u64>;
    async fn snapshot(&self, session_id: u64) -> Option<StagedSnapshot>;
    async fn find_pending_create(
        &self,
        scope: &str,
        folder_uuid: &str,
        file_name: &str,
    ) -> Option<StagedSnapshot>;
    async fn list_pending_creates(&self, scope: &str, folder_uuid: &str) -> Vec<StagedSnapshot>;
    async fn update_location(&self, session_id: u64, new_folder_uuid: &str, new_name: &str);
    async fn set_mtime(&self, session_id: u64, mtime: SystemTime);

    async fn read(
        &self,
        session_id: u64,
        target: &ScopeTarget,
        read_cache: &dyn BlockCache,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>>;

    async fn write(
        &self,
        session_id: u64,
        target: &ScopeTarget,
        offset: u64,
        data: &[u8],
    ) -> Result<usize>;

    async fn truncate(&self, session_id: u64, target: &ScopeTarget, new_size: u64) -> Result<()>;

    async fn commit(
        &self,
        session_id: u64,
        target: &ScopeTarget,
        repo: &dyn MetadataRepository,
        read_cache: &dyn BlockCache,
    ) -> Result<Option<FileSyncDto>>;

    async fn close_session(&self, session_id: u64);

    async fn allocate_temp_file(&self, reserved_bytes: u64) -> Result<Box<dyn StagedTempFile>>;

    fn stats(&self) -> StagingStats;
}
