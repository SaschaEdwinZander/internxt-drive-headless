use crate::mcp_session_context::McpSessionContext;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use drive_api::app_error::AppError;
use drive_api::domain_model::{FileRecord, FolderRecord, TrashedItemKind};
use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};

fn app_err(err: AppError) -> McpError {
    match err {
        AppError::NotFound(msg) => McpError::invalid_params(msg, None),
        AppError::InvalidPath(msg) | AppError::AlreadyExists(msg) => {
            McpError::invalid_params(msg, None)
        }
        other => McpError::internal_error(other.to_string(), None),
    }
}

fn json_ok<T: Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| McpError::internal_error(format!("JSON serialization error: {e}"), None))?;
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

#[derive(Debug, Serialize)]
struct FolderOut {
    uuid: String,
    parent_uuid: Option<String>,
    name: String,
    updated_at: String,
}

impl From<&FolderRecord> for FolderOut {
    fn from(f: &FolderRecord) -> Self {
        Self {
            uuid: f.uuid.clone(),
            parent_uuid: f.parent_uuid.clone(),
            name: f.plain_name.clone(),
            updated_at: f.updated_at.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
struct FileOut {
    uuid: String,
    folder_uuid: String,
    name: String,
    size: i64,
    modification_time: String,
    updated_at: String,
}

impl From<&FileRecord> for FileOut {
    fn from(f: &FileRecord) -> Self {
        Self {
            uuid: f.uuid.clone(),
            folder_uuid: f.folder_uuid.clone(),
            name: f.full_name(),
            size: f.size,
            modification_time: f.modification_time.clone(),
            updated_at: f.updated_at.clone(),
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SyncParams {
    #[schemars(description = "Optional workspace ID to sync instead of personal drive")]
    pub workspace: Option<String>,
    #[schemars(description = "Also sync active backup device trees")]
    pub backups: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LsParams {
    #[schemars(description = "Remote folder path (default '/')")]
    pub path: Option<String>,
    #[schemars(description = "Optional workspace ID")]
    pub workspace: Option<String>,
    #[schemars(description = "Skip syncing before reading local metadata cache")]
    pub no_sync: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SearchParams {
    #[schemars(description = "Case-insensitive substring query matching file or folder names")]
    pub query: String,
    #[schemars(description = "Optional workspace ID")]
    pub workspace: Option<String>,
    #[schemars(description = "Skip syncing before searching local metadata cache")]
    pub no_sync: Option<bool>,
    #[schemars(description = "Maximum number of results per kind (default 50, max 500)")]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadFileParams {
    #[schemars(description = "Full remote file path (e.g. '/Documents/notes.txt')")]
    pub remote_path: String,
    #[schemars(description = "Optional workspace ID")]
    pub workspace: Option<String>,
    #[schemars(description = "Skip syncing before resolving path")]
    pub no_sync: Option<bool>,
    #[schemars(description = "Byte offset to start reading from (default 0)")]
    pub offset: Option<u64>,
    #[schemars(description = "Maximum bytes to return (clamped to server max_read_bytes)")]
    pub max_bytes: Option<usize>,
    #[schemars(description = "Output encoding: 'utf8' (default) or 'base64'")]
    pub encoding: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WriteFileParams {
    #[schemars(description = "Destination remote file path (e.g. '/Documents/notes.txt')")]
    pub remote_path: String,
    #[schemars(
        description = "File content (UTF-8 string or Base64 string when encoding='base64')"
    )]
    pub content: String,
    #[schemars(description = "Input encoding: 'utf8' (default) or 'base64'")]
    pub encoding: Option<String>,
    #[schemars(description = "Optional workspace ID")]
    pub workspace: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PathOpParams {
    #[schemars(description = "Remote file or folder path")]
    pub remote_path: String,
    #[schemars(description = "Optional workspace ID")]
    pub workspace: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct BackupLsParams {
    #[schemars(description = "Backup device name or UUID")]
    pub device: String,
    #[schemars(description = "Path inside the backup device tree (default '/')")]
    pub path: Option<String>,
    #[schemars(description = "Skip syncing before listing")]
    pub no_sync: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TrashListParams {
    #[schemars(description = "Skip syncing before listing trashed items")]
    pub no_sync: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TrashDeleteParams {
    #[schemars(description = "Item kind: 'file' or 'folder'")]
    pub item_type: String,
    #[schemars(description = "UUID of the trashed item")]
    pub uuid: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TrashEmptyParams {
    #[schemars(description = "Must be set to true to confirm permanently emptying Trash")]
    pub confirm: bool,
}

#[derive(Clone)]
pub struct DriveMcpServerImpl {
    ctx: McpSessionContext,
    tool_router: ToolRouter<Self>,
}

impl DriveMcpServerImpl {
    pub fn new(ctx: McpSessionContext) -> Self {
        let mut tool_router = Self::tool_router();
        if !ctx.config.enable_writing {
            tool_router.remove_route("drive_write_file");
            tool_router.remove_route("drive_mkdir");
            tool_router.remove_route("drive_rm");
        }
        if !(ctx.config.enable_writing && ctx.config.allow_destructive) {
            tool_router.remove_route("drive_trash_delete");
            tool_router.remove_route("drive_trash_empty");
        }
        Self { ctx, tool_router }
    }

    fn require_write(&self) -> Result<(), McpError> {
        if !self.ctx.config.enable_writing {
            return Err(McpError::invalid_request(
                "Write operations are disabled (server is in read-only mode; pass --enable-writing or set MCP_ENABLE_WRITING=true)",
                None,
            ));
        }
        Ok(())
    }

    fn require_destructive(&self) -> Result<(), McpError> {
        self.require_write()?;
        if !self.ctx.config.allow_destructive {
            return Err(McpError::invalid_request(
                "Destructive trash operations are disabled (pass --allow-destructive or set MCP_ALLOW_DESTRUCTIVE=true)",
                None,
            ));
        }
        Ok(())
    }
}

#[tool_router]
impl DriveMcpServerImpl {
    #[tool(description = "Show current Internxt account status, token state, and storage usage")]
    async fn drive_status(&self) -> Result<CallToolResult, McpError> {
        let creds = self.ctx.current_creds().await;
        let status = self
            .ctx
            .drive_service
            .status(&creds, self.ctx.client.as_ref())
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "email": status.credentials.user.email,
            "user_id": status.credentials.user.user_id,
            "root_folder_uuid": status.credentials.user.root_folder_id,
            "token_status": format!("{:?}", status.token_status),
            "used_bytes": status.usage.total,
            "limit_bytes": status.limit.max_space_bytes,
            "write_enabled": self.ctx.config.enable_writing,
            "destructive_enabled": self.ctx.config.enable_writing && self.ctx.config.allow_destructive,
        }))
    }

    #[tool(description = "Synchronize remote Internxt metadata into the local SQLite index")]
    async fn drive_sync(
        &self,
        Parameters(params): Parameters<SyncParams>,
    ) -> Result<CallToolResult, McpError> {
        let creds = self.ctx.current_creds().await;
        let ws = self.ctx.effective_workspace(params.workspace.as_deref());
        let (summary, backup_summaries) = self
            .ctx
            .drive_service
            .sync(
                &creds,
                self.ctx.client.as_ref(),
                ws,
                params.backups.unwrap_or(false),
            )
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "scope": summary.scope,
            "folders_synced": summary.stats.folders_synced,
            "files_synced": summary.stats.files_synced,
            "backups": backup_summaries.iter().map(|b| serde_json::json!({
                "device_name": b.device_name,
                "device_uuid": b.device_uuid,
                "folders_synced": b.stats.folders_synced,
                "files_synced": b.stats.files_synced,
            })).collect::<Vec<_>>(),
        }))
    }

    #[tool(description = "List folders and files at a remote Internxt Drive path")]
    async fn drive_ls(
        &self,
        Parameters(params): Parameters<LsParams>,
    ) -> Result<CallToolResult, McpError> {
        let creds = self.ctx.current_creds().await;
        let path = params.path.as_deref().unwrap_or("/");
        let ws = self.ctx.effective_workspace(params.workspace.as_deref());
        let no_sync = self.ctx.effective_no_sync(params.no_sync);
        let listing = self
            .ctx
            .drive_service
            .ls(&creds, self.ctx.client.as_ref(), path, ws, no_sync)
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "path": path,
            "folders": listing.folders.iter().map(FolderOut::from).collect::<Vec<_>>(),
            "files": listing.files.iter().map(FileOut::from).collect::<Vec<_>>(),
        }))
    }

    #[tool(description = "Search files and folders by name (case-insensitive substring match)")]
    async fn drive_search(
        &self,
        Parameters(params): Parameters<SearchParams>,
    ) -> Result<CallToolResult, McpError> {
        let creds = self.ctx.current_creds().await;
        let ws = self.ctx.effective_workspace(params.workspace.as_deref());
        let no_sync = self.ctx.effective_no_sync(params.no_sync);
        let limit = params.limit.unwrap_or(50).clamp(1, 500);
        let results = self
            .ctx
            .drive_service
            .search(
                &creds,
                self.ctx.client.as_ref(),
                &params.query,
                ws,
                no_sync,
                limit,
            )
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "query": params.query,
            "folders": results.folders.iter().map(FolderOut::from).collect::<Vec<_>>(),
            "files": results.files.iter().map(FileOut::from).collect::<Vec<_>>(),
        }))
    }

