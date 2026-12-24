use crate::mcp_server_config::McpTransportMode;
use crate::mcp_session_context::McpSessionContext;
use crate::mcp_tool_handlers::DriveMcpServerImpl;
use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use drive_api::app_error::{AppError, Result};
use rmcp::{
    ServiceExt,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use std::sync::Arc;
use tracing::info;

#[derive(Clone)]
struct HttpAuthState {
    expected_token: Option<String>,
}

async fn bearer_auth_middleware(
    State(state): State<Arc<HttpAuthState>>,
    req: Request,
    next: Next,
) -> std::result::Result<Response, StatusCode> {
    if let Some(expected) = &state.expected_token {
        let provided = req
            .headers()
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "));
        match provided {
            Some(tok) if constant_time_eq(tok.as_bytes(), expected.as_bytes()) => {}
            _ => return Err(StatusCode::UNAUTHORIZED),
        }
    }
    Ok(next.run(req).await)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub async fn run_mcp_server(ctx: McpSessionContext) -> Result<()> {
    let refresher = ctx.auth_service.make_token_refresher(
        ctx.client.clone(),
        ctx.creds.clone(),
        ctx.credentials_file.clone(),
    );
    ctx.client.set_token_refresher(refresher).await;

    let refresh_handle = ctx.auth_service.spawn_token_refresh_loop(
        ctx.client.clone(),
        ctx.creds.clone(),
        ctx.credentials_file.clone(),
    );

    let res = match ctx.config.transport {
        McpTransportMode::Stdio => run_stdio(ctx).await,
        McpTransportMode::Http => run_http(ctx).await,
    };

    refresh_handle.abort();
    res
}

async fn run_stdio(ctx: McpSessionContext) -> Result<()> {
    info!(
        enable_writing = ctx.config.enable_writing,
        allow_destructive = ctx.config.allow_destructive,
        "Starting internxt-drive-headless MCP server on stdio"
    );
    let server = DriveMcpServerImpl::new(ctx);
    let running = server
        .serve(rmcp::transport::io::stdio())
        .await
        .map_err(|e| AppError::Config(format!("MCP stdio init failed: {e}")))?;

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        res = running.waiting() => {
            res.map_err(|e| AppError::Config(format!("MCP stdio task failed: {e}")))?;
        }
        _ = tokio::signal::ctrl_c() => {
            info!("MCP stdio received SIGINT");
        }
        _ = sigterm.recv() => {
            info!("MCP stdio received SIGTERM");
        }
    }
    Ok(())
}

pub(crate) fn build_http_router(ctx: McpSessionContext) -> Result<Router> {
    let expected_token = if ctx.config.no_auth {
        None
    } else {
        let tok = ctx
            .config
            .auth_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::Config(
                    "MCP HTTP transport requires --auth-token / MCP_AUTH_TOKEN (or explicit --no-auth)"
                        .into(),
                )
            })?
            .to_string();
        Some(tok)
    };

    let mut http_cfg = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true);

    let allowed_hosts: Vec<String> = ctx
        .config
        .allowed_hosts
        .iter()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .collect();

    if allowed_hosts.iter().any(|h| h == "*") {
        http_cfg = http_cfg.disable_allowed_hosts();
    } else if !allowed_hosts.is_empty() {
        http_cfg = http_cfg.with_allowed_hosts(allowed_hosts);
    }

    let mcp_service = StreamableHttpService::new(
        move || Ok(DriveMcpServerImpl::new(ctx.clone())),
        LocalSessionManager::default().into(),
        http_cfg,
    );

    let auth_state = Arc::new(HttpAuthState { expected_token });
    let mcp_router =
        Router::new()
            .nest_service("/mcp", mcp_service)
            .layer(middleware::from_fn_with_state(
                auth_state,
                bearer_auth_middleware,
            ));

    Ok(Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(mcp_router))
}

