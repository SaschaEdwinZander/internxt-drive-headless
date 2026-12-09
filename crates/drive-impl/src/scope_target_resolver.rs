use drive_api::api_dto::WorkspaceDto;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::{BridgeCredentials, SCOPE_PERSONAL, ScopeTarget, workspace_scope};
use drive_api::drive_client::DriveClient;
use drive_api::storage_bridge::StorageBridge;
use drive_api::stored_credentials::StoredCredentials;
use std::sync::Arc;

pub(crate) fn build_personal_target(
    creds: &StoredCredentials,
    client: &Arc<dyn DriveClient>,
    base_bridge: &Arc<dyn StorageBridge>,
) -> ScopeTarget {
    ScopeTarget {
        scope: SCOPE_PERSONAL.to_string(),
        root_uuid: creds.user.root_folder_id.clone(),
        bucket: creds.user.bucket.clone(),
        workspace_id: None,
        drive_client: client.clone(),
        bridge_client: base_bridge.clone(),
        bridge_creds: BridgeCredentials {
            bridge_user: creds.user.bridge_user.clone(),
            bridge_pass: creds.user.user_id.clone(),
        },
        mnemonic: creds.mnemonic.clone(),
        read_only: false,
    }
}

pub(crate) async fn build_workspace_target(
    creds: &StoredCredentials,
    base_client: &dyn DriveClient,
    base_bridge: &dyn StorageBridge,
    workspace_id: &str,
) -> Result<(ScopeTarget, WorkspaceDto)> {
    let list = base_client.list_workspaces().await?;
    let ws = list
        .available_workspaces
        .into_iter()
        .find(|w| w.workspace.id == workspace_id || w.workspace.name == workspace_id)
        .ok_or_else(|| AppError::NotFound(format!("Workspace '{workspace_id}' not found")))?;

    let ws_id = ws.workspace.id.clone();
    let ws_creds = base_client.get_workspace_credentials(&ws_id).await?;
    let root_uuid = ws
        .workspace
        .root_folder_id
        .clone()
        .unwrap_or_else(|| ws.workspace_user.root_folder_id.clone());

    let drive_client = base_client.with_workspace_header(Some(ws_creds.token_header.clone()));
    let bridge_client = base_bridge.with_workspace_header(Some(ws_creds.token_header));

    let target = ScopeTarget {
        scope: workspace_scope(&ws_id),
        root_uuid,
        bucket: ws_creds.bucket,
        workspace_id: Some(ws_id),
        drive_client,
        bridge_client,
        bridge_creds: BridgeCredentials {
            bridge_user: ws_creds.credentials.network_user,
            bridge_pass: ws_creds.credentials.network_pass,
        },
        mnemonic: creds.mnemonic.clone(),
        read_only: false,
    };
    Ok((target, ws))
}

pub(crate) async fn resolve_target(
    creds: &StoredCredentials,
    client: &Arc<dyn DriveClient>,
    base_bridge: &Arc<dyn StorageBridge>,
    workspace: Option<&str>,
) -> Result<ScopeTarget> {
    match workspace {
        Some(ws_id) => {
            let (target, _) =
                build_workspace_target(creds, client.as_ref(), base_bridge.as_ref(), ws_id).await?;
            Ok(target)
        }
        None => Ok(build_personal_target(creds, client, base_bridge)),
    }
}

pub(crate) fn sanitize_virtual_name(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| if c == '/' || c == '\0' { '_' } else { c })
        .collect();
    if s.is_empty() || s == "." || s == ".." {
        "unnamed".to_string()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_virtual_names() {
        assert_eq!(sanitize_virtual_name("My Team"), "My Team");
        assert_eq!(sanitize_virtual_name("a/b\0c"), "a_b_c");
        assert_eq!(sanitize_virtual_name(""), "unnamed");
        assert_eq!(sanitize_virtual_name("."), "unnamed");
        assert_eq!(sanitize_virtual_name(".."), "unnamed");
    }
}
