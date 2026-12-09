use crate::app_error::{AppError, Result};
use crate::domain_model::FolderRecord;
use crate::metadata_repository::MetadataRepository;

pub async fn resolve_folder_path(
    repo: &dyn MetadataRepository,
    scope: &str,
    root_uuid: &str,
    remote_path: &str,
) -> Result<FolderRecord> {
    let trimmed = remote_path.trim_matches('/');
    if trimmed.is_empty() {
        return repo
            .get_folder(scope, root_uuid)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Root folder {root_uuid} missing")));
    }

    let mut current = repo
        .get_folder(scope, root_uuid)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Root folder {root_uuid} missing")))?;

    for segment in trimmed.split('/').filter(|s| !s.is_empty()) {
        current = repo
            .find_child_folder(scope, &current.uuid, segment)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Folder not found: {remote_path}")))?;
    }
    Ok(current)
}

pub async fn resolve_parent_and_name(
    repo: &dyn MetadataRepository,
    scope: &str,
    root_uuid: &str,
    remote_path: &str,
) -> Result<(FolderRecord, String)> {
    let trimmed = remote_path.trim_matches('/');
    if trimmed.is_empty() {
        return Err(AppError::InvalidPath("Path cannot be root".into()));
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    let name = parts
        .last()
        .ok_or_else(|| AppError::InvalidPath(remote_path.to_string()))?
        .to_string();
    let parent_path = parts[..parts.len() - 1].join("/");
    let parent = resolve_folder_path(repo, scope, root_uuid, &parent_path).await?;
    Ok((parent, name))
}
