use drive_api::app_error::Result;
use drive_api::process_lock::{ProcessLockGuard, ProcessLockService};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

pub struct ProcessLockManager {
    lock_dir: PathBuf,
}

impl ProcessLockManager {
    pub fn new(lock_dir: PathBuf) -> Self {
        Self { lock_dir }
    }
}

struct FileLockGuard {
    _file: File,
}

impl ProcessLockGuard for FileLockGuard {}

impl ProcessLockService for ProcessLockManager {
    fn try_lock(&self, name: &str) -> Result<Option<Box<dyn ProcessLockGuard>>> {
        std::fs::create_dir_all(&self.lock_dir)?;
        let digest = Sha256::digest(name.as_bytes());
        let file_name = digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let path = self.lock_dir.join(file_name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(
                if std::env::var("INTERNXT_SHARED_VOLUME").as_deref() == Ok("1") {
                    0o660
                } else {
                    0o600
                },
            )
            .open(path)?;

        match file.try_lock() {
            Ok(()) => Ok(Some(Box::new(FileLockGuard { _file: file }))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    const CHILD_LOCK_DIR: &str = "INTERNXT_TEST_PROCESS_LOCK_DIR";
    const CHILD_EXPECT_LOCKED: &str = "INTERNXT_TEST_PROCESS_LOCK_EXPECT_LOCKED";

    #[test]
    fn child_process_lock_probe() {
        let Ok(lock_dir) = std::env::var(CHILD_LOCK_DIR) else {
            return;
        };
        let expected_locked = std::env::var(CHILD_EXPECT_LOCKED).unwrap() == "true";
        let manager = ProcessLockManager::new(lock_dir.into());
        let lock = manager.try_lock("scope:personal").unwrap();
        assert_eq!(lock.is_some(), !expected_locked);
    }

    #[test]
    fn lock_is_exclusive_across_processes_and_released_after_owner_exit() {
        let temp = TempDir::new().unwrap();
        let manager = ProcessLockManager::new(temp.path().join("locks"));
        let guard = manager.try_lock("scope:personal").unwrap().unwrap();

        run_child_probe(temp.path(), true);
        drop(guard);
        run_child_probe(temp.path(), false);
    }

    fn run_child_probe(temp_dir: &std::path::Path, expect_locked: bool) {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "fs_process_lock::tests::child_process_lock_probe",
                "--nocapture",
            ])
            .env(CHILD_LOCK_DIR, temp_dir.join("locks"))
            .env(CHILD_EXPECT_LOCKED, expect_locked.to_string())
            .status()
            .unwrap();
        assert!(status.success());
    }
}
