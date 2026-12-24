use crate::adapter_session::AdapterSession;
use crate::app_wiring::AppWiring;
use crate::daemon_process::write_ready_signal;
use drive_api::app_config::AppConfig;
use drive_api::app_error::{AppError, Result};
use drive_fuse_impl::{FuseMountOptions, InternxtFsImpl};
use fuser::{Config as FuseConfig, MountOption, SessionACL};
use std::path::PathBuf;
use std::time::Duration;
use tracing::{error, info};

#[derive(Debug, Clone)]
pub struct MountOptions {
    pub mountpoint: PathBuf,
    pub workspace: Option<String>,
    pub allow_other: bool,
    pub auto_unmount: bool,
    pub no_backups: bool,
    pub log_file: Option<PathBuf>,
    pub pid_file: Option<PathBuf>,
    pub credentials_file: Option<PathBuf>,
    pub credentials_secret_file: Option<PathBuf>,
    pub totp_secret_file: Option<PathBuf>,
    pub profile: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub staging_dir: Option<PathBuf>,
    pub staging_max_bytes: Option<u64>,
    pub upload_concurrency: Option<usize>,
    pub upload_max_retries: Option<u32>,
    pub upload_retry_backoff_ms: Option<u64>,
    pub upload_timeout_secs: Option<u64>,
    pub sync_on_close: Option<bool>,
    pub ignore_metadata_errors: bool,
    pub fuse_debug_io: bool,
}

impl MountOptions {
    pub fn apply_to_config(&self, base: &AppConfig) -> AppConfig {
        let mut cfg = base.clone();
        if let Some(ref dir) = self.staging_dir {
            cfg.upload_staging_dir = Some(dir.clone());
        }
        if let Some(max_bytes) = self.staging_max_bytes {
            cfg.upload_staging_max_bytes = max_bytes;
        }
        if let Some(concurrency) = self.upload_concurrency {
            cfg.upload_concurrency = concurrency.max(1);
        }
        if let Some(retries) = self.upload_max_retries {
            cfg.upload_max_retries = retries;
        }
        if let Some(backoff_ms) = self.upload_retry_backoff_ms {
            cfg.upload_retry_backoff_ms = backoff_ms;
        }
        if let Some(timeout_secs) = self.upload_timeout_secs {
            cfg.upload_timeout_secs = timeout_secs.max(1);
        }
        if let Some(sync_on_close) = self.sync_on_close {
            cfg.sync_on_close = sync_on_close;
        }
        if self.ignore_metadata_errors {
            cfg.ignore_metadata_errors = true;
        }
        if self.fuse_debug_io {
            cfg.fuse_debug_io = true;
        }
        cfg
    }
}

pub async fn cmd_mount_with_readiness(wiring: &AppWiring, opts: &MountOptions) -> Result<()> {
    match cmd_mount(wiring, opts).await {
        Ok(()) => Ok(()),
        Err(e) => {
            write_ready_signal(&format!("ERR:{e}"));
            Err(e)
        }
    }
}

