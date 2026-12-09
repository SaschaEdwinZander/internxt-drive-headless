use crate::app_wiring::AppWiring;
use crate::cli_args::TrashCommands;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::TrashedItemKind;
use std::path::Path;

pub async fn cmd_trash(
    wiring: &AppWiring,
    action: TrashCommands,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;

    match action {
        TrashCommands::List { no_sync } => {
            let trashed = services
                .trash_service
                .list_trash(&creds, client.as_ref(), no_sync)
                .await?;
            if trashed.folders.is_empty() && trashed.files.is_empty() {
                println!("Trash is empty.");
                return Ok(());
            }
            for f in trashed.folders {
                println!("FOLDER  {}  {}", f.uuid, f.plain_name);
            }
            for f in trashed.files {
                println!("FILE    {}  {:>10}  {}", f.uuid, f.size, f.full_name());
            }
        }
        TrashCommands::Delete { item_type, uuid } => {
            let kind = match item_type.as_str() {
                "file" => TrashedItemKind::File,
                "folder" => TrashedItemKind::Folder,
                _ => {
                    return Err(AppError::InvalidPath(
                        "item_type must be 'file' or 'folder'".into(),
                    ));
                }
            };
            services
                .trash_service
                .delete_from_trash(client.as_ref(), kind, &uuid)
                .await?;
            println!("Permanently deleted {item_type} {uuid} from Trash.");
        }
        TrashCommands::Empty => {
            services.trash_service.empty_trash(client.as_ref()).await?;
            println!("Trash emptied.");
        }
    }
    Ok(())
}
