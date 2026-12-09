use crate::scope_target_resolver::{
    build_personal_target, build_workspace_target, sanitize_virtual_name,
};
use async_trait::async_trait;
use drive_api::app_error::Result;
use drive_api::domain_model::{
    BridgeCredentials, MountContext, ScopeTarget, VirtualMountSubdir, backup_scope,
};
use drive_api::drive_client::DriveClient;
use drive_api::service::{MountService, SyncService};
use drive_api::storage_bridge::StorageBridge;
use drive_api::stored_credentials::StoredCredentials;
use std::collections::HashSet;
use std::sync::Arc;
use tracing::{info, warn};

#[derive(Clone)]
pub struct MountServiceImpl {
    sync_service: Arc<dyn SyncService>,
    base_bridge: Arc<dyn StorageBridge>,
}

impl MountServiceImpl {
    pub fn new(sync_service: Arc<dyn SyncService>, base_bridge: Arc<dyn StorageBridge>) -> Self {
        Self {
            sync_service,
            base_bridge,
        }
    }
}

#[async_trait]
impl MountService for MountServiceImpl {
    async fn prepare_mount_context(
        &self,
        creds: &StoredCredentials,
        client: &dyn DriveClient,
        workspace: Option<&str>,
        no_backups: bool,
    ) -> Result<MountContext> {
        let client_arc = client.with_workspace_header(None);
        let mut targets: Vec<ScopeTarget> = Vec::new();
        let mut workspace_subdirs: Vec<VirtualMountSubdir> = Vec::new();
        let mut backup_subdirs: Vec<VirtualMountSubdir> = Vec::new();

        if let Some(ws_id) = workspace {
            let (target, ws) = build_workspace_target(
                creds,
                client_arc.as_ref(),
                self.base_bridge.as_ref(),
                ws_id,
            )
            .await?;
            self.sync_service
                .sync_scope(
                    target.drive_client.as_ref(),
                    &target.scope,
                    &target.root_uuid,
                    target.workspace_id.as_deref(),
                )
                .await?;
            let primary_scope = target.scope.clone();
            let primary_root_uuid = target.root_uuid.clone();
            info!(workspace = %ws.workspace.name, "Initial workspace sync completed");
            targets.push(target);
            return Ok(MountContext {
                primary_scope,
                primary_root_uuid,
                show_virtual_dirs: false,
                targets,
                workspace_subdirs,
                backup_subdirs,
                initial_workspace_name: Some(ws.workspace.name),
            });
        }

        let personal = build_personal_target(creds, &client_arc, &self.base_bridge);
        self.sync_service
            .sync_scope(
                personal.drive_client.as_ref(),
                &personal.scope,
                &personal.root_uuid,
                None,
            )
            .await?;
        let primary_scope = personal.scope.clone();
        let primary_root_uuid = personal.root_uuid.clone();
        targets.push(personal);

        // Workspaces discovery & initial sync
        match client_arc.list_workspaces().await {
            Ok(ws_resp) => {
                let mut used_ws_names = HashSet::new();
                for ws in ws_resp.available_workspaces {
                    if ws.workspace_user.deactivated.unwrap_or(false) {
                        continue;
                    }
                    let ws_id = ws.workspace.id.clone();
                    match build_workspace_target(
                        creds,
                        client_arc.as_ref(),
                        self.base_bridge.as_ref(),
                        &ws_id,
                    )
                    .await
                    {
                        Ok((ws_target, _)) => {
                            if let Err(e) = self
                                .sync_service
                                .sync_scope(
                                    ws_target.drive_client.as_ref(),
                                    &ws_target.scope,
                                    &ws_target.root_uuid,
                                    ws_target.workspace_id.as_deref(),
                                )
                                .await
                            {
                                warn!(workspace = %ws_id, error = %e, "Workspace sync failed");
                            }
                            let mut name = sanitize_virtual_name(&ws.workspace.name);
                            if !used_ws_names.insert(name.clone()) {
                                name = format!("{name}_{}", &ws_id[..ws_id.len().min(6)]);
                                used_ws_names.insert(name.clone());
                            }
                            workspace_subdirs.push(VirtualMountSubdir {
                                name,
                                scope: ws_target.scope.clone(),
                                root_uuid: ws_target.root_uuid.clone(),
                            });
                            targets.push(ws_target);
                        }
                        Err(e) => {
                            warn!(workspace = %ws_id, error = %e, "Failed loading workspace credentials")
                        }
                    }
                }
            }
            Err(e) => {
                warn!(error = %e, "Failed listing workspaces (continuing without Workspaces)")
            }
        }

        // Backups discovery & initial sync
        if !no_backups {
            match client_arc.get_backup_devices_as_folder().await {
                Ok(devices) => {
                    let mut used_bk_names = HashSet::new();
                    for dev in devices.into_iter().filter(|d| d.is_active()) {
                        let scope = backup_scope(&dev.uuid);
                        let mut name = sanitize_virtual_name(&dev.plain_name);
                        if !used_bk_names.insert(name.clone()) {
                            name = format!("{name}_{}", &dev.uuid[..dev.uuid.len().min(6)]);
                            used_bk_names.insert(name.clone());
                        }
                        if let Err(e) = self
                            .sync_service
                            .sync_folder_tree(
                                client_arc.as_ref(),
                                &scope,
                                &dev.uuid,
                                &dev.plain_name,
                            )
                            .await
                        {
                            warn!(device = %dev.plain_name, error = %e, "Backup tree sync failed");
                        }
                        let bucket = dev
                            .bucket
                            .clone()
                            .or_else(|| creds.user.backups_bucket.clone())
                            .unwrap_or_else(|| creds.user.bucket.clone());
                        targets.push(ScopeTarget {
                            scope: scope.clone(),
                            root_uuid: dev.uuid.clone(),
                            bucket,
                            workspace_id: None,
                            drive_client: client_arc.clone(),
                            bridge_client: self.base_bridge.clone(),
                            bridge_creds: BridgeCredentials {
                                bridge_user: creds.user.bridge_user.clone(),
                                bridge_pass: creds.user.user_id.clone(),
                            },
                            mnemonic: creds.mnemonic.clone(),
                            read_only: true,
                        });
                        backup_subdirs.push(VirtualMountSubdir {
                            name,
                            scope,
                            root_uuid: dev.uuid,
                        });
                    }
                }
                Err(e) => {
                    warn!(error = %e, "Failed listing backup devices (continuing without Backups)")
                }
            }
        }

        Ok(MountContext {
            primary_scope,
            primary_root_uuid,
            show_virtual_dirs: true,
            targets,
            workspace_subdirs,
            backup_subdirs,
            initial_workspace_name: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_service_impl::SyncServiceImpl;
    use drive_api::app_config::AppConfig;
    use drive_api::stored_credentials::UserProfile;
    use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn prepares_personal_and_workspace_mount_contexts() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/folders/sync"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/files/sync"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/workspaces"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "availableWorkspaces": [
                    {"workspaceUser": {"id": "wu1", "key": "k", "workspaceId": "ws1", "rootFolderId": "wr1", "deactivated": false},
                     "workspace": {"id": "ws1", "name": "Acme", "rootFolderId": "wr1"}},
                    {"workspaceUser": {"id": "wu2", "key": "k", "workspaceId": "ws2", "rootFolderId": "wr2", "deactivated": false},
                     "workspace": {"id": "ws2", "name": "Acme", "rootFolderId": "wr2"}},
                    {"workspaceUser": {"id": "wu3", "key": "k", "workspaceId": "ws3", "rootFolderId": "wr3", "deactivated": true},
                     "workspace": {"id": "ws3", "name": "Old", "rootFolderId": "wr3"}}
                ]
            }))).mount(&server).await;
        for ws in ["ws1", "ws2"] {
            Mock::given(method("GET"))
                .and(path(format!("/workspaces/{ws}/credentials")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "workspaceId": ws, "bucket": "wbk", "workspaceUserId": "wu", "email": "u@e",
                    "credentials": {"networkPass": "np", "networkUser": "nu"}, "tokenHeader": "th"
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(format!("/workspaces/{ws}/folders/sync")))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(format!("/workspaces/{ws}/files/sync")))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": []})),
                )
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/backup/deviceAsFolder"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"uuid": "dev-123456", "plainName": "Host", "removed": false, "deleted": false}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/v2/content/dev-123456/folders"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/v2/content/dev-123456/files"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"files": []})),
            )
            .mount(&server)
            .await;

        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        let sync = Arc::new(SyncServiceImpl::new(repo));
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let bridge = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());
        let svc = MountServiceImpl::new(sync, bridge);
        let creds = StoredCredentials {
            new_token: "tok".into(),
            mnemonic: "m".into(),
            private_key: None,
            user: UserProfile {
                email: "u@e".into(),
                user_id: "1".into(),
                uuid: "u".into(),
                bridge_user: "bu".into(),
                bucket: "b".into(),
                backups_bucket: None,
                root_folder_id: "root-1".into(),
            },
        };

        let ctx = svc
            .prepare_mount_context(&creds, &client, None, false)
            .await
            .unwrap();
        assert!(ctx.show_virtual_dirs);
        assert_eq!(ctx.workspace_subdirs.len(), 2);
        assert_eq!(ctx.workspace_subdirs[0].name, "Acme");
        assert_eq!(ctx.workspace_subdirs[1].name, "Acme_ws2");
        assert_eq!(ctx.backup_subdirs.len(), 1);
        assert_eq!(ctx.targets.len(), 4);

        let ws_ctx = svc
            .prepare_mount_context(&creds, &client, Some("ws1"), true)
            .await
            .unwrap();
        assert!(!ws_ctx.show_virtual_dirs);
        assert_eq!(ws_ctx.initial_workspace_name.as_deref(), Some("Acme"));
        assert_eq!(ws_ctx.targets.len(), 1);
    }
}
