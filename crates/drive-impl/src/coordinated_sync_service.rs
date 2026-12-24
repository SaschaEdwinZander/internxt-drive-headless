use async_trait::async_trait;
use drive_api::app_error::Result;
use drive_api::domain_model::{ScopeTarget, SyncStats};
use drive_api::drive_client::DriveClient;
use drive_api::process_lock::{
    DEFAULT_PROCESS_LOCK_POLL_INTERVAL, DEFAULT_PROCESS_LOCK_TIMEOUT, ProcessLockGuard,
    ProcessLockService, acquire_process_lock, scope_operation_lock_name,
};
use drive_api::service::SyncService;
use std::sync::Arc;

pub struct ProcessCoordinatedSyncService {
    inner: Arc<dyn SyncService>,
    process_locks: Arc<dyn ProcessLockService>,
}

impl ProcessCoordinatedSyncService {
    pub fn new(inner: Arc<dyn SyncService>, process_locks: Arc<dyn ProcessLockService>) -> Self {
        Self {
            inner,
            process_locks,
        }
    }

    async fn acquire_scope_lock(&self, scope: &str) -> Result<Box<dyn ProcessLockGuard>> {
        acquire_process_lock(
            self.process_locks.as_ref(),
            &scope_operation_lock_name(scope),
            DEFAULT_PROCESS_LOCK_TIMEOUT,
            DEFAULT_PROCESS_LOCK_POLL_INTERVAL,
        )
        .await
    }
}

#[async_trait]
impl SyncService for ProcessCoordinatedSyncService {
    async fn sync_scope(
        &self,
        client: &dyn DriveClient,
        scope: &str,
        root_uuid: &str,
        workspace_id: Option<&str>,
    ) -> Result<SyncStats> {
        let _guard = self.acquire_scope_lock(scope).await?;
        self.inner
            .sync_scope(client, scope, root_uuid, workspace_id)
            .await
    }

    async fn sync_folder_tree(
        &self,
        client: &dyn DriveClient,
        scope: &str,
        root_uuid: &str,
        root_name: &str,
    ) -> Result<SyncStats> {
        let _guard = self.acquire_scope_lock(scope).await?;
        self.inner
            .sync_folder_tree(client, scope, root_uuid, root_name)
            .await
    }

    async fn ensure_synced_if_needed(&self, target: &ScopeTarget, no_sync: bool) -> Result<()> {
        let _guard = self.acquire_scope_lock(&target.scope).await?;
        self.inner.ensure_synced_if_needed(target, no_sync).await
    }
}
