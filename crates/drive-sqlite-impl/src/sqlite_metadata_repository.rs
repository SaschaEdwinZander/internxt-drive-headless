use crate::sqlite_metadata_rows::{FileRow, FolderRow};
use async_trait::async_trait;
use drive_api::api_dto::{FileSyncDto, FolderSyncDto};
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::{FileRecord, FolderRecord, split_filename, status_to_str};
use drive_api::metadata_repository::MetadataRepository;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

pub(crate) fn db_err(e: sqlx::Error) -> AppError {
    AppError::Db(e.to_string())
}

fn escape_like(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 4);
    out.push('%');
    for ch in query.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('%');
    out
}

#[derive(Clone)]
pub struct MetadataRepositoryImpl {
    pool: SqlitePool,
}

impl MetadataRepositoryImpl {
    pub async fn open(db_path: &Path) -> Result<Self> {
        let url = format!("sqlite://{}", db_path.display());
        let opts = SqliteConnectOptions::from_str(&url)
            .map_err(db_err)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(30));

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await
            .map_err(db_err)?;

        crate::sqlite_schema_migrations::migrate(&pool).await?;
        Ok(Self { pool })
    }

    pub async fn open_in_memory() -> Result<Self> {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:").map_err(db_err)?;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .map_err(db_err)?;
        crate::sqlite_schema_migrations::migrate(&pool).await?;
        Ok(Self { pool })
    }
}

#[async_trait]
impl MetadataRepository for MetadataRepositoryImpl {
    async fn bind_account(&self, user_id: &str, personal_root_uuid: &str) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let inserted = sqlx::query(
            r#"
            INSERT INTO drive_index_identity (singleton, user_id, personal_root_uuid)
            VALUES (1, ?, ?)
            ON CONFLICT(singleton) DO NOTHING
            "#,
        )
        .bind(user_id)
        .bind(personal_root_uuid)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?
        .rows_affected()
            == 1;

