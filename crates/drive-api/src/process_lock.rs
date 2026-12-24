use crate::app_error::Result;

pub fn scope_operation_lock_name(scope: &str) -> String {
    format!("scope-operation:{scope}")
}

pub trait ProcessLockGuard: Send {}

pub trait ProcessLockService: Send + Sync {
    fn try_lock(&self, name: &str) -> Result<Option<Box<dyn ProcessLockGuard>>>;
}
