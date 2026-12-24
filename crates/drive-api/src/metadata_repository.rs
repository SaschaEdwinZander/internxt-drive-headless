use crate::api_dto::{FileSyncDto, FolderSyncDto};
use crate::app_error::Result;
use crate::domain_model::{FileRecord, FolderRecord};
use async_trait::async_trait;

#[async_trait]
pub trait MetadataRepository: Send + Sync {
    async fn bind_account(&self, user_id: &str, personal_root_uuid: &str) -> Result<()>;
    async fn seed_root(&self, scope: &str, root_uuid: &str, name: &str) -> Result<()>;
    async fn upsert_folders(&self, scope: &str, items: &[FolderSyncDto]) -> Result<()>;
    async fn upsert_files(&self, scope: &str, items: &[FileSyncDto]) -> Result<()>;
    async fn get_last_folder_updated_at(&self, scope: &str) -> Result<Option<String>>;
    async fn get_last_file_updated_at(&self, scope: &str) -> Result<Option<String>>;
    async fn list_child_folders(&self, scope: &str, parent_uuid: &str)
    -> Result<Vec<FolderRecord>>;
    async fn list_child_files(&self, scope: &str, folder_uuid: &str) -> Result<Vec<FileRecord>>;
    async fn list_trashed_folders(&self, scope: &str) -> Result<Vec<FolderRecord>>;
    async fn list_trashed_files(&self, scope: &str) -> Result<Vec<FileRecord>>;
    async fn get_folder(&self, scope: &str, uuid: &str) -> Result<Option<FolderRecord>>;
    async fn get_file(&self, scope: &str, uuid: &str) -> Result<Option<FileRecord>>;
    async fn find_child_folder(
        &self,
        scope: &str,
        parent_uuid: &str,
        name: &str,
    ) -> Result<Option<FolderRecord>>;
    async fn find_child_file(
        &self,
        scope: &str,
        folder_uuid: &str,
        full_name: &str,
    ) -> Result<Option<FileRecord>>;
    async fn mark_folder_status(&self, scope: &str, uuid: &str, status: &str) -> Result<()>;
    async fn mark_file_status(&self, scope: &str, uuid: &str, status: &str) -> Result<()>;
    async fn clear_trashed_items(&self, scope: &str) -> Result<()>;
    async fn update_file_mtime(&self, scope: &str, uuid: &str, mtime_rfc3339: &str) -> Result<()>;
    async fn update_file_folder(&self, scope: &str, uuid: &str, folder_uuid: &str) -> Result<()>;

    async fn search_folders(
        &self,
        scope: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<FolderRecord>>;

    async fn search_files(&self, scope: &str, query: &str, limit: usize)
    -> Result<Vec<FileRecord>>;
}
