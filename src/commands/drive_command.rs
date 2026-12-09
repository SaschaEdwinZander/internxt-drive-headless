use crate::app_wiring::AppWiring;
use drive_api::app_error::Result;
use drive_api::domain_model::TrashedItemKind;
use std::path::Path;

pub async fn cmd_status(wiring: &AppWiring, credentials_file: Option<&Path>) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;
    let status = services
        .drive_service
        .status(&creds, client.as_ref())
        .await?;
    println!("Account:     {}", status.credentials.user.email);
    println!("User UUID:   {}", status.credentials.user.uuid);
    println!("Root Folder: {}", status.credentials.user.root_folder_id);
    println!("Bucket:      {}", status.credentials.user.bucket);
    println!("Token:       {:?}", status.token_status);
    println!(
        "Storage:     {:.2} GiB / {:.2} GiB (Drive: {:.2} GiB, Backup: {:.2} GiB)",
        status.usage.total as f64 / 1073741824.0,
        status.limit.max_space_bytes as f64 / 1073741824.0,
        status.usage.drive as f64 / 1073741824.0,
        status.usage.backup as f64 / 1073741824.0,
    );
    Ok(())
}

pub async fn cmd_sync(
    wiring: &AppWiring,
    workspace: Option<&str>,
    backups: bool,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;
    let (summary, backup_summaries) = services
        .drive_service
        .sync(&creds, client.as_ref(), workspace, backups)
        .await?;
    println!(
        "Synced scope '{}': {} folders, {} files",
        summary.scope, summary.stats.folders_synced, summary.stats.files_synced
    );
    for b in backup_summaries {
        println!(
            "Synced backup device '{}' ({}): {} folders, {} files",
            b.device_name, b.device_uuid, b.stats.folders_synced, b.stats.files_synced
        );
    }
    Ok(())
}

pub async fn cmd_ls(
    wiring: &AppWiring,
    path: &str,
    workspace: Option<&str>,
    no_sync: bool,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;
    let listing = services
        .drive_service
        .ls(&creds, client.as_ref(), path, workspace, no_sync)
        .await?;
    for f in listing.folders {
        println!("DIR  {:>12}  {}/", "-", f.plain_name);
    }
    for f in listing.files {
        println!("FILE {:>12}  {}", f.size, f.full_name());
    }
    Ok(())
}

pub async fn cmd_get(
    wiring: &AppWiring,
    remote_path: &str,
    local_path: Option<&Path>,
    workspace: Option<&str>,
    no_sync: bool,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;
    let res = services
        .drive_service
        .get(
            &creds,
            client.as_ref(),
            remote_path,
            local_path,
            workspace,
            no_sync,
        )
        .await?;
    println!("Downloaded {} bytes -> {}", res.bytes, res.dest.display());
    Ok(())
}

pub async fn cmd_put(
    wiring: &AppWiring,
    local_path: &Path,
    remote_path: &str,
    workspace: Option<&str>,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;
    let res = services
        .drive_service
        .put(&creds, client.as_ref(), local_path, remote_path, workspace)
        .await?;
    let verb = if res.updated { "Updated" } else { "Uploaded" };
    println!(
        "{verb} {} ({} bytes, uuid={})",
        res.remote_path, res.size, res.uuid
    );
    Ok(())
}

pub async fn cmd_mkdir(
    wiring: &AppWiring,
    remote_path: &str,
    workspace: Option<&str>,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;
    let uuid = services
        .drive_service
        .mkdir(&creds, client.as_ref(), remote_path, workspace)
        .await?;
    println!("Created folder {} (uuid={})", remote_path, uuid);
    Ok(())
}

pub async fn cmd_rm(
    wiring: &AppWiring,
    remote_path: &str,
    workspace: Option<&str>,
    credentials_file: Option<&Path>,
) -> Result<()> {
    let (creds, client) = wiring
        .auth_service
        .load_authenticated_session(credentials_file)
        .await?;
    let services = wiring.open_drive_services().await?;
    let kind = services
        .drive_service
        .rm(&creds, client.as_ref(), remote_path, workspace)
        .await?;
    let kind_str = match kind {
        TrashedItemKind::File => "file",
        TrashedItemKind::Folder => "folder",
    };
    println!("Moved {kind_str} {} to Trash", remote_path);
    Ok(())
}
