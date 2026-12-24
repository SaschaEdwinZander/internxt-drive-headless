use drive_api::app_config::{AppConfig, AppPaths};
use drive_api::app_error::Result;
use drive_api::block_cache::BlockCache;
use drive_api::credentials_store::{CredentialsFileStore, CredentialsStore};
use drive_api::drive_client::DriveClient;
use drive_api::metadata_repository::MetadataRepository;
use drive_api::process_lock::ProcessLockService;
use drive_api::service::{
    AuthService, BackupService, CredentialsFileService, DriveService, MountService, SyncService,
    TrashService, WorkspaceService,
};
use drive_api::storage_bridge::StorageBridge;
use drive_api::write_staging::WriteStaging;
use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
use drive_impl::{
    AuthServiceImpl, BackupServiceImpl, CredentialsFileServiceImpl, DriveServiceImpl,
    MountServiceImpl, ProcessCoordinatedSyncService, SyncServiceImpl, TrashServiceImpl,
    WorkspaceServiceImpl,
};
use drive_sqlite_impl::MetadataRepositoryImpl;
use drive_storage_impl::{
    BlockCacheImpl, CredentialsFileStoreImpl, CredentialsStoreImpl, ProcessLockManager,
    WriteStagingImpl,
};
use std::path::PathBuf;
use std::sync::Arc;

pub struct AppWiring {
    pub paths: AppPaths,
    pub config: AppConfig,
    pub credentials_secret_file: Option<PathBuf>,
    pub totp_secret_file: Option<PathBuf>,
    pub base_bridge: Arc<dyn StorageBridge>,
    pub auth_service: Arc<dyn AuthService>,
    pub credentials_file_service: Arc<dyn CredentialsFileService>,
    pub process_locks: Arc<dyn ProcessLockService>,
}

pub struct DriveServices {
    pub repo: Arc<dyn MetadataRepository>,
    pub sync_service: Arc<dyn SyncService>,
    pub drive_service: Arc<dyn DriveService>,
    pub workspace_service: Arc<dyn WorkspaceService>,
    pub backup_service: Arc<dyn BackupService>,
    pub trash_service: Arc<dyn TrashService>,
    pub mount_service: Arc<dyn MountService>,
}

impl AppWiring {
    #[cfg(test)]
    pub fn new(paths: AppPaths, config: AppConfig) -> Result<Self> {
        Self::new_with_secret_file(paths, config, None)
    }

    #[cfg(test)]
    pub fn new_with_secret_file(
        paths: AppPaths,
        config: AppConfig,
        credentials_secret_file: Option<PathBuf>,
    ) -> Result<Self> {
        Self::new_with_auth_files(paths, config, credentials_secret_file, None)
    }

    pub fn new_with_auth_files(
        paths: AppPaths,
        config: AppConfig,
        credentials_secret_file: Option<PathBuf>,
        totp_secret_file: Option<PathBuf>,
    ) -> Result<Self> {
        let base_client: Arc<dyn DriveClient> = Arc::new(DriveClientImpl::new(&config, None)?);
        let base_bridge: Arc<dyn StorageBridge> = Arc::new(StorageBridgeImpl::new(&config, None)?);
        let credentials_store: Arc<dyn CredentialsStore> =
            Arc::new(CredentialsStoreImpl::new(paths.clone()));
        let process_locks: Arc<dyn ProcessLockService> =
            Arc::new(ProcessLockManager::new(paths.data_dir.join("locks")));
        let credentials_file_store: Arc<dyn CredentialsFileStore> =
            Arc::new(CredentialsFileStoreImpl::new());
        let auth_service: Arc<dyn AuthService> = Arc::new(
            AuthServiceImpl::new(
                config.clone(),
                base_client,
                credentials_store,
                credentials_file_store.clone(),
            )
            .with_credentials_secret_file(credentials_secret_file.clone())
            .with_totp_secret_file(totp_secret_file.clone())
            .with_process_locks(process_locks.clone()),
        );
        let credentials_file_service: Arc<dyn CredentialsFileService> =
            Arc::new(CredentialsFileServiceImpl::with_secret_file(
                credentials_file_store,
                credentials_secret_file.clone(),
            ));
        Ok(Self {
            paths,
            config,
            credentials_secret_file,
            totp_secret_file,
            base_bridge,
            auth_service,
            credentials_file_service,
            process_locks,
        })
    }

    pub fn with_config(&self, config: AppConfig) -> Result<Self> {
        Self::new_with_auth_files(
            self.paths.clone(),
            config,
            self.credentials_secret_file.clone(),
            self.totp_secret_file.clone(),
        )
    }

    #[allow(dead_code)]
    pub fn with_credentials_secret_file(
        &self,
        credentials_secret_file: Option<PathBuf>,
    ) -> Result<Self> {
        Self::new_with_auth_files(
            self.paths.clone(),
            self.config.clone(),
            credentials_secret_file,
            self.totp_secret_file.clone(),
        )
    }