        if inserted {
            let record_count: i64 = sqlx::query_scalar(
                "SELECT (SELECT COUNT(*) FROM drive_folder) + (SELECT COUNT(*) FROM drive_file)",
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
            if record_count > 0 {
                let existing_root: Option<String> = sqlx::query_scalar(
                    "SELECT uuid FROM drive_folder WHERE scope = 'personal' AND parent_uuid IS NULL LIMIT 1",
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
                if existing_root.as_deref() != Some(personal_root_uuid) {
                    return Err(AppError::Auth(
                        "Metadata index contains unbound data that cannot be verified for this account".into(),
                    ));
                }
            }
        }

        let bound_user_id: String =
            sqlx::query_scalar("SELECT user_id FROM drive_index_identity WHERE singleton = 1")
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?;
        if bound_user_id != user_id {
            return Err(AppError::Auth(
                "Metadata index is already bound to a different account".into(),
            ));
        }

        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn seed_root(&self, scope: &str, root_uuid: &str, name: &str) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        sqlx::query(
            r#"
            INSERT INTO drive_folder (scope, uuid, parent_uuid, bucket, plain_name, folder_type, status, created_at, updated_at)
            VALUES (?, ?, NULL, NULL, ?, 'folder', 'EXISTS', ?, ?)
            ON CONFLICT(scope, uuid) DO NOTHING
            "#,
        )
        .bind(scope)
        .bind(root_uuid)
        .bind(name)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn upsert_folders(&self, scope: &str, items: &[FolderSyncDto]) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        for f in items {
            let status = status_to_str(f.resolved_status());
            sqlx::query(
                r#"
                INSERT INTO drive_folder (scope, uuid, parent_uuid, bucket, plain_name, folder_type, status, created_at, updated_at)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(scope, uuid) DO UPDATE SET
                    parent_uuid = excluded.parent_uuid,
                    bucket = excluded.bucket,
                    plain_name = excluded.plain_name,
                    folder_type = excluded.folder_type,
                    status = excluded.status,
                    updated_at = excluded.updated_at
                WHERE julianday(excluded.updated_at) IS NULL
                   OR julianday(drive_folder.updated_at) IS NULL
                   OR julianday(excluded.updated_at) >= julianday(drive_folder.updated_at)
                "#,
            )
            .bind(scope)
            .bind(&f.uuid)
            .bind(&f.parent_uuid)
            .bind(&f.bucket)
            .bind(&f.plain_name)
            .bind(&f.r#type)
            .bind(status)
            .bind(&f.created_at)
            .bind(&f.updated_at)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn upsert_files(&self, scope: &str, items: &[FileSyncDto]) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        for f in items {
            let status = status_to_str(f.status);
            let mtime = f.modification_time.as_deref().unwrap_or(&f.updated_at);
            sqlx::query(
                r#"
                INSERT INTO drive_file (scope, uuid, file_id, folder_uuid, bucket, plain_name, ext, size, status, modification_time, created_at, updated_at)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(scope, uuid) DO UPDATE SET
                    file_id = excluded.file_id,
                    folder_uuid = excluded.folder_uuid,
                    bucket = excluded.bucket,
                    plain_name = excluded.plain_name,
                    ext = excluded.ext,
                    size = excluded.size,
                    status = excluded.status,
                    modification_time = excluded.modification_time,
                    updated_at = excluded.updated_at
                WHERE julianday(excluded.updated_at) IS NULL
                   OR julianday(drive_file.updated_at) IS NULL
                   OR julianday(excluded.updated_at) >= julianday(drive_file.updated_at)
                "#,
            )
            .bind(scope)
            .bind(&f.uuid)
            .bind(f.file_id.as_deref().unwrap_or(""))
            .bind(&f.folder_uuid)
            .bind(&f.bucket)
            .bind(&f.plain_name)
            .bind(&f.r#type)
            .bind(f.size as i64)
            .bind(status)
            .bind(mtime)
            .bind(&f.created_at)
            .bind(&f.updated_at)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    async fn get_last_folder_updated_at(&self, scope: &str) -> Result<Option<String>> {
        let row = sqlx::query(
            "SELECT MAX(updated_at) as max_u FROM drive_folder WHERE scope = ? AND parent_uuid IS NOT NULL",
        )
        .bind(scope)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        row.try_get::<Option<String>, _>("max_u").map_err(db_err)
    }

    async fn get_last_file_updated_at(&self, scope: &str) -> Result<Option<String>> {
        let row = sqlx::query("SELECT MAX(updated_at) as max_u FROM drive_file WHERE scope = ?")
            .bind(scope)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
        row.try_get::<Option<String>, _>("max_u").map_err(db_err)
    }

    async fn list_child_folders(
        &self,
        scope: &str,
        parent_uuid: &str,
    ) -> Result<Vec<FolderRecord>> {
        let rows = sqlx::query_as::<_, FolderRow>(
            r#"
            SELECT scope, uuid, parent_uuid, bucket, plain_name, folder_type, status, created_at, updated_at
            FROM drive_folder
            WHERE scope = ? AND parent_uuid = ? AND status = 'EXISTS'
            ORDER BY plain_name ASC
            "#,
        )
        .bind(scope)
        .bind(parent_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn list_child_files(&self, scope: &str, folder_uuid: &str) -> Result<Vec<FileRecord>> {
        let rows = sqlx::query_as::<_, FileRow>(
            r#"
            SELECT scope, uuid, file_id, folder_uuid, bucket, plain_name, ext, size, status, modification_time, created_at, updated_at
            FROM drive_file
            WHERE scope = ? AND folder_uuid = ? AND status = 'EXISTS'
            ORDER BY plain_name ASC, ext ASC
            "#,
        )
        .bind(scope)
        .bind(folder_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn list_trashed_folders(&self, scope: &str) -> Result<Vec<FolderRecord>> {
        let rows = sqlx::query_as::<_, FolderRow>(
            r#"
            SELECT scope, uuid, parent_uuid, bucket, plain_name, folder_type, status, created_at, updated_at
            FROM drive_folder
            WHERE scope = ? AND status = 'TRASHED'
            ORDER BY updated_at DESC
            "#,
        )
        .bind(scope)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn list_trashed_files(&self, scope: &str) -> Result<Vec<FileRecord>> {
        let rows = sqlx::query_as::<_, FileRow>(
            r#"
            SELECT scope, uuid, file_id, folder_uuid, bucket, plain_name, ext, size, status, modification_time, created_at, updated_at
            FROM drive_file
            WHERE scope = ? AND status = 'TRASHED'
            ORDER BY updated_at DESC
            "#,
        )
        .bind(scope)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn get_folder(&self, scope: &str, uuid: &str) -> Result<Option<FolderRecord>> {
        let row = sqlx::query_as::<_, FolderRow>(
            r#"
            SELECT scope, uuid, parent_uuid, bucket, plain_name, folder_type, status, created_at, updated_at
            FROM drive_folder
            WHERE scope = ? AND uuid = ?
            "#,
        )
        .bind(scope)
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(Into::into))
    }

    async fn get_file(&self, scope: &str, uuid: &str) -> Result<Option<FileRecord>> {
        let row = sqlx::query_as::<_, FileRow>(
            r#"
            SELECT scope, uuid, file_id, folder_uuid, bucket, plain_name, ext, size, status, modification_time, created_at, updated_at
            FROM drive_file
            WHERE scope = ? AND uuid = ?
            "#,
        )
        .bind(scope)
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(Into::into))
    }

    async fn find_child_folder(
        &self,
        scope: &str,
        parent_uuid: &str,
        name: &str,
    ) -> Result<Option<FolderRecord>> {
        let row = sqlx::query_as::<_, FolderRow>(
            r#"
            SELECT scope, uuid, parent_uuid, bucket, plain_name, folder_type, status, created_at, updated_at
            FROM drive_folder
            WHERE scope = ? AND parent_uuid = ? AND plain_name = ? AND status = 'EXISTS'
            LIMIT 1
            "#,
        )
        .bind(scope)
        .bind(parent_uuid)
        .bind(name)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(Into::into))
    }

    async fn find_child_file(
        &self,
        scope: &str,
        folder_uuid: &str,
        full_name: &str,
    ) -> Result<Option<FileRecord>> {
        let (stem, ext) = split_filename(full_name);
        let row = sqlx::query_as::<_, FileRow>(
            r#"
            SELECT scope, uuid, file_id, folder_uuid, bucket, plain_name, ext, size, status, modification_time, created_at, updated_at
            FROM drive_file
            WHERE scope = ? AND folder_uuid = ? AND plain_name = ? AND ext = ? AND status = 'EXISTS'
            LIMIT 1
            "#,
        )
        .bind(scope)
        .bind(folder_uuid)
        .bind(stem)
        .bind(ext)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(row.map(Into::into))
    }

    async fn mark_folder_status(&self, scope: &str, uuid: &str, status: &str) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        sqlx::query(
            "UPDATE drive_folder SET status = ?, updated_at = ? WHERE scope = ? AND uuid = ?",
        )
        .bind(status)
        .bind(now)
        .bind(scope)
        .bind(uuid)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn mark_file_status(&self, scope: &str, uuid: &str, status: &str) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        sqlx::query(
            "UPDATE drive_file SET status = ?, updated_at = ? WHERE scope = ? AND uuid = ?",
        )
        .bind(status)
        .bind(now)
        .bind(scope)
        .bind(uuid)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn clear_trashed_items(&self, scope: &str) -> Result<()> {
        sqlx::query(
            "UPDATE drive_file SET status = 'DELETED' WHERE scope = ? AND status = 'TRASHED'",
        )
        .bind(scope)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "UPDATE drive_folder SET status = 'DELETED' WHERE scope = ? AND status = 'TRASHED'",
        )
        .bind(scope)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn update_file_mtime(&self, scope: &str, uuid: &str, mtime_rfc3339: &str) -> Result<()> {
        sqlx::query("UPDATE drive_file SET modification_time = ? WHERE scope = ? AND uuid = ?")
            .bind(mtime_rfc3339)
            .bind(scope)
            .bind(uuid)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn update_file_folder(&self, scope: &str, uuid: &str, folder_uuid: &str) -> Result<()> {
        sqlx::query("UPDATE drive_file SET folder_uuid = ? WHERE scope = ? AND uuid = ?")
            .bind(folder_uuid)
            .bind(scope)
            .bind(uuid)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    async fn search_folders(
        &self,
        scope: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<FolderRecord>> {
        let pattern = escape_like(query);
        let limit_i64 = (limit.max(1) as i64).min(500);
        let rows = sqlx::query_as::<_, FolderRow>(
            r#"
            SELECT scope, uuid, parent_uuid, bucket, plain_name, folder_type, status, created_at, updated_at
            FROM drive_folder
            WHERE scope = ?
              AND status = 'EXISTS'
              AND parent_uuid IS NOT NULL
              AND plain_name LIKE ? ESCAPE '\' COLLATE NOCASE
            ORDER BY plain_name ASC
            LIMIT ?
            "#,
        )
        .bind(scope)
        .bind(pattern)
        .bind(limit_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    async fn search_files(
        &self,
        scope: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<FileRecord>> {
        let pattern = escape_like(query);
        let limit_i64 = (limit.max(1) as i64).min(500);
        let rows = sqlx::query_as::<_, FileRow>(
            r#"
            SELECT scope, uuid, file_id, folder_uuid, bucket, plain_name, ext, size, status, modification_time, created_at, updated_at
            FROM drive_file
            WHERE scope = ?
              AND status = 'EXISTS'
              AND (CASE WHEN ext = '' THEN plain_name ELSE plain_name || '.' || ext END) LIKE ? ESCAPE '\' COLLATE NOCASE
            ORDER BY plain_name ASC, ext ASC
            LIMIT ?
            "#,
        )
        .bind(scope)
        .bind(pattern)
        .bind(limit_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Into::into).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive_api::api_dto::DriveItemStatus;
    use drive_api::domain_model::SCOPE_PERSONAL;
    use drive_api::drive_path::resolve_parent_and_name;
    use tempfile::TempDir;

    #[tokio::test]
    async fn binds_index_to_account_and_rejects_another_account() {
        let temp = TempDir::new().unwrap();
        let repo = MetadataRepositoryImpl::open(&temp.path().join("drive.db"))
            .await
            .unwrap();

        repo.bind_account("user-a", "root-a").await.unwrap();
        repo.bind_account("user-a", "root-a").await.unwrap();
        assert!(repo.bind_account("user-b", "root-b").await.is_err());
    }

    #[tokio::test]
    async fn legacy_index_binding_requires_matching_personal_root() {
        let temp = TempDir::new().unwrap();
        let repo = MetadataRepositoryImpl::open(&temp.path().join("drive.db"))
            .await
            .unwrap();
        repo.seed_root(SCOPE_PERSONAL, "legacy-root", "Root")
            .await
            .unwrap();

        repo.bind_account("user-a", "legacy-root").await.unwrap();
        assert!(repo.bind_account("user-b", "other-root").await.is_err());

        let unverified = MetadataRepositoryImpl::open(&temp.path().join("other.db"))
            .await
            .unwrap();
        unverified
            .seed_root(SCOPE_PERSONAL, "legacy-root", "Root")
            .await
            .unwrap();
        assert!(
            unverified
                .bind_account("user-b", "other-root")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn concurrent_account_binding_has_a_single_winner() {
        let temp = TempDir::new().unwrap();
        let db_path = temp.path().join("drive.db");
        let first = MetadataRepositoryImpl::open(&db_path).await.unwrap();
        let second = MetadataRepositoryImpl::open(&db_path).await.unwrap();

        let (first_result, second_result) = tokio::join!(
            first.bind_account("user-a", "root-a"),
            second.bind_account("user-b", "root-b")
        );
        assert_ne!(first_result.is_ok(), second_result.is_ok());
    }

    #[tokio::test]
    async fn seeds_and_resolves_folders_and_files() {
        let repo = MetadataRepositoryImpl::open_in_memory().await.unwrap();
        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();

        repo.upsert_folders(
            SCOPE_PERSONAL,
            &[FolderSyncDto {
                uuid: "f-docs".into(),
                r#type: "folder".into(),
                parent_uuid: Some("root-1".into()),
                bucket: None,
                user_id: 1,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                plain_name: "Docs".into(),
                status: Some(DriveItemStatus::Exists),
                removed: false,
                deleted: false,
            }],
        )
        .await
        .unwrap();

        repo.upsert_files(
            SCOPE_PERSONAL,
            &[FileSyncDto {
                uuid: "file-1".into(),
                file_id: Some("bridge-id-1".into()),
                r#type: "txt".into(),
                size: 42,
                bucket: "b1".into(),
                folder_uuid: "f-docs".into(),
                user_id: 1,
                modification_time: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                updated_at: "2026-01-01T00:00:00Z".into(),
                plain_name: "notes".into(),
                status: DriveItemStatus::Exists,
            }],
        )
        .await
        .unwrap();

        let (parent, name) =
            resolve_parent_and_name(&repo, SCOPE_PERSONAL, "root-1", "/Docs/notes.txt")
                .await
                .unwrap();
        assert_eq!(parent.uuid, "f-docs");
        assert_eq!(name, "notes.txt");

        let file = repo
            .find_child_file(SCOPE_PERSONAL, &parent.uuid, &name)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(file.uuid, "file-1");
        assert_eq!(file.full_name(), "notes.txt");

        let found_folders = repo
            .search_folders(SCOPE_PERSONAL, "doc", 10)
            .await
            .unwrap();
        assert_eq!(found_folders.len(), 1);
        assert_eq!(found_folders[0].plain_name, "Docs");

        let found_files = repo
            .search_files(SCOPE_PERSONAL, "NOTES.TXT", 10)
            .await
            .unwrap();
        assert_eq!(found_files.len(), 1);
        assert_eq!(found_files[0].uuid, "file-1");
    }

    #[tokio::test]
    async fn covers_full_sqlite_repo_lifecycle_and_path_resolution() {
        use drive_api::drive_path::resolve_folder_path;

        let dir = std::env::temp_dir().join(format!(
            "drive-sqlite-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("drive.db");
        let repo = MetadataRepositoryImpl::open(&db_path).await.unwrap();

        assert!(
            repo.get_last_folder_updated_at(SCOPE_PERSONAL)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            repo.get_last_file_updated_at(SCOPE_PERSONAL)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_folder_path(&repo, SCOPE_PERSONAL, "root-1", "/")
                .await
                .is_err()
        );
        assert!(
            resolve_parent_and_name(&repo, SCOPE_PERSONAL, "root-1", "/")
                .await
                .is_err()
        );

        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();
        // Second seed_root is a no-op via ON CONFLICT DO NOTHING
        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();

        let root = resolve_folder_path(&repo, SCOPE_PERSONAL, "root-1", "/")
            .await
            .unwrap();
        assert_eq!(root.uuid, "root-1");
        assert!(
            resolve_folder_path(&repo, SCOPE_PERSONAL, "root-1", "/Missing")
                .await
                .is_err()
        );

        repo.upsert_folders(
            SCOPE_PERSONAL,
            &[
                FolderSyncDto {
                    uuid: "f-a".into(),
                    r#type: "folder".into(),
                    parent_uuid: Some("root-1".into()),
                    bucket: None,
                    user_id: 1,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-02T00:00:00Z".into(),
                    plain_name: "Alpha_100%".into(),
                    status: None,
                    removed: false,
                    deleted: false,
                },
                FolderSyncDto {
                    uuid: "f-trash".into(),
                    r#type: "folder".into(),
                    parent_uuid: Some("root-1".into()),
                    bucket: None,
                    user_id: 1,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-03T00:00:00Z".into(),
                    plain_name: "Old".into(),
                    status: Some(DriveItemStatus::Trashed),
                    removed: true,
                    deleted: false,
                },
            ],
        )
        .await
        .unwrap();

        repo.upsert_files(
            SCOPE_PERSONAL,
            &[
                FileSyncDto {
                    uuid: "file-a".into(),
                    file_id: Some("bid-a".into()),
                    r#type: "".into(),
                    size: 10,
                    bucket: "b".into(),
                    folder_uuid: "root-1".into(),
                    user_id: 1,
                    modification_time: None,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-04T00:00:00Z".into(),
                    plain_name: "README".into(),
                    status: DriveItemStatus::Exists,
                },
                FileSyncDto {
                    uuid: "file-t".into(),
                    file_id: Some("bid-t".into()),
                    r#type: "log".into(),
                    size: 5,
                    bucket: "b".into(),
                    folder_uuid: "root-1".into(),
                    user_id: 1,
                    modification_time: None,
                    created_at: "2026-01-01T00:00:00Z".into(),
                    updated_at: "2026-01-05T00:00:00Z".into(),
                    plain_name: "old".into(),
                    status: DriveItemStatus::Trashed,
                },
            ],
        )
        .await
        .unwrap();

        assert_eq!(
            repo.get_last_folder_updated_at(SCOPE_PERSONAL)
                .await
                .unwrap()
                .as_deref(),
            Some("2026-01-03T00:00:00Z")
        );
        assert_eq!(
            repo.get_last_file_updated_at(SCOPE_PERSONAL)
                .await
                .unwrap()
                .as_deref(),
            Some("2026-01-05T00:00:00Z")
        );

        assert_eq!(
            repo.list_child_folders(SCOPE_PERSONAL, "root-1")
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            repo.list_child_files(SCOPE_PERSONAL, "root-1")
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            repo.list_trashed_folders(SCOPE_PERSONAL)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            repo.list_trashed_files(SCOPE_PERSONAL).await.unwrap().len(),
            1
        );
        assert!(
            repo.get_file(SCOPE_PERSONAL, "file-a")
                .await
                .unwrap()
                .is_some()
        );

        // LIKE wildcard escaping test (% and _ must match literally)
        let esc = repo
            .search_folders(SCOPE_PERSONAL, "_100%", 10)
            .await
            .unwrap();
        assert_eq!(esc.len(), 1);
        assert!(
            repo.search_folders(SCOPE_PERSONAL, "Z%", 10)
                .await
                .unwrap()
                .is_empty()
        );

        // Move file to f-a, update mtime, mark statuses, and clear trash
        repo.update_file_folder(SCOPE_PERSONAL, "file-a", "f-a")
            .await
            .unwrap();
        repo.update_file_mtime(SCOPE_PERSONAL, "file-a", "2026-02-01T00:00:00Z")
            .await
            .unwrap();
        let moved = repo
            .get_file(SCOPE_PERSONAL, "file-a")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(moved.folder_uuid, "f-a");
        assert_eq!(moved.modification_time, "2026-02-01T00:00:00Z");

        repo.mark_file_status(SCOPE_PERSONAL, "file-a", "TRASHED")
            .await
            .unwrap();
        repo.mark_folder_status(SCOPE_PERSONAL, "f-a", "TRASHED")
            .await
            .unwrap();
        repo.clear_trashed_items(SCOPE_PERSONAL).await.unwrap();
        assert!(
            repo.list_trashed_folders(SCOPE_PERSONAL)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            repo.list_trashed_files(SCOPE_PERSONAL)
                .await
                .unwrap()
                .is_empty()
        );
        drop(repo);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stale_upsert_does_not_overwrite_newer_metadata() {
        let repo = MetadataRepositoryImpl::open_in_memory().await.unwrap();
        repo.seed_root(SCOPE_PERSONAL, "root-1", "Root")
            .await
            .unwrap();

        repo.upsert_files(
            SCOPE_PERSONAL,
            &[FileSyncDto {
                uuid: "f-1".into(),
                file_id: Some("fid-new".into()),
                r#type: "txt".into(),
                size: 200,
                bucket: "b".into(),
                folder_uuid: "root-1".into(),
                user_id: 1,
                modification_time: Some("2026-06-01T12:00:00.500Z".into()),
                created_at: "2026-06-01T10:00:00Z".into(),
                updated_at: "2026-06-01T12:00:00.500Z".into(),
                plain_name: "report".into(),
                status: DriveItemStatus::Exists,
            }],
        )
        .await
        .unwrap();

        // Older snapshot from a racing sync must be ignored
        repo.upsert_files(
            SCOPE_PERSONAL,
            &[FileSyncDto {
                uuid: "f-1".into(),
                file_id: Some("fid-old".into()),
                r#type: "txt".into(),
                size: 100,
                bucket: "b".into(),
                folder_uuid: "root-1".into(),
                user_id: 1,
                modification_time: Some("2026-06-01T11:00:00Z".into()),
                created_at: "2026-06-01T10:00:00Z".into(),
                updated_at: "2026-06-01T11:59:59+00:00".into(),
                plain_name: "report-old".into(),
                status: DriveItemStatus::Exists,
            }],
        )
        .await
        .unwrap();

        let current = repo.get_file(SCOPE_PERSONAL, "f-1").await.unwrap().unwrap();
        assert_eq!(current.size, 200);
        assert_eq!(current.file_id, "fid-new");
        assert_eq!(current.plain_name, "report");

        // Newer snapshot must overwrite
        repo.upsert_files(
            SCOPE_PERSONAL,
            &[FileSyncDto {
                uuid: "f-1".into(),
                file_id: Some("fid-newer".into()),
                r#type: "txt".into(),
                size: 300,
                bucket: "b".into(),
                folder_uuid: "root-1".into(),
                user_id: 1,
                modification_time: Some("2026-06-01T13:00:00Z".into()),
                created_at: "2026-06-01T10:00:00Z".into(),
                updated_at: "2026-06-01T13:00:00Z".into(),
                plain_name: "report-v2".into(),
                status: DriveItemStatus::Exists,
            }],
        )
        .await
        .unwrap();

        let updated = repo.get_file(SCOPE_PERSONAL, "f-1").await.unwrap().unwrap();
        assert_eq!(updated.size, 300);
        assert_eq!(updated.file_id, "fid-newer");
        assert_eq!(updated.plain_name, "report-v2");
    }
}
