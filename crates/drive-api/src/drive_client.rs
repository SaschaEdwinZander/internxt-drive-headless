use crate::api_dto::{
    CreateFileDto, DeviceAsFolderDto, DeviceDto, FileSyncDto, FolderSyncDto,
    GetAvailableWorkspacesResponseDto, GetFileLimitsDto, GetFilesSyncResponseDto,
    GetFoldersSyncResponseDto, GetUserLimitDto, GetUserUsageDto, LoginAccessResponse,
    LoginResponse, RefreshTokenResponse, WorkspaceCredentialsDto,
};
use crate::app_error::Result;
use async_trait::async_trait;
use std::sync::Arc;

#[async_trait]
pub trait TokenRefresher: Send + Sync {
    async fn refresh_on_unauthorized(&self, failed_token: Option<&str>) -> Result<()>;
}

#[async_trait]
pub trait DriveClient: Send + Sync {
    fn with_token(&self, token: Option<String>) -> Arc<dyn DriveClient>;
    fn with_workspace_header(&self, workspace_header: Option<String>) -> Arc<dyn DriveClient>;
    async fn set_token(&self, new_token: String);
    async fn set_token_refresher(&self, refresher: Arc<dyn TokenRefresher>);

    // --- Auth ---
    async fn auth_login(&self, email: &str) -> Result<LoginResponse>;
    async fn auth_login_access(
        &self,
        email: &str,
        encrypted_password_hash: &str,
        tfa: Option<String>,
    ) -> Result<LoginAccessResponse>;
    async fn refresh_user(&self) -> Result<RefreshTokenResponse>;
    async fn logout(&self) -> Result<()>;

    // --- User limits & usage ---
    async fn get_usage(&self) -> Result<GetUserUsageDto>;
    async fn get_limit(&self) -> Result<GetUserLimitDto>;
    async fn get_file_limits(&self) -> Result<GetFileLimitsDto>;

    // --- Sync ---
    async fn fetch_folders_sync(
        &self,
        updated_at: Option<&str>,
        cursor: Option<&str>,
        limit: usize,
        workspace_id: Option<&str>,
    ) -> Result<GetFoldersSyncResponseDto>;

    async fn fetch_files_sync(
        &self,
        updated_at: Option<&str>,
        cursor: Option<&str>,
        limit: usize,
        workspace_id: Option<&str>,
    ) -> Result<GetFilesSyncResponseDto>;

    // --- File & Folder CRUD ---
    async fn create_file(&self, dto: &CreateFileDto) -> Result<FileSyncDto>;
    async fn override_file(
        &self,
        uuid: &str,
        file_id: Option<&str>,
        size: u64,
        modification_time: Option<&str>,
    ) -> Result<FileSyncDto>;
    async fn move_file(&self, uuid: &str, destination_folder: &str) -> Result<()>;
    async fn rename_file(
        &self,
        uuid: &str,
        plain_name: &str,
        file_type: &str,
    ) -> Result<FileSyncDto>;
    async fn delete_file_content(&self, bucket_id: &str, file_id: &str) -> Result<()>;
    async fn create_folder(
        &self,
        parent_folder_uuid: &str,
        plain_name: &str,
    ) -> Result<FolderSyncDto>;
    async fn move_folder(&self, uuid: &str, destination_folder: &str) -> Result<FolderSyncDto>;
    async fn rename_folder(&self, uuid: &str, plain_name: &str) -> Result<FolderSyncDto>;

    // --- Trash ---
    async fn move_to_trash(&self, item_type: &str, uuid: &str) -> Result<()>;
    async fn delete_from_trash(&self, item_type: &str, uuid: &str) -> Result<()>;
    async fn clear_trash(&self) -> Result<()>;

    // --- Workspaces ---
    async fn list_workspaces(&self) -> Result<GetAvailableWorkspacesResponseDto>;
    async fn get_workspace_credentials(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceCredentialsDto>;

    // --- Backups ---
    async fn get_backup_devices_as_folder(&self) -> Result<Vec<DeviceAsFolderDto>>;
    async fn get_backup_devices_v2(&self, limit: usize, offset: usize) -> Result<Vec<DeviceDto>>;
    async fn fetch_folder_content_folders(
        &self,
        folder_uuid: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<GetFoldersSyncResponseDto>;
    async fn fetch_folder_content_files(
        &self,
        folder_uuid: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<GetFilesSyncResponseDto>;
}
