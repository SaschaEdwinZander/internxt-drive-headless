use crate::api_dto::{DriveItemStatus, GetUserLimitDto, GetUserUsageDto};
use crate::drive_client::DriveClient;
use crate::jwt_token::TokenStatus;
use crate::storage_bridge::StorageBridge;
use crate::stored_credentials::StoredCredentials;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

pub const SCOPE_PERSONAL: &str = "personal";

pub fn workspace_scope(workspace_id: &str) -> String {
    format!("workspace:{workspace_id}")
}

pub fn backup_scope(device_uuid: &str) -> String {
    format!("backup:{device_uuid}")
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct FolderRecord {
    pub scope: String,
    pub uuid: String,
    pub parent_uuid: Option<String>,
    pub bucket: Option<String>,
    pub plain_name: String,
    pub folder_type: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct FileRecord {
    pub scope: String,
    pub uuid: String,
    pub file_id: String,
    pub folder_uuid: String,
    pub bucket: String,
    pub plain_name: String,
    pub ext: String,
    pub size: i64,
    pub status: String,
    pub modification_time: String,
    pub created_at: String,
    pub updated_at: String,
}

impl FileRecord {
    pub fn full_name(&self) -> String {
        if self.ext.is_empty() {
            self.plain_name.clone()
        } else {
            format!("{}.{}", self.plain_name, self.ext)
        }
    }
}

pub fn split_filename(filename: &str) -> (String, String) {
    if let Some(dot_idx) = filename.rfind('.') {
        // Node's path.posix.parse(".gitignore") keeps name = ".gitignore", ext = ""
        if dot_idx == 0 {
            return (filename.to_string(), String::new());
        }
        let stem = &filename[..dot_idx];
        let ext = &filename[dot_idx + 1..];
        (stem.to_string(), ext.to_string())
    } else {
        (filename.to_string(), String::new())
    }
}

pub fn status_to_str(status: DriveItemStatus) -> &'static str {
    match status {
        DriveItemStatus::Exists => "EXISTS",
        DriveItemStatus::Trashed => "TRASHED",
        DriveItemStatus::Deleted => "DELETED",
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SyncStats {
    pub folders_synced: usize,
    pub files_synced: usize,
}

#[derive(Debug, Clone)]
pub struct BridgeCredentials {
    pub bridge_user: String,
    pub bridge_pass: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DownloadShard {
    pub index: usize,
    #[serde(default)]
    pub size: u64,
    pub hash: String,
    pub url: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct DownloadLinksResponse {
    pub bucket: String,
    pub index: String,
    pub size: u64,
    pub version: Option<u32>,
    #[serde(default)]
    pub shards: Vec<DownloadShard>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LegacyMirror {
    pub index: usize,
    pub size: u64,
    pub hash: String,
    #[serde(default)]
    pub parity: bool,
    pub url: String,
}

#[derive(Clone)]
pub struct ScopeTarget {
    pub scope: String,
    pub root_uuid: String,
    pub bucket: String,
    pub workspace_id: Option<String>,
    pub drive_client: Arc<dyn DriveClient>,
    pub bridge_client: Arc<dyn StorageBridge>,
    pub bridge_creds: BridgeCredentials,
    pub mnemonic: String,
    pub read_only: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct StagedSnapshot {
    pub session_id: u64,
    pub scope: String,
    pub folder_uuid: String,
    pub file_name: String,
    pub existing_uuid: Option<String>,
    pub size: u64,
    pub mtime: SystemTime,
    pub dirty: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StagingStats {
    pub active_sessions: usize,
    pub staged_bytes: u64,
    pub max_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct VirtualMountSubdir {
    pub name: String,
    pub scope: String,
    pub root_uuid: String,
}

#[derive(Debug, Clone)]
pub struct AccountStatus {
    pub credentials: StoredCredentials,
    pub token_status: TokenStatus,
    pub usage: GetUserUsageDto,
    pub limit: GetUserLimitDto,
}

#[derive(Debug, Clone)]
pub struct SyncSummary {
    pub scope: String,
    pub stats: SyncStats,
}

#[derive(Debug, Clone)]
pub struct BackupSyncSummary {
    pub device_name: String,
    pub device_uuid: String,
    pub stats: SyncStats,
}

#[derive(Debug, Clone)]
pub struct DirListing {
    pub folders: Vec<FolderRecord>,
    pub files: Vec<FileRecord>,
}

#[derive(Debug, Clone)]
pub struct SearchResults {
    pub folders: Vec<FolderRecord>,
    pub files: Vec<FileRecord>,
}

#[derive(Debug, Clone)]
pub struct ReadBytesResult {
    pub data: Vec<u8>,
    pub total_size: u64,
    pub offset: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct DownloadResult {
    pub bytes: u64,
    pub dest: PathBuf,
}

#[derive(Debug, Clone)]
pub struct UploadResult {
    pub remote_path: String,
    pub size: u64,
    pub uuid: String,
    pub updated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashedItemKind {
    File,
    Folder,
}

#[derive(Debug, Clone)]
pub struct TrashedItems {
    pub folders: Vec<FolderRecord>,
    pub files: Vec<FileRecord>,
}

#[derive(Debug, Clone)]
pub enum RestoreOutcome {
    RestoredFile { dest: PathBuf },
    RestoredFolder { files: usize, dest: PathBuf },
}

#[derive(Clone)]
pub struct MountContext {
    pub primary_scope: String,
    pub primary_root_uuid: String,
    pub show_virtual_dirs: bool,
    pub targets: Vec<ScopeTarget>,
    pub workspace_subdirs: Vec<VirtualMountSubdir>,
    pub backup_subdirs: Vec<VirtualMountSubdir>,
    pub initial_workspace_name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_filenames_like_posix_parse() {
        assert_eq!(split_filename("hello.txt"), ("hello".into(), "txt".into()));
        assert_eq!(
            split_filename("archive.tar.gz"),
            ("archive.tar".into(), "gz".into())
        );
        assert_eq!(split_filename("README"), ("README".into(), "".into()));
        assert_eq!(
            split_filename(".gitignore"),
            (".gitignore".into(), "".into())
        );
    }

    #[test]
    fn formats_scopes_statuses_and_file_names() {
        assert_eq!(workspace_scope("ws1"), "workspace:ws1");
        assert_eq!(backup_scope("dev1"), "backup:dev1");
        assert_eq!(status_to_str(DriveItemStatus::Exists), "EXISTS");
        assert_eq!(status_to_str(DriveItemStatus::Trashed), "TRASHED");
        assert_eq!(status_to_str(DriveItemStatus::Deleted), "DELETED");

        let mut rec = FileRecord {
            scope: SCOPE_PERSONAL.into(),
            uuid: "u".into(),
            file_id: "f".into(),
            folder_uuid: "p".into(),
            bucket: "b".into(),
            plain_name: "readme".into(),
            ext: String::new(),
            size: 0,
            status: "EXISTS".into(),
            modification_time: "".into(),
            created_at: "".into(),
            updated_at: "".into(),
        };
        assert_eq!(rec.full_name(), "readme");
        rec.ext = "md".into();
        assert_eq!(rec.full_name(), "readme.md");
    }
}
