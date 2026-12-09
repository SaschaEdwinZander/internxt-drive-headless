use serde::{Deserialize, Deserializer, Serialize};

pub fn deserialize_string_or_u64<'de, D>(deserializer: D) -> std::result::Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Val {
        Num(u64),
        Str(String),
    }

    match Option::<Val>::deserialize(deserializer)? {
        Some(Val::Num(n)) => Ok(n),
        Some(Val::Str(s)) => Ok(s.parse::<u64>().unwrap_or(0)),
        None => Ok(0),
    }
}

pub fn deserialize_null_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

pub fn deserialize_user_id<'de, D>(deserializer: D) -> std::result::Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Val {
        Num(i64),
        Str(String),
    }

    match Option::<Val>::deserialize(deserializer)? {
        Some(Val::Num(n)) => Ok(n),
        Some(Val::Str(s)) => Ok(s.parse::<i64>().unwrap_or(0)),
        None => Ok(0),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub email: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    pub has_keys: Option<bool>,
    pub s_key: String,
    pub tfa: Option<bool>,
    pub has_kyber_keys: Option<bool>,
    pub has_ecc_keys: Option<bool>,
    pub use_opaque_login: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginAccessRequest {
    pub email: String,
    pub password: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tfa: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EccKeysDto {
    pub public_key: Option<String>,
    pub private_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserKeysDto {
    pub ecc: Option<EccKeysDto>,
    pub kyber: Option<EccKeysDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserDto {
    pub email: String,
    pub user_id: String,
    pub mnemonic: String,
    pub root_folder_id: String,
    pub name: Option<String>,
    pub lastname: Option<String>,
    pub uuid: String,
    pub username: Option<String>,
    pub bridge_user: String,
    pub bucket: String,
    pub backups_bucket: Option<String>,
    pub keys: Option<UserKeysDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginAccessResponse {
    pub user: UserDto,
    pub token: Option<String>,
    pub new_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshTokenResponse {
    pub token: Option<String>,
    pub new_token: String,
    pub user: UserDto,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DriveItemStatus {
    #[default]
    Exists,
    Trashed,
    Deleted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSyncDto {
    pub uuid: String,
    pub file_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub r#type: String,
    #[serde(default, deserialize_with = "deserialize_string_or_u64")]
    pub size: u64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bucket: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub folder_uuid: String,
    #[serde(default, deserialize_with = "deserialize_user_id")]
    pub user_id: i64,
    pub modification_time: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub updated_at: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub plain_name: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub status: DriveItemStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFilesSyncResponseDto {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub files: Vec<FileSyncDto>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSyncDto {
    pub uuid: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub r#type: String,
    pub parent_uuid: Option<String>,
    pub bucket: Option<String>,
    #[serde(default, deserialize_with = "deserialize_user_id")]
    pub user_id: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub updated_at: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub plain_name: String,
    pub status: Option<DriveItemStatus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub removed: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub deleted: bool,
}

impl FolderSyncDto {
    pub fn resolved_status(&self) -> DriveItemStatus {
        if let Some(s) = self.status {
            return s;
        }
        if self.removed {
            return DriveItemStatus::Trashed;
        }
        if self.deleted {
            return DriveItemStatus::Deleted;
        }
        DriveItemStatus::Exists
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFoldersSyncResponseDto {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub folders: Vec<FolderSyncDto>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFileDto {
    pub bucket: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    pub encrypt_version: String,
    pub folder_uuid: String,
    pub size: u64,
    pub plain_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modification_time: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideFileDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modification_time: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveItemDto {
    pub destination_folder: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameFileDto {
    pub plain_name: String,
    pub r#type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameFolderDto {
    pub plain_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFolderDto {
    pub parent_folder_uuid: String,
    pub plain_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetFileLimitsDto {
    pub max_upload_file_size: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub photos_access: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetUserUsageDto {
    #[serde(default, deserialize_with = "deserialize_string_or_u64")]
    pub drive: u64,
    #[serde(default, deserialize_with = "deserialize_string_or_u64")]
    pub backup: u64,
    #[serde(default, deserialize_with = "deserialize_string_or_u64")]
    pub mail: u64,
    #[serde(default, deserialize_with = "deserialize_string_or_u64")]
    pub total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetUserLimitDto {
    #[serde(default, deserialize_with = "deserialize_string_or_u64")]
    pub max_space_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashItemRef {
    pub r#type: String,
    pub uuid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveItemsToTrashDto {
    pub items: Vec<TrashItemRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteTrashItemRef {
    pub id: Option<String>,
    pub uuid: String,
    pub r#type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteTrashItemsDto {
    pub items: Vec<DeleteTrashItemRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceAttributesDto {
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    pub root_folder_id: Option<String>,
    pub setup_completed: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceUserDto {
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub key: String,
    pub workspace_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub root_folder_id: String,
    pub space_limit: Option<u64>,
    pub drive_usage: Option<u64>,
    pub deactivated: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDto {
    pub workspace_user: WorkspaceUserDto,
    pub workspace: WorkspaceAttributesDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetAvailableWorkspacesResponseDto {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub available_workspaces: Vec<WorkspaceDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceCredentialsDetailsDto {
    pub network_pass: String,
    pub network_user: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceCredentialsDto {
    pub workspace_id: String,
    pub bucket: String,
    pub workspace_user_id: String,
    pub email: String,
    pub credentials: WorkspaceCredentialsDetailsDto,
    pub token_header: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAsFolderDto {
    pub uuid: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub plain_name: String,
    pub parent_uuid: Option<String>,
    pub bucket: Option<String>,
    pub has_backups: Option<bool>,
    pub last_backup_at: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub updated_at: String,
    pub status: Option<DriveItemStatus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub removed: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub deleted: bool,
}

impl DeviceAsFolderDto {
    pub fn is_active(&self) -> bool {
        !self.removed
            && !self.deleted
            && self.status.unwrap_or(DriveItemStatus::Exists) == DriveItemStatus::Exists
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDto {
    pub id: i64,
    pub platform: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub key: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hostname: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub folder_uuid: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub created_at: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub updated_at: String,
    pub folder: Option<DeviceAsFolderDto>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_flexible_numbers_and_resolves_status() {
        #[derive(Deserialize)]
        struct TestNums {
            #[serde(default, deserialize_with = "deserialize_string_or_u64")]
            size: u64,
            #[serde(default, deserialize_with = "deserialize_user_id")]
            user_id: i64,
        }

        let a: TestNums = serde_json::from_str(r#"{"size":"4096","user_id":"123"}"#).unwrap();
        assert_eq!(a.size, 4096);
        assert_eq!(a.user_id, 123);

        let b: TestNums = serde_json::from_str(r#"{"size":512,"user_id":-7}"#).unwrap();
        assert_eq!(b.size, 512);
        assert_eq!(b.user_id, -7);

        let c: TestNums = serde_json::from_str(r#"{"size":null,"user_id":null}"#).unwrap();
        assert_eq!(c.size, 0);
        assert_eq!(c.user_id, 0);

        let mut folder = FolderSyncDto {
            uuid: "u".into(),
            r#type: "folder".into(),
            parent_uuid: None,
            bucket: None,
            user_id: 1,
            created_at: "".into(),
            updated_at: "".into(),
            plain_name: "F".into(),
            status: Some(DriveItemStatus::Deleted),
            removed: false,
            deleted: false,
        };
        assert_eq!(folder.resolved_status(), DriveItemStatus::Deleted);
        folder.status = None;
        assert_eq!(folder.resolved_status(), DriveItemStatus::Exists);
        folder.removed = true;
        assert_eq!(folder.resolved_status(), DriveItemStatus::Trashed);
        folder.removed = false;
        folder.deleted = true;
        assert_eq!(folder.resolved_status(), DriveItemStatus::Deleted);

        let mut dev = DeviceAsFolderDto {
            uuid: "d".into(),
            plain_name: "mac".into(),
            parent_uuid: None,
            bucket: None,
            has_backups: Some(true),
            last_backup_at: None,
            created_at: "".into(),
            updated_at: "".into(),
            status: None,
            removed: false,
            deleted: false,
        };
        assert!(dev.is_active());
        dev.removed = true;
        assert!(!dev.is_active());
    }

    #[test]
    fn deserializes_sync_responses_with_null_fields() {
        let files_json = r#"{
            "files": [
                {
                    "uuid": "c954fdc8-3fa4-409a-8eaf-308a26bf378d",
                    "fileId": "675c7bfc4728830008d43b4e",
                    "name": "encrypted",
                    "type": "docx",
                    "size": "7122",
                    "bucket": "f9599002042baac3caf67e90",
                    "folderId": 87192142,
                    "folder": null,
                    "folderUuid": "fbe9f3d5-b389-4512-9fec-5b6c6fed3e54",
                    "encryptVersion": "03-aes",
                    "userId": 1184684,
                    "creationTime": "2024-12-13T18:25:00.000Z",
                    "modificationTime": "2024-12-13T18:25:00.000Z",
                    "createdAt": "2024-12-13T18:25:00.403Z",
                    "updatedAt": "2024-12-13T18:25:00.403Z",
                    "plainName": "report",
                    "status": "EXISTS"
                },
                {
                    "uuid": "file-no-ext",
                    "fileId": null,
                    "type": null,
                    "size": null,
                    "bucket": null,
                    "folderUuid": null,
                    "userId": null,
                    "modificationTime": null,
                    "createdAt": null,
                    "updatedAt": null,
                    "plainName": null,
                    "status": null
                }
            ],
            "nextCursor": null
        }"#;
        let files_resp: GetFilesSyncResponseDto = serde_json::from_str(files_json).unwrap();
        assert_eq!(files_resp.files.len(), 2);
        assert_eq!(files_resp.files[0].r#type, "docx");
        assert_eq!(files_resp.files[0].size, 7122);
        assert_eq!(files_resp.files[1].r#type, "");
        assert_eq!(files_resp.files[1].size, 0);
        assert_eq!(files_resp.files[1].bucket, "");
        assert_eq!(files_resp.files[1].plain_name, "");
        assert_eq!(files_resp.files[1].status, DriveItemStatus::Exists);

        let folders_json = r#"{
            "folders": [
                {
                    "uuid": "fld-1",
                    "type": null,
                    "parentUuid": null,
                    "bucket": null,
                    "userId": null,
                    "createdAt": null,
                    "updatedAt": null,
                    "plainName": null,
                    "status": null,
                    "removed": null,
                    "deleted": null
                }
            ],
            "nextCursor": null
        }"#;
        let folders_resp: GetFoldersSyncResponseDto = serde_json::from_str(folders_json).unwrap();
        assert_eq!(folders_resp.folders.len(), 1);
        assert_eq!(folders_resp.folders[0].r#type, "");
        assert_eq!(folders_resp.folders[0].plain_name, "");
        assert_eq!(
            folders_resp.folders[0].resolved_status(),
            DriveItemStatus::Exists
        );
    }
}
