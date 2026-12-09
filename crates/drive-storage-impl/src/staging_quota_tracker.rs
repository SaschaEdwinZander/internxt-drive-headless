use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::Notify;
use tracing::debug;

/// Tracks total staged bytes across all active write sessions and applies
/// deadlock-free backpressure when a non-zero `max_bytes` limit is configured.
pub struct StagingQuota {
    max_bytes: u64,
    used_bytes: AtomicU64,
    notify: Notify,
}

impl StagingQuota {
    /// Creates a new staging quota. `max_bytes == 0` disables blocking limits
    /// while still tracking `used_bytes` for diagnostics.
    pub fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            used_bytes: AtomicU64::new(0),
            notify: Notify::new(),
        }
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    pub fn used_bytes(&self) -> u64 {
        self.used_bytes.load(Ordering::Acquire)
    }

    /// Reserves `delta` additional bytes for a session that currently holds
    /// `session_already_held` bytes.
    ///
    /// Deadlock prevention: if no *other* session currently holds staged bytes
    /// (`used_bytes.saturating_sub(session_already_held) == 0`), the reservation
    /// is granted immediately even if `delta` exceeds `max_bytes`, so a single
    /// large file can always finish staging and uploading.
    pub async fn reserve(&self, delta: u64, session_already_held: u64) {
        if delta == 0 {
            return;
        }
        if self.max_bytes == 0 {
            self.used_bytes.fetch_add(delta, Ordering::AcqRel);
            return;
        }

        let mut logged_wait = false;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register waiter before reading `used_bytes` so a concurrent `release()`
            // cannot miss this task.
            notified.as_mut().enable();

            let acquired = loop {
                let current = self.used_bytes.load(Ordering::Acquire);
                let other_sessions_used = current.saturating_sub(session_already_held);
                let next = current.saturating_add(delta);
                if next <= self.max_bytes || other_sessions_used == 0 {
                    match self.used_bytes.compare_exchange_weak(
                        current,
                        next,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => break true,
                        Err(_) => continue,
                    }
                }
                break false;
            };

            if acquired {
                return;
            }

            if !logged_wait {
                debug!(
                    delta,
                    used_bytes = self.used_bytes(),
                    max_bytes = self.max_bytes,
                    "Staging quota reached; applying backpressure until in-flight uploads finish"
                );
                logged_wait = true;
            }

            notified.await;
        }
    }

    /// Releases `delta` bytes back to the quota and wakes waiting sessions.
    pub fn release(&self, delta: u64) {
        if delta == 0 {
            return;
        }
        let mut current = self.used_bytes.load(Ordering::Acquire);
        loop {
            let next = current.saturating_sub(delta);
            match self.used_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        self.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn unlimited_quota_tracks_usage_without_blocking() {
        let q = StagingQuota::new(0);
        q.reserve(1024, 0).await;
        q.reserve(2048, 0).await;
        assert_eq!(q.used_bytes(), 3072);
        assert_eq!(q.max_bytes(), 0);
        q.release(1024);
        assert_eq!(q.used_bytes(), 2048);
        q.release(9999);
        assert_eq!(q.used_bytes(), 0);
    }

    #[tokio::test]
    async fn single_large_session_never_deadlocks() {
        let q = StagingQuota::new(100);
        // First chunk exceeds max_bytes, no other session holds bytes -> allowed
        q.reserve(150, 0).await;
        assert_eq!(q.used_bytes(), 150);
        // Same session grows further while still the only holder -> allowed
        q.reserve(200, 150).await;
        assert_eq!(q.used_bytes(), 350);
        q.release(350);
        assert_eq!(q.used_bytes(), 0);
    }

    #[tokio::test]
    async fn second_session_waits_until_first_releases_quota() {
        let q = Arc::new(StagingQuota::new(100));
        q.reserve(80, 0).await;

        let q2 = q.clone();
        let waiter = tokio::spawn(async move {
            q2.reserve(50, 0).await;
        });

        // Waiter should still be blocked while session 1 holds 80/100 bytes
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!waiter.is_finished());

        // Releasing 40 bytes leaves 40/100 -> 40 + 50 <= 100 -> waiter proceeds
        q.release(40);
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("waiter should wake after release")
            .unwrap();
        assert_eq!(q.used_bytes(), 90);
    }
}
