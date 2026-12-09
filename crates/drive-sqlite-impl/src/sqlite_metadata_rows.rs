use drive_api::domain_model::{FileRecord, FolderRecord};
use sqlx::FromRow;

#[derive(Debug, Clone, FromRow)]
pub struct FolderRow {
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

impl From<FolderRow> for FolderRecord {
    fn from(r: FolderRow) -> Self {
        Self {
            scope: r.scope,
            uuid: r.uuid,
            parent_uuid: r.parent_uuid,
            bucket: r.bucket,
            plain_name: r.plain_name,
            folder_type: r.folder_type,
            status: r.status,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct FileRow {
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

impl From<FileRow> for FileRecord {
    fn from(r: FileRow) -> Self {
        Self {
            scope: r.scope,
            uuid: r.uuid,
            file_id: r.file_id,
            folder_uuid: r.folder_uuid,
            bucket: r.bucket,
            plain_name: r.plain_name,
            ext: r.ext,
            size: r.size,
            status: r.status,
            modification_time: r.modification_time,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}
