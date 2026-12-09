use crate::app_wiring::AppWiring;
use crate::cli_args::WorkspaceCommands;
use drive_api::app_error::Result;
use std::path::Path;

pub async fn cmd_workspaces(
    wiring: &AppWiring,
    action: WorkspaceCommands,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;

    match action {
        WorkspaceCommands::List => {
            let list = services
                .workspace_service
                .list_workspaces(client.as_ref())
                .await?;
            if list.is_empty() {
                println!("No workspaces found.");
                return Ok(());
            }
            for ws in list {
                println!(
                    "{}  {}  root={}  deactivated={}",
                    ws.workspace.id,
                    ws.workspace.name,
                    ws.workspace
                        .root_folder_id
                        .as_deref()
                        .unwrap_or(&ws.workspace_user.root_folder_id),
                    ws.workspace_user.deactivated.unwrap_or(false),
                );
            }
        }
        WorkspaceCommands::Sync { workspace_id } => {
            let (ws, stats) = services
                .workspace_service
                .sync_workspace(&creds, client.as_ref(), &workspace_id)
                .await?;
            println!(
                "Synced workspace '{}' ({}): {} folders, {} files",
                ws.workspace.name, ws.workspace.id, stats.folders_synced, stats.files_synced
            );
        }
    }
    Ok(())
}
