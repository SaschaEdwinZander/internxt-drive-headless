use crate::db_err;
use drive_api::app_error::Result;
use sqlx::SqlitePool;

pub async fn migrate(pool: &SqlitePool) -> Result<()> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS drive_folder (
            scope TEXT NOT NULL DEFAULT 'personal',
            uuid TEXT NOT NULL,
            parent_uuid TEXT,
            bucket TEXT,
            plain_name TEXT NOT NULL,
            folder_type TEXT NOT NULL DEFAULT 'folder',
            status TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (scope, uuid)
        );
        CREATE TABLE IF NOT EXISTS drive_index_identity (
            singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
            user_id TEXT NOT NULL,
            personal_root_uuid TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_drive_folder_parent
            ON drive_folder (scope, parent_uuid, status, plain_name);

        CREATE TABLE IF NOT EXISTS drive_file (
            scope TEXT NOT NULL DEFAULT 'personal',
            uuid TEXT NOT NULL,
            file_id TEXT NOT NULL DEFAULT '',
            folder_uuid TEXT NOT NULL,
            bucket TEXT NOT NULL,
            plain_name TEXT NOT NULL,
            ext TEXT NOT NULL DEFAULT '',
            size INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL,
            modification_time TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (scope, uuid)
        );
        CREATE INDEX IF NOT EXISTS idx_drive_file_folder
            ON drive_file (scope, folder_uuid, status, plain_name);
        "#,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}
