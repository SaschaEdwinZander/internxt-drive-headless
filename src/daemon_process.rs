use crate::commands::mount_command::MountOptions;
use drive_api::app_config::AppPaths;
use drive_api::app_error::{AppError, Result};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

pub async fn spawn_mount_daemon(paths: &AppPaths, opts: &MountOptions) -> Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let mountpoint = opts.mountpoint.as_path();
    if !mountpoint.exists() {
        std::fs::create_dir_all(mountpoint)?;
    }
    let abs_mountpoint = std::path::absolute(mountpoint)?;
    let abs_cred = opts
        .credentials_file
        .as_deref()
        .map(std::path::absolute)
        .transpose()?;
    let abs_cred_secret = opts
        .credentials_secret_file
        .as_deref()
        .map(std::path::absolute)
        .transpose()?;
    let abs_totp_secret = opts
        .totp_secret_file
        .as_deref()
        .map(std::path::absolute)
        .transpose()?;
    let abs_data_dir = opts
        .data_dir
        .as_deref()
        .map(std::path::absolute)
        .transpose()?;
    let abs_staging_dir = opts
        .staging_dir
        .as_deref()
        .map(std::path::absolute)
        .transpose()?;

    let log_path = opts
        .log_file
        .clone()
        .unwrap_or_else(|| paths.data_dir.join("mount.log"));
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let pid_path = opts
        .pid_file
        .clone()
        .unwrap_or_else(|| paths.data_dir.join("mount.pid"));
    if let Some(parent) = pid_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let abs_log = std::path::absolute(&log_path)?;
    let abs_pid = std::path::absolute(&pid_path)?;

    let ready_file = paths.temp_write_dir.join(format!(
        "daemon_ready_{}_{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    let _ = std::fs::remove_file(&ready_file);

    let log_out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&abs_log)?;
    let log_err = log_out.try_clone()?;

    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    if let Some(ref cred_path) = abs_cred {
        cmd.arg("--credentials-file").arg(cred_path);
    }
    if let Some(ref secret_path) = abs_cred_secret {
        cmd.arg("--credentials-secret-file").arg(secret_path);
    }
    if let Some(ref totp_path) = abs_totp_secret {
        cmd.arg("--totp-secret-file").arg(totp_path);
    }
    if let Some(ref profile) = opts.profile {
        cmd.arg("--profile").arg(profile);
    }
    if let Some(ref data_dir) = abs_data_dir {
        cmd.arg("--data-dir").arg(data_dir);
    }
    cmd.arg("mount").arg(&abs_mountpoint);
    if let Some(ref ws) = opts.workspace {
        cmd.arg("--workspace").arg(ws);
    }
    if opts.allow_other {
        cmd.arg("--allow-other");
    }
    if opts.auto_unmount {
        cmd.arg("--auto-unmount");
    }
    if opts.no_backups {
        cmd.arg("--no-backups");
    }
    if let Some(ref staging_dir) = abs_staging_dir {
        cmd.arg("--staging-dir").arg(staging_dir);
    }
    if let Some(max_bytes) = opts.staging_max_bytes {
        cmd.arg("--staging-max-bytes").arg(max_bytes.to_string());
    }
    if let Some(concurrency) = opts.upload_concurrency {
        cmd.arg("--upload-concurrency").arg(concurrency.to_string());
    }
    if let Some(retries) = opts.upload_max_retries {
        cmd.arg("--upload-max-retries").arg(retries.to_string());
    }
    if let Some(backoff_ms) = opts.upload_retry_backoff_ms {
        cmd.arg("--upload-retry-backoff-ms")
            .arg(backoff_ms.to_string());
    }
    if let Some(timeout_secs) = opts.upload_timeout_secs {
        cmd.arg("--upload-timeout-secs")
            .arg(timeout_secs.to_string());
    }
    if let Some(sync_on_close) = opts.sync_on_close {
        cmd.arg(format!("--sync-on-close={sync_on_close}"));
    }
    if opts.ignore_metadata_errors {
        cmd.arg("--ignore-metadata-errors");
    }
    if opts.fuse_debug_io {
        cmd.arg("--fuse-debug-io");
    }
    cmd.arg("--pid-file").arg(&abs_pid);

    cmd.env("_INTERNXT_DRIVE_HEADLESS_DAEMON_CHILD", "1")
        .env("_INTERNXT_DRIVE_HEADLESS_READY_FILE", &ready_file)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn()?;
    let child_pid = child.id();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(content) = std::fs::read_to_string(&ready_file) {
            let _ = std::fs::remove_file(&ready_file);
            let trimmed = content.trim();
            if trimmed == "OK" {
                println!(
                    "Mounted Internxt Drive at {} (daemon pid={}, log={}, pid_file={})",
                    abs_mountpoint.display(),
                    child_pid,
                    abs_log.display(),
                    abs_pid.display()
                );
                return Ok(());
            }
            let msg = trimmed.strip_prefix("ERR:").unwrap_or(trimmed);
            return Err(AppError::Io(io::Error::other(format!(
                "Daemon mount failed: {msg} (see {})",
                abs_log.display()
            ))));
        }

        if let Some(status) = child.try_wait()? {
            let _ = std::fs::remove_file(&ready_file);
            return Err(AppError::Io(io::Error::other(format!(
                "Daemon exited prematurely ({status}); check log at {}",
                abs_log.display()
            ))));
        }

        if tokio::time::Instant::now() >= deadline {
            let _ = std::fs::remove_file(&ready_file);
            return Err(AppError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "Timed out waiting for daemon mount; check log at {}",
                    abs_log.display()
                ),
            )));
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub fn write_ready_signal(status: &str) {
    if let Some(ready_path) = std::env::var_os("_INTERNXT_DRIVE_HEADLESS_READY_FILE") {
        let ready_path = PathBuf::from(ready_path);
        let tmp_path = ready_path.with_extension("tmp");
        if std::fs::write(&tmp_path, status).is_ok() {
            let _ = std::fs::rename(&tmp_path, &ready_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn write_ready_signal_writes_when_env_set_and_noop_when_unset() {
        let tmp = TempDir::new().unwrap();
        let ready = tmp.path().join("ready.sig");
        unsafe {
            std::env::remove_var("_INTERNXT_DRIVE_HEADLESS_READY_FILE");
        }
        write_ready_signal("OK");
        assert!(!ready.exists());

        unsafe {
            std::env::set_var("_INTERNXT_DRIVE_HEADLESS_READY_FILE", &ready);
        }
        write_ready_signal("OK");
        unsafe {
            std::env::remove_var("_INTERNXT_DRIVE_HEADLESS_READY_FILE");
        }
        assert_eq!(std::fs::read_to_string(&ready).unwrap(), "OK");
    }
}
