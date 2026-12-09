use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use drive_api::app_error::Result;
use drive_api::domain_model::{ScopeTarget, SyncStats};
use drive_api::drive_client::DriveClient;
use drive_api::metadata_repository::MetadataRepository;
use drive_api::service::SyncService;
use std::sync::Arc;
use tracing::{debug, info};

const SYNC_PAGE_LIMIT: usize = 250;
const REWIND_HOURS: i64 = 6;
const INITIAL_SYNC_UPDATED_AT: &str = "1970-01-01T00:00:00.000Z";

fn rewind_iso_6h(raw: &str) -> Option<String> {
    let dt = DateTime::parse_from_rfc3339(raw).ok()?.with_timezone(&Utc);
    let rewound = (dt - Duration::hours(REWIND_HOURS)).max(DateTime::UNIX_EPOCH);
    Some(rewound.to_rfc3339_opts(SecondsFormat::Millis, true))
}

#[derive(Clone)]
pub struct SyncServiceImpl {
    repo: Arc<dyn MetadataRepository>,
}

impl SyncServiceImpl {
    pub fn new(repo: Arc<dyn MetadataRepository>) -> Self {
        Self { repo }
    }
}

#[async_trait]
impl SyncService for SyncServiceImpl {
    async fn sync_scope(
        &self,
        client: &dyn DriveClient,
        scope: &str,
        root_uuid: &str,
        workspace_id: Option<&str>,
    ) -> Result<SyncStats> {
        self.repo.seed_root(scope, root_uuid, "Root").await?;

        let folder_checkpoint = self
            .repo
            .get_last_folder_updated_at(scope)
            .await?
            .and_then(|s| rewind_iso_6h(&s))
            .unwrap_or_else(|| INITIAL_SYNC_UPDATED_AT.to_string());
        let file_checkpoint = self
            .repo
            .get_last_file_updated_at(scope)
            .await?
            .and_then(|s| rewind_iso_6h(&s))
            .unwrap_or_else(|| INITIAL_SYNC_UPDATED_AT.to_string());

        let mut stats = SyncStats::default();

        // Sync folders first so parent hierarchy exists before files
        let mut cursor: Option<String> = None;
        loop {
            let updated_at = if cursor.is_none() {
                Some(folder_checkpoint.as_str())
            } else {
                None
            };
            let page = client
                .fetch_folders_sync(updated_at, cursor.as_deref(), SYNC_PAGE_LIMIT, workspace_id)
                .await?;

            let count = page.folders.len();
            if count > 0 {
                self.repo.upsert_folders(scope, &page.folders).await?;
                stats.folders_synced += count;
            }
            debug!(scope, count, next_cursor = ?page.next_cursor, "Synced folders page");

            match page.next_cursor {
                Some(next) if !next.is_empty() && count > 0 => cursor = Some(next),
                _ => break,
            }
        }

        // Sync files
        let mut cursor: Option<String> = None;
        loop {
            let updated_at = if cursor.is_none() {
                Some(file_checkpoint.as_str())
            } else {
                None
            };
            let page = client
                .fetch_files_sync(updated_at, cursor.as_deref(), SYNC_PAGE_LIMIT, workspace_id)
                .await?;

            let count = page.files.len();
            if count > 0 {
                self.repo.upsert_files(scope, &page.files).await?;
                stats.files_synced += count;
            }
            debug!(scope, count, next_cursor = ?page.next_cursor, "Synced files page");

            match page.next_cursor {
                Some(next) if !next.is_empty() && count > 0 => cursor = Some(next),
                _ => break,
            }
        }

        info!(
            scope,
            folders = stats.folders_synced,
            files = stats.files_synced,
            "Remote metadata sync finished"
        );
        Ok(stats)
    }

    async fn sync_folder_tree(
        &self,
        client: &dyn DriveClient,
        scope: &str,
        root_uuid: &str,
        root_name: &str,
    ) -> Result<SyncStats> {
        self.repo.seed_root(scope, root_uuid, root_name).await?;
        let mut stats = SyncStats::default();
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(root_uuid.to_string());

        while let Some(folder_uuid) = queue.pop_front() {
            let mut cursor: Option<String> = None;
            loop {
                let page = client
                    .fetch_folder_content_folders(&folder_uuid, cursor.as_deref(), SYNC_PAGE_LIMIT)
                    .await?;
                let count = page.folders.len();
                if count > 0 {
                    for f in &page.folders {
                        queue.push_back(f.uuid.clone());
                    }
                    self.repo.upsert_folders(scope, &page.folders).await?;
                    stats.folders_synced += count;
                }
                match page.next_cursor {
                    Some(next) if !next.is_empty() && count > 0 => cursor = Some(next),
                    _ => break,
                }
            }

            let mut cursor: Option<String> = None;
            loop {
                let page = client
                    .fetch_folder_content_files(&folder_uuid, cursor.as_deref(), SYNC_PAGE_LIMIT)
                    .await?;
                let count = page.files.len();
                if count > 0 {
                    self.repo.upsert_files(scope, &page.files).await?;
                    stats.files_synced += count;
                }
                match page.next_cursor {
                    Some(next) if !next.is_empty() && count > 0 => cursor = Some(next),
                    _ => break,
                }
            }
        }

        Ok(stats)
    }

