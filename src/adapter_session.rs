use crate::app_wiring::{AppWiring, DriveServices};
use drive_api::app_error::Result;
use drive_api::domain_model::{MountContext, ScopeTarget};
#[cfg(feature = "webdav")]
use drive_api::drive_client::DriveClient;
use drive_api::process_lock::ProcessLockService;
use drive_api::service::SyncService;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

pub struct AdapterSession {
    #[cfg(feature = "webdav")]
    pub credentials: Arc<RwLock<drive_api::stored_credentials::StoredCredentials>>,
    #[cfg(feature = "webdav")]
    pub client: Arc<dyn DriveClient>,
    pub services: DriveServices,
    pub context: MountContext,
    refresh_handle: JoinHandle<()>,
    sync_handles: Vec<JoinHandle<()>>,
}

impl AdapterSession {
    pub async fn start(
        wiring: &AppWiring,
        credentials_file: Option<&Path>,
        workspace: Option<&str>,
        no_backups: bool,
    ) -> Result<Self> {
        let (creds, client) = wiring
            .auth_service
            .load_authenticated_session(credentials_file)
            .await?;
        let credentials = Arc::new(RwLock::new(creds.clone()));
        let refresher = wiring.auth_service.make_token_refresher(
            client.clone(),
            credentials.clone(),
            credentials_file.map(Path::to_path_buf),
        );
        client.set_token_refresher(refresher).await;

        let services = wiring.open_drive_services().await?;
        services
            .repo
            .bind_account(&creds.user.user_id, &creds.user.root_folder_id)
            .await?;
        let context = services
            .mount_service
            .prepare_mount_context(&creds, client.as_ref(), workspace, no_backups)
            .await?;

        let refresh_handle = wiring.auth_service.spawn_token_refresh_loop(
            client.clone(),
            credentials.clone(),
            credentials_file.map(Path::to_path_buf),
        );
        let sync_handles = spawn_periodic_sync_tasks(
            services.sync_service.clone(),
            wiring.process_locks.clone(),
            context.targets.clone(),
            Duration::from_secs(wiring.config.sync_interval_secs.max(10)),
        );

        Ok(Self {
            #[cfg(feature = "webdav")]
            credentials,
            #[cfg(feature = "webdav")]
            client,
            services,
            context,
            refresh_handle,
            sync_handles,
        })
    }
}

impl Drop for AdapterSession {
    fn drop(&mut self) {
        self.refresh_handle.abort();
        for handle in &self.sync_handles {
            handle.abort();
        }
    }
}

fn spawn_periodic_sync_tasks(
    sync_service: Arc<dyn SyncService>,
    process_locks: Arc<dyn ProcessLockService>,
    targets: Vec<ScopeTarget>,
    interval: Duration,
) -> Vec<JoinHandle<()>> {
    let mut seen_scopes = std::collections::HashSet::new();
    targets
        .into_iter()
        .filter(|target| !target.read_only && seen_scopes.insert(target.scope.clone()))
        .map(|target| {
            let sync_service = sync_service.clone();
            let process_locks = process_locks.clone();
            tokio::spawn(async move {
                let lease_name = format!("periodic-sync-owner:{}", target.scope);
                loop {
                    match process_locks.try_lock(&lease_name) {
                        Ok(Some(_lease)) => {
                            info!(scope = %target.scope, "Claimed periodic sync ownership");
                            loop {
                                tokio::time::sleep(interval).await;
                                if let Err(error) = sync_service
                                    .sync_scope(
                                        target.drive_client.as_ref(),
                                        &target.scope,
                                        &target.root_uuid,
                                        target.workspace_id.as_deref(),
                                    )
                                    .await
                                {
                                    warn!(scope = %target.scope, error = %error, "Periodic sync failed");
                                }
                            }
                        }
                        Ok(None) => tokio::time::sleep(Duration::from_secs(1)).await,
                        Err(error) => {
                            error!(scope = %target.scope, error = %error, "Failed to acquire periodic sync ownership");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            })
        })
        .collect()
}
