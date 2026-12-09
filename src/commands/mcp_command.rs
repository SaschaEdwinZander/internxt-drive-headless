use crate::app_wiring::AppWiring;
use crate::cli_args::McpTransportArg;
use drive_api::app_error::Result;
use drive_mcp_impl::{McpServerConfig, McpSessionContext, McpTransportMode, run_mcp_server};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

#[allow(clippy::too_many_arguments)]
pub async fn cmd_mcp(
    wiring: &AppWiring,
    transport: McpTransportArg,
    bind: String,
    auth_token: Option<String>,
    no_auth: bool,
    allowed_hosts: Vec<String>,
    enable_writing: bool,
    allow_destructive: bool,
    max_read_bytes: usize,
    workspace: Option<String>,
    no_sync: bool,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;

    let mode = match transport {
        McpTransportArg::Stdio => McpTransportMode::Stdio,
        McpTransportArg::Http => McpTransportMode::Http,
    };

    let ctx = McpSessionContext {
        auth_service: wiring.auth_service.clone(),
        drive_service: services.drive_service,
        workspace_service: services.workspace_service,
        backup_service: services.backup_service,
        trash_service: services.trash_service,
        client,
        creds: Arc::new(RwLock::new(creds)),
        credentials_file: credentials_file.map(Path::to_path_buf),
        config: McpServerConfig {
            transport: mode,
            bind_addr: bind,
            auth_token,
            no_auth,
            allowed_hosts,
            enable_writing,
            allow_destructive,
            max_read_bytes,
            default_workspace: workspace,
            no_sync,
        },
    };

    run_mcp_server(ctx).await
}