    async fn ensure_synced_if_needed(&self, target: &ScopeTarget, no_sync: bool) -> Result<()> {
        if no_sync
            && self
                .repo
                .get_folder(&target.scope, &target.root_uuid)
                .await?
                .is_some()
        {
            return Ok(());
        }
        self.sync_scope(
            target.drive_client.as_ref(),
            &target.scope,
            &target.root_uuid,
            target.workspace_id.as_deref(),
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive_api::app_config::AppConfig;
    use drive_api::domain_model::SCOPE_PERSONAL;
    use drive_http_impl::DriveClientImpl;
    use drive_sqlite_impl::MetadataRepositoryImpl;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn rewinds_timestamp_by_six_hours_and_clamps_to_epoch() {
        let out = rewind_iso_6h("2026-11-17T20:00:00Z").unwrap();
        assert_eq!(out, "2026-11-17T14:00:00.000Z");

        let clamped = rewind_iso_6h("1970-01-01T02:00:00Z").unwrap();
        assert_eq!(clamped, INITIAL_SYNC_UPDATED_AT);
    }

    #[tokio::test]
    async fn syncs_paginated_folders_and_files_with_429_retry() {
        let server = MockServer::start().await;

        // First /folders/sync returns 429 with Retry-After: 0, second returns page 1
        Mock::given(method("GET"))
            .and(path("/folders/sync"))
            .and(query_param("limit", "250"))
            .and(query_param("updatedAt", INITIAL_SYNC_UPDATED_AT))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/folders/sync"))
            .and(query_param("cursor", "c1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "folders": [{
                    "uuid": "f-sub",
                    "type": "folder",
                    "parentUuid": "f-docs",
                    "userId": 1,
                    "createdAt": "2026-11-17T10:00:00Z",
                    "updatedAt": "2026-11-17T10:00:00Z",
                    "plainName": "Sub",
                    "status": "EXISTS"
                }],
                "nextCursor": null
            })))
            .with_priority(2)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/folders/sync"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "folders": [{
                    "uuid": "f-docs",
                    "type": "folder",
                    "parentUuid": "root-1",
                    "userId": 1,
                    "createdAt": "2026-11-17T10:00:00Z",
                    "updatedAt": "2026-11-17T10:00:00Z",
                    "plainName": "Docs",
                    "status": "EXISTS"
                }],
                "nextCursor": "c1"
            })))
            .with_priority(3)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/files/sync"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "files": [{
                    "uuid": "file-1",
                    "fileId": "fid-1",
                    "type": "txt",
                    "size": "123",
                    "bucket": "b-1",
                    "folderUuid": "f-sub",
                    "userId": 1,
                    "createdAt": "2026-11-17T10:00:00Z",
                    "updatedAt": "2026-11-17T10:00:00Z",
                    "plainName": "readme",
                    "status": "EXISTS"
                }],
                "nextCursor": null
            })))
            .mount(&server)
            .await;

        let cfg = AppConfig {
            drive_url: server.uri(),
            ..Default::default()
        };
        let client = DriveClientImpl::new(&cfg, Some("tok".into())).unwrap();
        let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
        let svc = SyncServiceImpl::new(repo.clone());

        let stats = svc
            .sync_scope(&client, SCOPE_PERSONAL, "root-1", None)
            .await
            .unwrap();
        assert_eq!(stats.folders_synced, 2);
        assert_eq!(stats.files_synced, 1);

        let (parent, name) = drive_api::drive_path::resolve_parent_and_name(
            repo.as_ref(),
            SCOPE_PERSONAL,
            "root-1",
            "/Docs/Sub/readme.txt",
        )
        .await
        .unwrap();
        let file = repo
            .find_child_file(SCOPE_PERSONAL, &parent.uuid, &name)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(file.size, 123);
    }
}
