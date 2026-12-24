use crate::app_error::{AppError, Result};
use std::time::Duration;

pub const DEFAULT_PROCESS_LOCK_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_PROCESS_LOCK_POLL_INTERVAL: Duration = Duration::from_millis(50);

pub fn scope_operation_lock_name(scope: &str) -> String {
    format!("scope-operation:{scope}")
}

pub trait ProcessLockGuard: Send {}

pub trait ProcessLockService: Send + Sync {
    fn try_lock(&self, name: &str) -> Result<Option<Box<dyn ProcessLockGuard>>>;
}

pub async fn acquire_process_lock(
    locks: &dyn ProcessLockService,
    name: &str,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<Box<dyn ProcessLockGuard>> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(guard) = locks.try_lock(name)? {
            return Ok(guard);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(AppError::Api {
                status: 503,
                message: format!("Timed out waiting for process lock '{name}'"),
            });
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        tokio::time::sleep(poll_interval.min(remaining)).await;
    }
}

pub async fn acquire_scope_operation_lock(
    locks: &dyn ProcessLockService,
    scope: &str,
) -> Result<Box<dyn ProcessLockGuard>> {
    acquire_process_lock(
        locks,
        &scope_operation_lock_name(scope),
        DEFAULT_PROCESS_LOCK_TIMEOUT,
        DEFAULT_PROCESS_LOCK_POLL_INTERVAL,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct AlwaysBusyLock;

    impl ProcessLockService for AlwaysBusyLock {
        fn try_lock(&self, _name: &str) -> Result<Option<Box<dyn ProcessLockGuard>>> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn acquire_process_lock_times_out_when_lock_stays_busy() {
        let error = acquire_process_lock(
            &AlwaysBusyLock,
            "scope-operation:personal",
            Duration::from_millis(40),
            Duration::from_millis(10),
        )
        .await
        .err()
        .expect("expected timeout error");
        assert!(matches!(error, AppError::Api { status: 503, .. }));
    }
}