    #[tool(
        description = "Decrypt and read a remote file's contents (UTF-8 text or Base64, bounded by max_read_bytes)"
    )]
    async fn drive_read_file(
        &self,
        Parameters(params): Parameters<ReadFileParams>,
    ) -> Result<CallToolResult, McpError> {
        let creds = self.ctx.current_creds().await;
        let ws = self.ctx.effective_workspace(params.workspace.as_deref());
        let no_sync = self.ctx.effective_no_sync(params.no_sync);
        let offset = params.offset.unwrap_or(0);
        let max_bytes = params
            .max_bytes
            .unwrap_or(self.ctx.config.max_read_bytes)
            .min(self.ctx.config.max_read_bytes);
        let encoding = params.encoding.as_deref().unwrap_or("utf8");

        let res = self
            .ctx
            .drive_service
            .read_bytes(
                &creds,
                self.ctx.client.as_ref(),
                &params.remote_path,
                ws,
                no_sync,
                offset,
                max_bytes,
            )
            .await
            .map_err(app_err)?;

        let bytes_read = res.data.len();
        let (actual_encoding, content) = match encoding {
            "base64" => ("base64", BASE64.encode(&res.data)),
            "utf8" => match String::from_utf8(res.data) {
                Ok(text) => ("utf8", text),
                Err(e) => ("base64", BASE64.encode(e.into_bytes())),
            },
            other => {
                return Err(McpError::invalid_params(
                    format!("Unsupported encoding '{other}' (expected 'utf8' or 'base64')"),
                    None,
                ));
            }
        };

        json_ok(&serde_json::json!({
            "remote_path": params.remote_path,
            "total_size": res.total_size,
            "offset": res.offset,
            "bytes_read": bytes_read,
            "truncated": res.truncated,
            "encoding": actual_encoding,
            "content": content,
        }))
    }

    #[tool(description = "List available Internxt Workspaces")]
    async fn drive_workspaces_list(&self) -> Result<CallToolResult, McpError> {
        let workspaces = self
            .ctx
            .workspace_service
            .list_workspaces(self.ctx.client.as_ref())
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "workspaces": workspaces.iter().map(|w| serde_json::json!({
                "id": w.workspace.id,
                "name": w.workspace.name,
                "root_folder_uuid": w.workspace_user.root_folder_id,
                "deactivated": w.workspace_user.deactivated.unwrap_or(false),
            })).collect::<Vec<_>>(),
        }))
    }

    #[tool(description = "List active Internxt Backup devices")]
    async fn drive_backups_list(&self) -> Result<CallToolResult, McpError> {
        let devices = self
            .ctx
            .backup_service
            .list_backups(self.ctx.client.as_ref())
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "devices": devices.iter().map(|d| serde_json::json!({
                "uuid": d.uuid,
                "name": d.plain_name,
                "active": d.is_active(),
            })).collect::<Vec<_>>(),
        }))
    }

    #[tool(description = "List files and folders inside a backup device tree")]
    async fn drive_backups_ls(
        &self,
        Parameters(params): Parameters<BackupLsParams>,
    ) -> Result<CallToolResult, McpError> {
        let path = params.path.as_deref().unwrap_or("/");
        let no_sync = self.ctx.effective_no_sync(params.no_sync);
        let listing = self
            .ctx
            .backup_service
            .ls_backup(self.ctx.client.as_ref(), &params.device, path, no_sync)
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "device": params.device,
            "path": path,
            "folders": listing.folders.iter().map(FolderOut::from).collect::<Vec<_>>(),
            "files": listing.files.iter().map(FileOut::from).collect::<Vec<_>>(),
        }))
    }

    #[tool(description = "List items currently in Internxt Trash")]
    async fn drive_trash_list(
        &self,
        Parameters(params): Parameters<TrashListParams>,
    ) -> Result<CallToolResult, McpError> {
        let creds = self.ctx.current_creds().await;
        let no_sync = self.ctx.effective_no_sync(params.no_sync);
        let trashed = self
            .ctx
            .trash_service
            .list_trash(&creds, self.ctx.client.as_ref(), no_sync)
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "folders": trashed.folders.iter().map(FolderOut::from).collect::<Vec<_>>(),
            "files": trashed.files.iter().map(FileOut::from).collect::<Vec<_>>(),
        }))
    }

    #[tool(
        description = "Encrypt and upload/overwrite a file in Internxt Drive (requires --enable-writing)"
    )]
    async fn drive_write_file(
        &self,
        Parameters(params): Parameters<WriteFileParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_write()?;
        let bytes = match params.encoding.as_deref().unwrap_or("utf8") {
            "utf8" => params.content.into_bytes(),
            "base64" => BASE64.decode(&params.content).map_err(|e| {
                McpError::invalid_params(format!("Invalid base64 content: {e}"), None)
            })?,
            other => {
                return Err(McpError::invalid_params(
                    format!("Unsupported encoding '{other}' (expected 'utf8' or 'base64')"),
                    None,
                ));
            }
        };

        let creds = self.ctx.current_creds().await;
        let ws = self.ctx.effective_workspace(params.workspace.as_deref());
        let uploaded = self
            .ctx
            .drive_service
            .put_bytes(
                &creds,
                self.ctx.client.as_ref(),
                &params.remote_path,
                &bytes,
                ws,
            )
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "remote_path": uploaded.remote_path,
            "uuid": uploaded.uuid,
            "size": uploaded.size,
            "updated": uploaded.updated,
        }))
    }

    #[tool(description = "Create a remote folder in Internxt Drive (requires --enable-writing)")]
    async fn drive_mkdir(
        &self,
        Parameters(params): Parameters<PathOpParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_write()?;
        let creds = self.ctx.current_creds().await;
        let ws = self.ctx.effective_workspace(params.workspace.as_deref());
        let uuid = self
            .ctx
            .drive_service
            .mkdir(&creds, self.ctx.client.as_ref(), &params.remote_path, ws)
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "remote_path": params.remote_path,
            "uuid": uuid,
        }))
    }

    #[tool(
        description = "Move a remote file or folder to Internxt Trash (requires --enable-writing)"
    )]
    async fn drive_rm(
        &self,
        Parameters(params): Parameters<PathOpParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_write()?;
        let creds = self.ctx.current_creds().await;
        let ws = self.ctx.effective_workspace(params.workspace.as_deref());
        let kind = self
            .ctx
            .drive_service
            .rm(&creds, self.ctx.client.as_ref(), &params.remote_path, ws)
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "remote_path": params.remote_path,
            "trashed": true,
            "kind": format!("{kind:?}"),
        }))
    }

    #[tool(
        description = "Permanently delete a trashed item (requires --enable-writing and --allow-destructive)"
    )]
    async fn drive_trash_delete(
        &self,
        Parameters(params): Parameters<TrashDeleteParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_destructive()?;
        let kind = match params.item_type.to_lowercase().as_str() {
            "file" => TrashedItemKind::File,
            "folder" => TrashedItemKind::Folder,
            other => {
                return Err(McpError::invalid_params(
                    format!("Invalid item_type '{other}' (expected 'file' or 'folder')"),
                    None,
                ));
            }
        };
        self.ctx
            .trash_service
            .delete_from_trash(self.ctx.client.as_ref(), kind, &params.uuid)
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({
            "deleted": true,
            "kind": params.item_type,
            "uuid": params.uuid,
        }))
    }

    #[tool(
        description = "Permanently empty all items in Internxt Trash (requires --enable-writing and --allow-destructive)"
    )]
    async fn drive_trash_empty(
        &self,
        Parameters(params): Parameters<TrashEmptyParams>,
    ) -> Result<CallToolResult, McpError> {
        self.require_destructive()?;
        if !params.confirm {
            return Err(McpError::invalid_params(
                "Set confirm=true to permanently empty Trash",
                None,
            ));
        }
        self.ctx
            .trash_service
            .empty_trash(self.ctx.client.as_ref())
            .await
            .map_err(app_err)?;
        json_ok(&serde_json::json!({ "emptied": true }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DriveMcpServerImpl {
    fn get_info(&self) -> ServerConfig {
        let mode = if !self.ctx.config.enable_writing {
            "read-only"
        } else if self.ctx.config.allow_destructive {
            "read-write-destructive"
        } else {
            "read-write (non-destructive)"
        };
        const SERVER_VERSION: &str = match option_env!("INTERNXT_DRIVE_HEADLESS_VERSION") {
            Some(v) => {
                if v.is_empty() {
                    env!("CARGO_PKG_VERSION")
                } else {
                    v
                }
            }
            None => env!("CARGO_PKG_VERSION"),
        };
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("internxt-drive-headless", SERVER_VERSION))
            .with_instructions(format!(
                "Headless Internxt Drive MCP server running in {mode} mode. Use drive_ls or drive_search to discover files and drive_read_file to inspect contents."
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_server_config::McpServerConfig;
    use async_trait::async_trait;
    use drive_api::api_dto::{DeviceAsFolderDto, GetUserLimitDto, GetUserUsageDto, WorkspaceDto};
    use drive_api::app_config::AppConfig;
    use drive_api::app_error::{AppError, Result};
    use drive_api::domain_model::{
        AccountStatus, BackupSyncSummary, DirListing, DownloadResult, ReadBytesResult,
        RestoreOutcome, SearchResults, SyncStats, SyncSummary, TrashedItems, UploadResult,
    };
    use drive_api::drive_client::DriveClient;
    use drive_api::jwt_token::TokenStatus;
    use drive_api::service::{
        AuthService, BackupService, DriveService, TrashService, WorkspaceService,
    };
    use drive_api::stored_credentials::{LoginCheckResult, StoredCredentials, UserProfile};
    use drive_http_impl::DriveClientImpl;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use tokio::sync::RwLock;

    struct StubAuth;

    #[async_trait]
    impl AuthService for StubAuth {
        async fn check_login_requirements(&self, _: &str) -> Result<LoginCheckResult> {
            unimplemented!()
        }
        async fn login_with_password(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: Option<String>,
        ) -> Result<StoredCredentials> {
            unimplemented!()
        }
        async fn login_with_sso(&self, _: &str) -> Result<StoredCredentials> {
            unimplemented!()
        }
        async fn login_with_credentials_file(
            &self,
            _: &Path,
            _: Option<String>,
        ) -> Result<StoredCredentials> {
            unimplemented!()
        }
        async fn load_authenticated_session(
            &self,
            _: Option<&Path>,
        ) -> Result<(StoredCredentials, Arc<dyn DriveClient>)> {
            unimplemented!()
        }
        async fn refresh_credentials_if_needed(
            &self,
            _: &dyn DriveClient,
            _: &mut StoredCredentials,
            _: bool,
        ) -> Result<bool> {
            Ok(false)
        }
        fn spawn_token_refresh_loop(
            &self,
            _: Arc<dyn DriveClient>,
            _: Arc<RwLock<StoredCredentials>>,
            _: Option<std::path::PathBuf>,
        ) -> tokio::task::JoinHandle<()> {
            tokio::spawn(async {})
        }
        fn make_token_refresher(
            &self,
            _: Arc<dyn DriveClient>,
            _: Arc<RwLock<StoredCredentials>>,
            _: Option<std::path::PathBuf>,
        ) -> Arc<dyn drive_api::drive_client::TokenRefresher> {
            struct NoopRefresher;
            #[async_trait]
            impl drive_api::drive_client::TokenRefresher for NoopRefresher {
                async fn refresh_on_unauthorized(&self, _: Option<&str>) -> Result<()> {
                    Ok(())
                }
            }
            Arc::new(NoopRefresher)
        }
        async fn logout(&self) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct StubDrive {
        written: Mutex<Vec<(String, Vec<u8>)>>,
        read_payload: Mutex<Vec<u8>>,
    }

    #[async_trait]
    impl DriveService for StubDrive {
        async fn move_path(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: bool,
        ) -> Result<()> {
            unreachable!()
        }
        async fn copy_path(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: bool,
        ) -> Result<()> {
            unreachable!()
        }
        async fn status(
            &self,
            creds: &StoredCredentials,
            _: &dyn DriveClient,
        ) -> Result<AccountStatus> {
            Ok(AccountStatus {
                credentials: creds.clone(),
                token_status: TokenStatus::Valid,
                usage: GetUserUsageDto {
                    drive: 123,
                    backup: 0,
                    mail: 0,
                    total: 123,
                },
                limit: GetUserLimitDto {
                    max_space_bytes: 1024,
                },
            })
        }

        async fn sync(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: Option<&str>,
            _: bool,
        ) -> Result<(SyncSummary, Vec<BackupSyncSummary>)> {
            Ok((
                SyncSummary {
                    scope: "personal".into(),
                    stats: SyncStats::default(),
                },
                vec![],
            ))
        }

        async fn ls(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
            _: bool,
        ) -> Result<DirListing> {
            Ok(DirListing {
                folders: vec![],
                files: vec![],
            })
        }

        async fn search(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            query: &str,
            _: Option<&str>,
            _: bool,
            _: usize,
        ) -> Result<SearchResults> {
            Ok(SearchResults {
                folders: vec![],
                files: vec![FileRecord {
                    scope: "personal".into(),
                    uuid: "u-1".into(),
                    file_id: "f-1".into(),
                    folder_uuid: "root".into(),
                    bucket: "b".into(),
                    plain_name: query.into(),
                    ext: "txt".into(),
                    size: 12,
                    status: "EXISTS".into(),
                    modification_time: "2026-01-01T00:00:00Z".into(),
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-01T00:00:00Z".into(),
                }],
            })
        }

        async fn get(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&Path>,
            _: Option<&str>,
            _: bool,
        ) -> Result<DownloadResult> {
            unimplemented!()
        }

        async fn read_bytes(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
            _: bool,
            offset: u64,
            max_bytes: usize,
        ) -> Result<ReadBytesResult> {
            let payload = self.read_payload.lock().unwrap().clone();
            let total_size = payload.len() as u64;
            let start = (offset as usize).min(payload.len());
            let end = (start + max_bytes).min(payload.len());
            let data = payload[start..end].to_vec();
            Ok(ReadBytesResult {
                truncated: end < payload.len(),
                data,
                total_size,
                offset,
            })
        }

        async fn put(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &Path,
            _: &str,
            _: Option<&str>,
        ) -> Result<UploadResult> {
            unimplemented!()
        }

        async fn put_bytes(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            remote_path: &str,
            data: &[u8],
            _: Option<&str>,
        ) -> Result<UploadResult> {
            self.written
                .lock()
                .unwrap()
                .push((remote_path.to_string(), data.to_vec()));
            Ok(UploadResult {
                remote_path: remote_path.to_string(),
                size: data.len() as u64,
                uuid: "new-uuid".into(),
                updated: false,
            })
        }

        async fn mkdir(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
        ) -> Result<String> {
            Ok("dir-uuid".into())
        }

        async fn rm(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
        ) -> Result<TrashedItemKind> {
            Ok(TrashedItemKind::File)
        }
    }

    struct StubWorkspaces;
    #[async_trait]
    impl WorkspaceService for StubWorkspaces {
        async fn list_workspaces(&self, _: &dyn DriveClient) -> Result<Vec<WorkspaceDto>> {
            Ok(vec![])
        }
        async fn sync_workspace(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
        ) -> Result<(WorkspaceDto, SyncStats)> {
            Err(AppError::NotFound("none".into()))
        }
    }

    struct StubBackups;
    #[async_trait]
    impl BackupService for StubBackups {
        async fn list_backups(&self, _: &dyn DriveClient) -> Result<Vec<DeviceAsFolderDto>> {
            Ok(vec![])
        }
        async fn ls_backup(
            &self,
            _: &dyn DriveClient,
            _: &str,
            _: &str,
            _: bool,
        ) -> Result<DirListing> {
            Ok(DirListing {
                folders: vec![],
                files: vec![],
            })
        }
        async fn restore_backup(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: &str,
            _: &Path,
            _: bool,
        ) -> Result<RestoreOutcome> {
            unimplemented!()
        }
    }

    struct StubTrash;
    #[async_trait]
    impl TrashService for StubTrash {
        async fn list_trash(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: bool,
        ) -> Result<TrashedItems> {
            Ok(TrashedItems {
                folders: vec![],
                files: vec![],
            })
        }
        async fn delete_from_trash(
            &self,
            _: &dyn DriveClient,
            _: TrashedItemKind,
            _: &str,
        ) -> Result<()> {
            Ok(())
        }
        async fn empty_trash(&self, _: &dyn DriveClient) -> Result<()> {
            Ok(())
        }
    }

    fn make_server(
        enable_writing: bool,
        allow_destructive: bool,
        payload: Vec<u8>,
    ) -> (DriveMcpServerImpl, Arc<StubDrive>) {
        let drive = Arc::new(StubDrive {
            written: Mutex::new(Vec::new()),
            read_payload: Mutex::new(payload),
        });
        let client = Arc::new(DriveClientImpl::new(&AppConfig::default(), None).unwrap());
        let creds = StoredCredentials {
            new_token: "tok".into(),
            mnemonic: "word".repeat(12),
            private_key: None,
            user: UserProfile {
                uuid: "user-uuid-1".into(),
                email: "ai@example.com".into(),
                user_id: "u1".into(),
                root_folder_id: "root-1".into(),
                bucket: "b1".into(),
                backups_bucket: None,
                bridge_user: "bu".into(),
            },
        };
        let ctx = McpSessionContext {
            auth_service: Arc::new(StubAuth),
            drive_service: drive.clone(),
            workspace_service: Arc::new(StubWorkspaces),
            backup_service: Arc::new(StubBackups),
            trash_service: Arc::new(StubTrash),
            client,
            creds: Arc::new(RwLock::new(creds)),
            credentials_file: None,
            config: McpServerConfig {
                enable_writing,
                allow_destructive,
                ..McpServerConfig::default()
            },
        };
        (DriveMcpServerImpl::new(ctx), drive)
    }

    #[test]
    fn route_visibility_respects_read_only_and_destructive_flags() {
        let (ro, _) = make_server(false, false, vec![]);
        let ro_names: Vec<String> = ro
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        assert!(ro_names.contains(&"drive_ls".to_string()));
        assert!(ro_names.contains(&"drive_search".to_string()));
        assert!(ro_names.contains(&"drive_read_file".to_string()));
        assert!(!ro_names.contains(&"drive_write_file".to_string()));
        assert!(!ro_names.contains(&"drive_mkdir".to_string()));
        assert!(!ro_names.contains(&"drive_rm".to_string()));
        assert!(!ro_names.contains(&"drive_trash_empty".to_string()));

        let (rw, _) = make_server(true, false, vec![]);
        let rw_names: Vec<String> = rw
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        assert!(rw_names.contains(&"drive_write_file".to_string()));
        assert!(rw_names.contains(&"drive_mkdir".to_string()));
        assert!(rw_names.contains(&"drive_rm".to_string()));
        assert!(!rw_names.contains(&"drive_trash_empty".to_string()));

        let (full, _) = make_server(true, true, vec![]);
        let full_names: Vec<String> = full
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        assert!(full_names.contains(&"drive_trash_delete".to_string()));
        assert!(full_names.contains(&"drive_trash_empty".to_string()));
    }

    #[tokio::test]
    async fn read_only_blocks_writes_and_enable_writing_allows_them() {
        let (ro, _) = make_server(false, false, b"hello mcp".to_vec());
        let err = ro
            .drive_write_file(Parameters(WriteFileParams {
                remote_path: "/test.txt".into(),
                content: "hi".into(),
                encoding: None,
                workspace: None,
            }))
            .await
            .unwrap_err();
        assert!(err.message.contains("read-only"));

        let read_res = ro
            .drive_read_file(Parameters(ReadFileParams {
                remote_path: "/hello.txt".into(),
                workspace: None,
                no_sync: None,
                offset: None,
                max_bytes: None,
                encoding: None,
            }))
            .await
            .unwrap();
        let text = read_res.content[0].as_text().unwrap().text.clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["content"], "hello mcp");
        assert_eq!(parsed["encoding"], "utf8");

        let (rw, stub) = make_server(true, false, vec![]);
        rw.drive_write_file(Parameters(WriteFileParams {
            remote_path: "/out.txt".into(),
            content: "written-by-ai".into(),
            encoding: None,
            workspace: None,
        }))
        .await
        .unwrap();
        let recorded = stub.written.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "/out.txt");
        assert_eq!(recorded[0].1, b"written-by-ai");
    }

    #[tokio::test]
    async fn exercises_all_mcp_tools_encodings_errors_and_server_info() {
        assert!(
            app_err(AppError::NotFound("x".into()))
                .message
                .contains("x")
        );
        assert!(
            app_err(AppError::InvalidPath("p".into()))
                .message
                .contains("p")
        );
        assert!(
            app_err(AppError::AlreadyExists("e".into()))
                .message
                .contains("e")
        );
        assert!(app_err(AppError::Auth("a".into())).message.contains("a"));

        // Invalid UTF-8 payload triggers base64 fallback in utf8 mode
        let (ro, _) = make_server(false, false, vec![0xff, 0xfe, 0x00]);
        assert!(
            ro.get_info()
                .instructions
                .as_deref()
                .unwrap()
                .contains("read-only")
        );

        let status = ro.drive_status().await.unwrap();
        assert!(
            status.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("ai@example.com")
        );

        let sync_res = ro
            .drive_sync(Parameters(SyncParams {
                workspace: None,
                backups: Some(true),
            }))
            .await
            .unwrap();
        assert!(
            sync_res.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("personal")
        );

        let ls_res = ro
            .drive_ls(Parameters(LsParams {
                path: Some("/".into()),
                workspace: None,
                no_sync: Some(true),
            }))
            .await
            .unwrap();
        assert!(
            ls_res.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("folders")
        );

        let search_res = ro
            .drive_search(Parameters(SearchParams {
                query: "report".into(),
                workspace: None,
                no_sync: Some(true),
                limit: Some(10),
            }))
            .await
            .unwrap();
        assert!(
            search_res.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("report.txt")
        );

        let b64_fallback = ro
            .drive_read_file(Parameters(ReadFileParams {
                remote_path: "/bin".into(),
                workspace: None,
                no_sync: Some(true),
                offset: Some(0),
                max_bytes: Some(10),
                encoding: Some("utf8".into()),
            }))
            .await
            .unwrap();
        let p: serde_json::Value =
            serde_json::from_str(&b64_fallback.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(p["encoding"], "base64");

        let explicit_b64 = ro
            .drive_read_file(Parameters(ReadFileParams {
                remote_path: "/bin".into(),
                workspace: None,
                no_sync: Some(true),
                offset: Some(0),
                max_bytes: Some(10),
                encoding: Some("base64".into()),
            }))
            .await
            .unwrap();
        assert!(
            explicit_b64.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("//4A")
        );

        assert!(
            ro.drive_read_file(Parameters(ReadFileParams {
                remote_path: "/bin".into(),
                workspace: None,
                no_sync: None,
                offset: None,
                max_bytes: None,
                encoding: Some("hex".into()),
            }))
            .await
            .is_err()
        );

        assert!(ro.drive_workspaces_list().await.is_ok());
        assert!(ro.drive_backups_list().await.is_ok());
        assert!(
            ro.drive_backups_ls(Parameters(BackupLsParams {
                device: "dev".into(),
                path: None,
                no_sync: Some(true),
            }))
            .await
            .is_ok()
        );
        assert!(
            ro.drive_trash_list(Parameters(TrashListParams {
                no_sync: Some(true)
            }))
            .await
            .is_ok()
        );

        // Write & non-destructive mode
        let (rw, stub) = make_server(true, false, vec![]);
        assert!(
            rw.get_info()
                .instructions
                .as_deref()
                .unwrap()
                .contains("non-destructive")
        );
        rw.drive_write_file(Parameters(WriteFileParams {
            remote_path: "/b64.bin".into(),
            content: BASE64.encode(b"abc"),
            encoding: Some("base64".into()),
            workspace: None,
        }))
        .await
        .unwrap();
        assert_eq!(stub.written.lock().unwrap()[0].1, b"abc");
        assert!(
            rw.drive_write_file(Parameters(WriteFileParams {
                remote_path: "/bad".into(),
                content: "!!!".into(),
                encoding: Some("base64".into()),
                workspace: None,
            }))
            .await
            .is_err()
        );
        assert!(
            rw.drive_write_file(Parameters(WriteFileParams {
                remote_path: "/bad".into(),
                content: "x".into(),
                encoding: Some("hex".into()),
                workspace: None,
            }))
            .await
            .is_err()
        );

        assert!(
            rw.drive_mkdir(Parameters(PathOpParams {
                remote_path: "/newdir".into(),
                workspace: None,
            }))
            .await
            .is_ok()
        );
        assert!(
            rw.drive_rm(Parameters(PathOpParams {
                remote_path: "/oldfile".into(),
                workspace: None,
            }))
            .await
            .is_ok()
        );
        assert!(
            rw.drive_trash_empty(Parameters(TrashEmptyParams { confirm: true }))
                .await
                .is_err()
        );

        // Full destructive mode
        let (full, _) = make_server(true, true, vec![]);
        assert!(
            full.get_info()
                .instructions
                .as_deref()
                .unwrap()
                .contains("destructive")
        );
        assert!(
            full.drive_trash_delete(Parameters(TrashDeleteParams {
                item_type: "file".into(),
                uuid: "u1".into(),
            }))
            .await
            .is_ok()
        );
        assert!(
            full.drive_trash_delete(Parameters(TrashDeleteParams {
                item_type: "folder".into(),
                uuid: "d1".into(),
            }))
            .await
            .is_ok()
        );
        assert!(
            full.drive_trash_delete(Parameters(TrashDeleteParams {
                item_type: "symlink".into(),
                uuid: "s1".into(),
            }))
            .await
            .is_err()
        );
        assert!(
            full.drive_trash_empty(Parameters(TrashEmptyParams { confirm: false }))
                .await
                .is_err()
        );
        assert!(
            full.drive_trash_empty(Parameters(TrashEmptyParams { confirm: true }))
                .await
                .is_ok()
        );
    }
}