async fn cmd_mount(wiring: &AppWiring, opts: &MountOptions) -> Result<()> {
    let mountpoint = opts.mountpoint.as_path();
    if !mountpoint.exists() {
        std::fs::create_dir_all(mountpoint)?;
    }

    let effective_config = opts.apply_to_config(&wiring.config);
    let effective_wiring = wiring.with_config(effective_config)?;

    let session = AdapterSession::start(
        &effective_wiring,
        opts.credentials_file.as_deref(),
        opts.workspace.as_deref(),
        opts.no_backups,
    )
    .await?;
    let services = &session.services;
    let (read_cache, temp_write) = effective_wiring.open_mount_storage()?;
    let ctx = session.context.clone();

    let fuse_options = FuseMountOptions {
        sync_on_close: effective_wiring.config.sync_on_close,
        ignore_metadata_errors: effective_wiring.config.ignore_metadata_errors,
        fuse_debug_io: effective_wiring.config.fuse_debug_io,
    };

    info!(
        staging_dir = %effective_wiring.config.effective_staging_dir(&effective_wiring.paths).display(),
        staging_max_bytes = effective_wiring.config.upload_staging_max_bytes,
        upload_concurrency = effective_wiring.config.upload_concurrency,
        upload_max_retries = effective_wiring.config.upload_max_retries,
        upload_retry_backoff_ms = effective_wiring.config.upload_retry_backoff_ms,
        upload_timeout_secs = effective_wiring.config.upload_timeout_secs,
        sync_on_close = fuse_options.sync_on_close,
        ignore_metadata_errors = fuse_options.ignore_metadata_errors,
        fuse_debug_io = fuse_options.fuse_debug_io,
        "Starting FUSE mount"
    );

    let rt = tokio::runtime::Handle::current();
    let fs = InternxtFsImpl::new_with_options_and_process_locks(
        rt,
        services.repo.clone(),
        read_cache,
        temp_write,
        ctx,
        fuse_options,
        effective_wiring.process_locks.clone(),
    );

    let mut fuse_config = FuseConfig::default();
    fuse_config.mount_options = vec![
        MountOption::FSName("internxt".to_string()),
        MountOption::DefaultPermissions,
        MountOption::RW,
    ];
    if opts.allow_other {
        fuse_config.acl = SessionACL::All;
    }
    if opts.auto_unmount {
        fuse_config.mount_options.push(MountOption::AutoUnmount);
    }

    let bg_session = fuser::spawn_mount2(fs, mountpoint, &fuse_config).map_err(AppError::Io)?;

    if let Some(pid_path) = opts.pid_file.as_deref() {
        if let Some(parent) = pid_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(pid_path, format!("{}\n", std::process::id()))?;
    }
    write_ready_signal("OK");

    if std::env::var_os("_INTERNXT_DRIVE_HEADLESS_DAEMON_CHILD").is_none() {
        println!("Mounted Internxt Drive at {}", mountpoint.display());
        println!("Press Ctrl+C to unmount and exit.");
    } else {
        info!(mountpoint = %mountpoint.display(), pid = std::process::id(), "Daemon FUSE mount active");
    }

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut poll_interval = tokio::time::interval(Duration::from_millis(200));

    let should_unmount = loop {
        tokio::select! {
            _ = poll_interval.tick() => {
                if bg_session.guard.is_finished() {
                    break false;
                }
            }
            _ = tokio::signal::ctrl_c() => {
                info!("Received SIGINT, unmounting {}", mountpoint.display());
                break true;
            }
            _ = sigterm.recv() => {
                info!("Received SIGTERM, unmounting {}", mountpoint.display());
                break true;
            }
        }
    };

    let join_res = tokio::task::spawn_blocking(move || {
        if should_unmount {
            bg_session.umount_and_join()
        } else {
            bg_session.join()
        }
    })
    .await;

    match join_res {
        Ok(Ok(())) => info!("FUSE session ended cleanly"),
        Ok(Err(e)) => error!(error = %e, "FUSE session error"),
        Err(e) => error!(error = %e, "FUSE task panicked"),
    }

    if let Some(pid_path) = opts.pid_file.as_deref() {
        let _ = std::fs::remove_file(pid_path);
    }
    println!("Unmounted {}", mountpoint.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_options_apply_overrides_to_app_config() {
        let base = AppConfig::default();
        let opts = MountOptions {
            mountpoint: PathBuf::from("/mnt/drive"),
            workspace: None,
            allow_other: false,
            auto_unmount: false,
            no_backups: false,
            log_file: None,
            pid_file: None,
            credentials_file: None,
            credentials_secret_file: None,
            totp_secret_file: None,
            profile: None,
            data_dir: None,
            staging_dir: Some(PathBuf::from("/var/tmp/stage")),
            staging_max_bytes: Some(2 * 1024 * 1024 * 1024),
            upload_concurrency: Some(1),
            upload_max_retries: Some(8),
            upload_retry_backoff_ms: Some(1500),
            upload_timeout_secs: Some(900),
            sync_on_close: Some(false),
            ignore_metadata_errors: true,
            fuse_debug_io: true,
        };
        let eff = opts.apply_to_config(&base);
        assert_eq!(
            eff.upload_staging_dir,
            Some(PathBuf::from("/var/tmp/stage"))
        );
        assert_eq!(eff.upload_staging_max_bytes, 2 * 1024 * 1024 * 1024);
        assert_eq!(eff.upload_concurrency, 1);
        assert_eq!(eff.upload_max_retries, 8);
        assert_eq!(eff.upload_retry_backoff_ms, 1500);
        assert_eq!(eff.upload_timeout_secs, 900);
        assert!(!eff.sync_on_close);
        assert!(eff.ignore_metadata_errors);
        assert!(eff.fuse_debug_io);
    }
}
