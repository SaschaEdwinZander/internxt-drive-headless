use crate::{adapter_session::AdapterSession, app_wiring::AppWiring};
use drive_api::app_error::{AppError, Result};
use drive_webdav_impl::DriveFs;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub struct WebdavArgs {
    #[arg(long, env = "WEBDAV_BIND", default_value = "127.0.0.1:3005")]
    bind: SocketAddr,
    #[arg(long, env = "WEBDAV_USERNAME", conflicts_with = "no_auth")]
    username: Option<String>,
    #[arg(long, env = "WEBDAV_PASSWORD_FILE", conflicts_with = "no_auth")]
    password_file: Option<PathBuf>,
    /// Only behind a trusted authenticating proxy
    #[arg(long, env = "WEBDAV_NO_AUTH")]
    no_auth: bool,
    /// Allow uploads and changes, including moving items to trash
    #[arg(long, env = "WEBDAV_ENABLE_WRITING")]
    enable_writing: bool,
    #[arg(long)]
    workspace: Option<String>,
}

fn credentials(
    addr: SocketAddr,
    user: Option<String>,
    password: Option<String>,
    no_auth: bool,
) -> Result<Option<(String, String)>> {
    match (user,password) {
        (Some(u),Some(p)) if !no_auth && !u.is_empty() && !u.contains(':') && !p.is_empty()=>Ok(Some((u,p))),
        (None,None) if addr.ip().is_loopback() || no_auth=>Ok(None),
        _=>Err(AppError::Auth("WebDAV requires a username and password outside loopback; use --no-auth only behind a trusted proxy".into()))
    }
}

pub async fn run(wiring: &AppWiring, args: WebdavArgs, file: Option<&Path>) -> Result<()> {
    let password = match args.password_file {
        Some(path) => Some(
            tokio::fs::read_to_string(path)
                .await?
                .trim_end_matches(['\r', '\n'])
                .to_owned(),
        ),
        None => std::env::var_os("WEBDAV_PASSWORD")
            .map(|s| {
                s.into_string()
                    .map_err(|_| AppError::Auth("Invalid WebDAV password encoding".into()))
            })
            .transpose()?,
    };
    let auth = credentials(args.bind, args.username, password, args.no_auth)?;
    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    let session = AdapterSession::start(wiring, file, args.workspace.as_deref(), true).await?;
    let target = session
        .context
        .targets
        .iter()
        .find(|t| t.scope == session.context.primary_scope)
        .cloned()
        .ok_or_else(|| AppError::NotFound("Missing primary scope".into()))?;
    let (cache, staging) = wiring.open_adapter_storage("webdav")?;
    let writes = args.enable_writing.then(|| {
        std::sync::Arc::new(drive_webdav_impl::WriteContext {
            service: session.services.drive_service.clone(),
            credentials: session.credentials.clone(),
            client: session.client.clone(),
            staging,
            locks: wiring.process_locks.clone(),
        })
    });
    let fs = DriveFs {
        writes,
        overwrite: true,
        target,
        cache,
        repo: session.services.repo.clone(),
    };
    tracing::info!(address=%listener.local_addr()?,"Serving WebDAV");
    drive_webdav_impl::serve(listener, fs, auth).await?;
    Ok(())
}

#[test]
fn protects_public_bind() {
    let addr = "0.0.0.0:3005".parse().unwrap();
    assert!(credentials(addr, None, None, false).is_err());
    assert!(credentials(addr, None, None, true).is_ok());
    assert!(credentials(addr, Some("u".into()), Some(String::new()), false).is_err());
}
