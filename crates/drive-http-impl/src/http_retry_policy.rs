use drive_api::app_config::AppConfig;
use reqwest::StatusCode;
use reqwest::header::{HeaderValue, RETRY_AFTER};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_BACKOFF_MS: u64 = 60_000;

static JITTER_STATE: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
}

impl RetryPolicy {
    pub fn from_config(config: &AppConfig) -> Self {
        Self {
            max_retries: config.upload_max_retries,
            base_backoff_ms: config.upload_retry_backoff_ms,
            max_backoff_ms: MAX_BACKOFF_MS,
        }
    }

    pub fn compute_delay(&self, attempt: u32, retry_after: Option<&HeaderValue>) -> Duration {
        if let Some(val) = retry_after
            && let Ok(s) = val.to_str()
            && let Ok(secs) = s.trim().parse::<u64>()
        {
            if secs == 0 {
                return Duration::from_millis(0);
            }
            return Duration::from_millis(secs.saturating_mul(1000).min(self.max_backoff_ms));
        }

        if self.base_backoff_ms == 0 {
            return Duration::from_millis(0);
        }

        let shift = attempt.min(10);
        let raw_ms = self
            .base_backoff_ms
            .saturating_mul(1u64 << shift)
            .min(self.max_backoff_ms);

        // Apply ±25% jitter (range: [75%, 125%]) clamped to max_backoff_ms
        let jitter_range = (raw_ms / 4).max(1);
        let rnd = next_jitter_u64() % (jitter_range * 2 + 1);
        let jittered = raw_ms
            .saturating_sub(jitter_range)
            .saturating_add(rnd)
            .min(self.max_backoff_ms);
        Duration::from_millis(jittered)
    }
}

pub fn retry_after_header(headers: &reqwest::header::HeaderMap) -> Option<&HeaderValue> {
    headers.get(RETRY_AFTER)
}

pub fn is_retryable_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::REQUEST_TIMEOUT
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

pub fn is_retryable_reqwest_error(err: &reqwest::Error) -> bool {
    // Retry transport/socket/TLS/timeout/body errors, but not request-builder or redirect bugs.
    !err.is_builder() && !err.is_redirect() && !err.is_status()
}

fn next_jitter_u64() -> u64 {
    let time_mix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x517c_c1b7_2722_0a95);
    let mut x = JITTER_STATE.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed) ^ time_mix;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_retryable_statuses_accurately() {
        for st in [
            StatusCode::REQUEST_TIMEOUT,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::GATEWAY_TIMEOUT,
        ] {
            assert!(is_retryable_status(st), "expected {st} to be retryable");
        }
        for st in [
            StatusCode::OK,
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::CONFLICT,
            StatusCode::PAYLOAD_TOO_LARGE,
        ] {
            assert!(
                !is_retryable_status(st),
                "expected {st} NOT to be retryable"
            );
        }
    }

    #[test]
    fn computes_exponential_backoff_with_jitter_and_retry_after() {
        let policy = RetryPolicy {
            max_retries: 5,
            base_backoff_ms: 1000,
            max_backoff_ms: 10_000,
        };

        // Retry-After header takes precedence and respects cap + 0
        let ra0 = HeaderValue::from_static("0");
        assert_eq!(
            policy.compute_delay(0, Some(&ra0)),
            Duration::from_millis(0)
        );
        let ra3 = HeaderValue::from_static("3");
        assert_eq!(
            policy.compute_delay(0, Some(&ra3)),
            Duration::from_millis(3000)
        );
        let ra999 = HeaderValue::from_static("999");
        assert_eq!(
            policy.compute_delay(0, Some(&ra999)),
            Duration::from_millis(10_000)
        );

        // Exponential backoff within ±25% jitter bounds
        let d0 = policy.compute_delay(0, None).as_millis() as u64;
        assert!((750..=1250).contains(&d0), "d0={d0}");
        let d2 = policy.compute_delay(2, None).as_millis() as u64;
        assert!((3000..=5000).contains(&d2), "d2={d2}");
        let d10 = policy.compute_delay(10, None).as_millis() as u64;
        assert!(d10 <= 10_000, "d10={d10}");

        // Zero base backoff yields instant retry for tests
        let zero = RetryPolicy {
            max_retries: 3,
            base_backoff_ms: 0,
            max_backoff_ms: 10_000,
        };
        assert_eq!(zero.compute_delay(2, None), Duration::from_millis(0));
    }
}
