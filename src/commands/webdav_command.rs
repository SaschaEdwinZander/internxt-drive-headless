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
    #[arg(long, env = "WEBDAV_USERNAME")]
    username: Option<String>,
    #[arg(long, env = "WEBDAV_PASSWORD_FILE")]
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

async fn resolve_password(
    password_file: Option<PathBuf>,
    env_password: Option<std::ffi::OsString>,
) -> Result<Option<String>> {
    match password_file.filter(|p| !p.as_os_str().is_empty()) {
        Some(path) => Ok(Some(
            tokio::fs::read_to_string(path)
                .await?
                .trim_end_matches(['\r', '\n'])
                .to_owned(),
        )),
        None => env_password
            .map(|s| {
                s.into_string()
                    .map_err(|_| AppError::Auth("Invalid WebDAV password encoding".into()))
            })
            .transpose()
            .map(|opt| opt.filter(|s| !s.is_empty())),
    }
}

fn credentials(
    addr: SocketAddr,
    user: Option<String>,
    password: Option<String>,
    no_auth: bool,
) -> Result<Option<(String, String)>> {
    let user = user.filter(|u| !u.is_empty());
    let password = password.filter(|p| !p.is_empty());
    if no_auth {
        if user.is_some() || password.is_some() {
            return Err(AppError::Auth(
                "Cannot combine --no-auth with WebDAV credentials".into(),
            ));
        }
        return Ok(None);
    }
    match (user, password) {
        (Some(u), Some(p)) if !u.contains(':') => Ok(Some((u, p))),
        (None, None) if addr.ip().is_loopback() => Ok(None),
        _ => Err(AppError::Auth(
            "WebDAV requires a username and password outside loopback; use --no-auth only behind a trusted proxy".into(),
        )),
    }
}

pub async fn run(wiring: &AppWiring, args: WebdavArgs, file: Option<&Path>) -> Result<()> {
    let username = args.username.filter(|u| !u.is_empty());
    let password =
        resolve_password(args.password_file, std::env::var_os("WEBDAV_PASSWORD")).await?;
    let auth = credentials(args.bind, username, password, args.no_auth)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn protects_public_bind() {
        let public: SocketAddr = "0.0.0.0:3005".parse().unwrap();
        let loopback: SocketAddr = "127.0.0.1:3005".parse().unwrap();

        assert!(credentials(public, None, None, false).is_err());
        assert!(credentials(public, None, None, true).is_ok());
        assert!(credentials(public, Some(String::new()), Some(String::new()), true).is_ok());
        assert!(credentials(public, Some("u".into()), None, true).is_err());
        assert!(credentials(public, None, Some("p".into()), true).is_err());

        assert!(credentials(loopback, None, None, false).is_ok());
        assert!(credentials(loopback, Some(String::new()), Some(String::new()), false).is_ok());

        assert_eq!(
            credentials(public, Some("user".into()), Some("pass".into()), false).unwrap(),
            Some(("user".into(), "pass".into()))
        );
        assert!(credentials(public, Some("u:1".into()), Some("pass".into()), false).is_err());
        assert!(credentials(public, Some("u".into()), Some(String::new()), false).is_err());
    }

    #[tokio::test]
    async fn resolve_password_normalizes_empty_and_trims_file_newline() {
        assert_eq!(
            resolve_password(Some(PathBuf::new()), Some(OsString::new()))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            resolve_password(Some(PathBuf::new()), Some(OsString::from("secret")))
                .await
                .unwrap(),
            Some("secret".into())
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pw.txt");
        tokio::fs::write(&file, "my-secret\r\n").await.unwrap();
        assert_eq!(
            resolve_password(Some(file), Some(OsString::from("ignored")))
                .await
                .unwrap(),
            Some("my-secret".into())
        );
    }
}
