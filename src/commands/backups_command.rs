use crate::app_wiring::AppWiring;
use crate::cli_args::BackupCommands;
use drive_api::app_error::Result;
use drive_api::domain_model::RestoreOutcome;
use std::path::Path;

pub async fn cmd_backups(
    wiring: &AppWiring,
    action: BackupCommands,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;

    match action {
        BackupCommands::List => {
            let active = services
                .backup_service
                .list_backups(client.as_ref())
                .await?;
            if active.is_empty() {
                println!("No backup devices found.");
                return Ok(());
            }
            for d in active {
                println!(
                    "{}  {}  has_backups={}  last_backup={}",
                    d.uuid,
                    d.plain_name,
                    d.has_backups.unwrap_or(false),
                    d.last_backup_at.as_deref().unwrap_or("-"),
                );
            }
        }
        BackupCommands::Ls {
            device,
            path,
            no_sync,
        } => {
            let listing = services
                .backup_service
                .ls_backup(client.as_ref(), &device, &path, no_sync)
                .await?;
            for f in listing.folders {
                println!("DIR  {:>12}  {}/", "-", f.plain_name);
            }
            for f in listing.files {
                println!("FILE {:>12}  {}", f.size, f.full_name());
            }
        }
        BackupCommands::Restore {
            device,
            remote_path,
            local_path,
            no_sync,
        } => {
            match services
                .backup_service
                .restore_backup(
                    &creds,
                    client.as_ref(),
                    &device,
                    &remote_path,
                    &local_path,
                    no_sync,
                )
                .await?
            {
                RestoreOutcome::RestoredFolder { files, dest } => {
                    println!("Restored folder ({files} files) -> {}", dest.display());
                }
                RestoreOutcome::RestoredFile { dest } => {
                    println!("Restored file -> {}", dest.display());
                }
            }
        }
    }
    Ok(())
}