    pub fn with_auth_files(
        &self,
        credentials_secret_file: Option<PathBuf>,
        totp_secret_file: Option<PathBuf>,
    ) -> Result<Self> {
        Self::new_with_auth_files(
            self.paths.clone(),
            self.config.clone(),
            credentials_secret_file,
            totp_secret_file,
        )
    }

    pub async fn open_drive_services(&self) -> Result<DriveServices> {
        let repo: Arc<dyn MetadataRepository> =
            Arc::new(MetadataRepositoryImpl::open(&self.paths.db_file).await?);
        let base_sync_service: Arc<dyn SyncService> = Arc::new(SyncServiceImpl::new(repo.clone()));
        let sync_service: Arc<dyn SyncService> = Arc::new(ProcessCoordinatedSyncService::new(
            base_sync_service,
            self.process_locks.clone(),
        ));
        let drive_staging: Arc<dyn WriteStaging> = Arc::new(
            WriteStagingImpl::new_with_quota(
                self.config.effective_staging_dir(&self.paths).join("drive"),
                self.config.upload_concurrency,
                self.config.upload_staging_max_bytes,
            )?
            .with_process_locks(self.process_locks.clone()),
        );
        let drive_service: Arc<dyn DriveService> = Arc::new(
            DriveServiceImpl::new(repo.clone(), sync_service.clone(), self.base_bridge.clone())
                .with_process_locks(self.process_locks.clone())
                .with_staging(drive_staging),
        );
        let workspace_service: Arc<dyn WorkspaceService> = Arc::new(WorkspaceServiceImpl::new(
            sync_service.clone(),
            self.base_bridge.clone(),
        ));
        let backup_service: Arc<dyn BackupService> = Arc::new(BackupServiceImpl::new(
            repo.clone(),
            sync_service.clone(),
            self.base_bridge.clone(),
        ));
        let trash_service: Arc<dyn TrashService> =
            Arc::new(TrashServiceImpl::new(repo.clone(), sync_service.clone()));
        let mount_service: Arc<dyn MountService> = Arc::new(MountServiceImpl::new(
            sync_service.clone(),
            self.base_bridge.clone(),
        ));

        Ok(DriveServices {
            repo,
            sync_service,
            drive_service,
            workspace_service,
            backup_service,
            trash_service,
            mount_service,
        })
    }

    pub fn open_mount_storage(&self) -> Result<(Arc<dyn BlockCache>, Arc<dyn WriteStaging>)> {
        self.open_adapter_storage("fuse")
    }

    pub fn open_adapter_storage(
        &self,
        adapter: &str,
    ) -> Result<(Arc<dyn BlockCache>, Arc<dyn WriteStaging>)> {
        let read_cache: Arc<dyn BlockCache> = Arc::new(BlockCacheImpl::new(
            self.paths.read_cache_dir.join(adapter),
            self.config.block_size,
            self.config.prefetch_blocks,
            self.config.cache_max_bytes,
        )?);
        let staging_dir = self.config.effective_staging_dir(&self.paths).join(adapter);
        let temp_write: Arc<dyn WriteStaging> = Arc::new(
            WriteStagingImpl::new_with_quota(
                staging_dir,
                self.config.upload_concurrency,
                self.config.upload_staging_max_bytes,
            )?
            .with_process_locks(self.process_locks.clone()),
        );
        Ok((read_cache, temp_write))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    pub(crate) fn test_paths(dir: &std::path::Path) -> AppPaths {
        AppPaths {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            cache_dir: dir.join("cache"),
            config_file: dir.join("cfg/config.toml"),
            credentials_file: dir.join("cfg/credentials.json"),
            db_file: dir.join("data/metadata.db"),
            read_cache_dir: dir.join("cache/blocks"),
            temp_write_dir: dir.join("cache/staging"),
        }
    }

    #[tokio::test]
    async fn constructs_wiring_and_opens_services_and_mount_storage() {
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(tmp.path());
        paths.ensure_dirs().unwrap();
        let cfg = AppConfig::default();

        let wiring = AppWiring::new(paths, cfg).unwrap();
        let _services = wiring.open_drive_services().await.unwrap();
        let (_cache, _staging) = wiring.open_mount_storage().unwrap();
        let (_webdav_cache, _webdav_staging) = wiring.open_adapter_storage("webdav").unwrap();

        assert!(wiring.paths.read_cache_dir.join("fuse").is_dir());
        assert!(wiring.paths.read_cache_dir.join("webdav").is_dir());
        assert!(
            wiring
                .config
                .effective_staging_dir(&wiring.paths)
                .join("fuse")
                .is_dir()
        );
        assert!(
            wiring
                .config
                .effective_staging_dir(&wiring.paths)
                .join("webdav")
                .is_dir()
        );
    }
}