async fn run_http(ctx: McpSessionContext) -> Result<()> {
    let bind_addr = ctx.config.bind_addr.clone();
    let enable_writing = ctx.config.enable_writing;
    let allow_destructive = ctx.config.allow_destructive;
    let app = build_http_router(ctx)?;

    let listener = tokio::net::TcpListener::bind(&bind_addr)
        .await
        .map_err(AppError::Io)?;

    info!(
        bind = %bind_addr,
        enable_writing,
        allow_destructive,
        "Starting internxt-drive-headless MCP Streamable HTTP server at /mcp"
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = sigterm.recv() => {}
            }
        })
        .await
        .map_err(AppError::Io)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_server_config::McpServerConfig;
    use async_trait::async_trait;
    use drive_api::api_dto::{DeviceAsFolderDto, GetUserLimitDto, GetUserUsageDto, WorkspaceDto};
    use drive_api::app_config::AppConfig;
    use drive_api::domain_model::{
        AccountStatus, BackupSyncSummary, DirListing, DownloadResult, ReadBytesResult,
        RestoreOutcome, SearchResults, SyncStats, SyncSummary, TrashedItemKind, TrashedItems,
        UploadResult,
    };
    use drive_api::drive_client::DriveClient;
    use drive_api::jwt_token::TokenStatus;
    use drive_api::service::{
        AuthService, BackupService, DriveService, TrashService, WorkspaceService,
    };
    use drive_api::stored_credentials::{LoginCheckResult, StoredCredentials, UserProfile};
    use drive_http_impl::DriveClientImpl;
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::RwLock;

    struct DummyAuth;
    #[async_trait]
    impl AuthService for DummyAuth {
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
    struct DummyDrive;
    #[async_trait]
    impl DriveService for DummyDrive {
        async fn move_path(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: bool,
        ) -> drive_api::app_error::Result<()> {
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
        ) -> drive_api::app_error::Result<()> {
            unreachable!()
        }
        async fn status(
            &self,
            c: &StoredCredentials,
            _: &dyn DriveClient,
        ) -> Result<AccountStatus> {
            Ok(AccountStatus {
                credentials: c.clone(),
                token_status: TokenStatus::Valid,
                usage: GetUserUsageDto {
                    drive: 0,
                    backup: 0,
                    mail: 0,
                    total: 0,
                },
                limit: GetUserLimitDto { max_space_bytes: 1 },
            })
        }
        async fn sync(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: Option<&str>,
            _: bool,
        ) -> Result<(SyncSummary, Vec<BackupSyncSummary>)> {
            unimplemented!()
        }
        async fn ls(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
            _: bool,
        ) -> Result<DirListing> {
            unimplemented!()
        }
        async fn search(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
            _: bool,
            _: usize,
        ) -> Result<SearchResults> {
            unimplemented!()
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
            _: u64,
            _: usize,
        ) -> Result<ReadBytesResult> {
            unimplemented!()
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
            _: &str,
            _: &[u8],
            _: Option<&str>,
        ) -> Result<UploadResult> {
            unimplemented!()
        }
        async fn mkdir(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
        ) -> Result<String> {
            unimplemented!()
        }
        async fn rm(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
            _: Option<&str>,
        ) -> Result<TrashedItemKind> {
            unimplemented!()
        }
    }
    struct DummyWorkspaces;
    #[async_trait]
    impl WorkspaceService for DummyWorkspaces {
        async fn list_workspaces(&self, _: &dyn DriveClient) -> Result<Vec<WorkspaceDto>> {
            Ok(vec![])
        }
        async fn sync_workspace(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: &str,
        ) -> Result<(WorkspaceDto, SyncStats)> {
            unimplemented!()
        }
    }
    struct DummyBackups;
    #[async_trait]
    impl BackupService for DummyBackups {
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
            unimplemented!()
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
    struct DummyTrash;
    #[async_trait]
    impl TrashService for DummyTrash {
        async fn list_trash(
            &self,
            _: &StoredCredentials,
            _: &dyn DriveClient,
            _: bool,
        ) -> Result<TrashedItems> {
            unimplemented!()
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

    fn dummy_ctx(config: McpServerConfig) -> McpSessionContext {
        let client = Arc::new(DriveClientImpl::new(&AppConfig::default(), None).unwrap());
        let creds = StoredCredentials {
            new_token: "t".into(),
            mnemonic: "m".into(),
            private_key: None,
            user: UserProfile {
                email: "a@b".into(),
                user_id: "1".into(),
                uuid: "u".into(),
                bridge_user: "bu".into(),
                bucket: "bk".into(),
                backups_bucket: None,
                root_folder_id: "rf".into(),
            },
        };
        McpSessionContext {
            auth_service: Arc::new(DummyAuth),
            drive_service: Arc::new(DummyDrive),
            workspace_service: Arc::new(DummyWorkspaces),
            backup_service: Arc::new(DummyBackups),
            trash_service: Arc::new(DummyTrash),
            client,
            creds: Arc::new(RwLock::new(creds)),
            credentials_file: None,
            config,
        }
    }

    async fn raw_http(addr: std::net::SocketAddr, req: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.unwrap();
        String::from_utf8_lossy(&resp).into_owned()
    }

    #[test]
    fn constant_time_eq_compares_bytes() {
        assert!(constant_time_eq(b"secret-123", b"secret-123"));
        assert!(!constant_time_eq(b"secret-123", b"secret-124"));
        assert!(!constant_time_eq(b"short", b"longer"));
    }

    #[tokio::test]
    async fn http_router_enforces_bearer_auth_and_serves_healthz() {
        let missing_auth = dummy_ctx(McpServerConfig {
            no_auth: false,
            auth_token: None,
            ..Default::default()
        });
        assert!(build_http_router(missing_auth).is_err());

        let router = build_http_router(dummy_ctx(McpServerConfig {
            no_auth: false,
            auth_token: Some("tok-secret".into()),
            allowed_hosts: vec!["*".into()],
            ..Default::default()
        }))
        .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let health = raw_http(
            addr,
            &format!("GET /healthz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(health.starts_with("HTTP/1.1 200 OK"));
        assert!(health.ends_with("ok"));

        let unauth = raw_http(addr, &format!("POST /mcp HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{{}}")).await;
        assert!(unauth.starts_with("HTTP/1.1 401 Unauthorized"));

        let authed = raw_http(
            addr,
            &format!(
                "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer tok-secret\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{{}}"
            ),
        )
        .await;
        assert!(!authed.starts_with("HTTP/1.1 401"));

        srv.abort();
    }
}
