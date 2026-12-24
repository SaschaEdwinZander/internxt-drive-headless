use dav_server::davpath::DavPath;
use dav_server::fs::{FsError, FsResult};
use drive_api::app_error::AppError;

pub(crate) fn fs_error(error: AppError) -> FsError {
    match error {
        AppError::NotFound(_) | AppError::Api { status: 404, .. } => FsError::NotFound,
        AppError::InvalidPath(_) | AppError::Api { status: 403, .. } => FsError::Forbidden,
        AppError::AlreadyExists(_)
        | AppError::Api {
            status: 409 | 412, ..
        } => FsError::Exists,
        AppError::Api {
            status: 402 | 413, ..
        } => FsError::TooLarge,
        AppError::Api { status: 507, .. } => FsError::InsufficientStorage,
        AppError::Io(e) if e.kind() == std::io::ErrorKind::StorageFull => {
            FsError::InsufficientStorage
        }
        _ => FsError::GeneralFailure,
    }
}

pub(crate) fn safe_name(name: &str) -> bool {
    // dav-server rejects `[a-zA-Z]:...` segments with ParseError::ForbiddenPath (HTTP 400).
    // Filtering them out avoids breaking directory listings and rclone syncs.
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
        && !matches!(name.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', ..])
}

pub(crate) fn relative_path(path: &DavPath) -> FsResult<&str> {
    let decoded = std::str::from_utf8(path.as_bytes()).map_err(|_| FsError::Forbidden)?;
    if decoded.is_empty() {
        return Ok("");
    }
    let relative = decoded.strip_prefix('/').ok_or(FsError::Forbidden)?;
    let relative = relative.strip_suffix('/').unwrap_or(relative);
    if !relative.is_empty() && !relative.split('/').all(safe_name) {
        return Err(FsError::Forbidden);
    }

    Ok(relative)
}

pub(crate) fn write_path(path: &DavPath) -> FsResult<&str> {
    let relative = relative_path(path)?;
    if relative.is_empty() {
        return Err(FsError::Forbidden);
    }
    Ok(relative)
}

pub(crate) fn transfer_paths<'a>(
    from: &'a DavPath,
    to: &'a DavPath,
) -> FsResult<(&'a str, &'a str)> {
    let from = write_path(from)?;
    let to = write_path(to)?;
    if from == to || from.starts_with(&format!("{to}/")) || to.starts_with(&format!("{from}/")) {
        return Err(FsError::Forbidden);
    }
    Ok((from, to))
}
