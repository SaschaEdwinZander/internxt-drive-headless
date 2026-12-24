mod read_tests;
mod write_tests;

use crate::{DriveFs, WriteContext, router};
use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::Request;
use axum::response::Response;
use drive_api::app_config::AppConfig;
use drive_api::app_error::Result;
use drive_api::block_cache::BlockCache;
use drive_api::domain_model::{BridgeCredentials, SCOPE_PERSONAL, ScopeTarget};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::storage_bridge::StorageBridge;
use drive_api::stored_credentials::{StoredCredentials, UserProfile};
use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
use drive_impl::{DriveServiceImpl, SyncServiceImpl};
use drive_sqlite_impl::MetadataRepositoryImpl;
use drive_storage_impl::{ProcessLockManager, WriteStagingImpl};
use serde_json::{from_value, json};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::RwLock;
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub(super) const DATA: &[u8] = b"0123456789";
pub(super) const FILE: &str = "/sample.txt";
pub(super) const MTIME: &str = "2024-01-01T12:34:56Z";
pub(super) const BUCKET: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";

pub(super) struct TestCache {
    read_only: bool,
}

#[async_trait]
impl BlockCache for TestCache {
    fn invalidate_file(&self, _: &str) {
        assert!(
            !self.read_only,
            "read-only requests must not invalidate cached files"
        );
    }

    async fn read_range(
        &self,
        _: Arc<dyn StorageBridge>,
        _: &BridgeCredentials,
        _: &str,
        bucket_id: &str,
        file_id: &str,
        _: &str,
        total_size: u64,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>> {
        assert_eq!(bucket_id, BUCKET);
        assert_eq!(file_id, "content-id");
        assert_eq!(total_size, DATA.len() as u64);
        let start = offset as usize;
        Ok(DATA[start..(start + len).min(DATA.len())].to_vec())
    }
}

pub(super) async fn app(auth: Option<(String, String)>) -> Router {
    router(filesystem("http://127.0.0.1:1", None).await, auth)
}

pub(super) async fn filesystem(base_url: &str, tmp: Option<&TempDir>) -> DriveFs {
    let repo = Arc::new(MetadataRepositoryImpl::open_in_memory().await.unwrap());
    repo.seed_root(SCOPE_PERSONAL, "root", "Root")
        .await
        .unwrap();
    let folders = [("docs", "root"), ("nested", "docs")].map(|(name, parent)| {
        from_value(json!({
            "uuid": name, "plainName": name, "parentUuid": parent,
            "createdAt": MTIME, "updatedAt": MTIME
        }))
        .unwrap()
    });
    repo.upsert_folders(SCOPE_PERSONAL, &folders).await.unwrap();
    let files = [
        ("file-uuid", "sample", "txt"),
        ("colon-uuid", "foo:bar", "txt"),
    ]
    .map(|(uuid, name, ext)| {
        from_value(json!({
            "uuid": uuid, "fileId": "content-id", "folderUuid": "root",
            "plainName": name, "type": ext, "size": DATA.len(), "bucket": BUCKET,
            "createdAt": MTIME, "updatedAt": MTIME, "modificationTime": MTIME
        }))
        .unwrap()
    });
    repo.upsert_files(SCOPE_PERSONAL, &files).await.unwrap();

    let cfg = AppConfig {
        drive_url: base_url.into(),
        bridge_url: base_url.into(),
        ..Default::default()
    };
    let target = ScopeTarget {
        scope: SCOPE_PERSONAL.into(),
        root_uuid: "root".into(),
        bucket: BUCKET.into(),
        workspace_id: None,
        drive_client: Arc::new(DriveClientImpl::new(&cfg, Some("test".into())).unwrap()),
        bridge_client: Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap()),
        bridge_creds: BridgeCredentials {
            bridge_user: "user".into(),
            bridge_pass: "pass".into(),
        },
        mnemonic: "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about".into(),
        read_only: tmp.is_none(),
    };
    let writes = tmp.map(|tmp| {
        let locks = Arc::new(ProcessLockManager::new(tmp.path().join("locks")));
        let staging = WriteStagingImpl::new(tmp.path().join("staging"), 2)
            .unwrap()
            .with_process_locks(locks.clone());
        Arc::new(WriteContext {
            service: Arc::new(
                DriveServiceImpl::new(
                    repo.clone(),
                    Arc::new(SyncServiceImpl::new(repo.clone())),
                    target.bridge_client.clone(),
                )
                .with_process_locks(locks),
            ),
            client: target.drive_client.clone(),
            credentials: Arc::new(RwLock::new(StoredCredentials {
                new_token: "test".into(),
                mnemonic: target.mnemonic.clone(),
                private_key: None,
                user: UserProfile {
                    email: "user@example.com".into(),
                    user_id: "user-id".into(),
                    uuid: "user-uuid".into(),
                    bridge_user: target.bridge_creds.bridge_user.clone(),
                    bucket: BUCKET.into(),
                    backups_bucket: None,
                    root_folder_id: target.root_uuid.clone(),
                },
            })),
            staging: Arc::new(staging),
        })
    });
    DriveFs {
        cache: Arc::new(TestCache {
            read_only: target.read_only,
        }),
        target,
        repo,
        writes,
        overwrite: true,
    }
}

pub(super) async fn writable_app() -> (Router, MockServer, TempDir) {
    let server = MockServer::start().await;
    for (url, response) in [
        ("/folders/sync", json!({"folders": []})),
        ("/files/sync", json!({"files": []})),
        (
            "/files/limits",
            json!({"maxUploadFileSize": 1048576, "photosAccess": false}),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(url))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .mount(&server)
            .await;
    }
    let tmp = TempDir::new().unwrap();
    let fs = filesystem(&server.uri(), Some(&tmp)).await;
    (router(fs, None), server, tmp)
}

pub(super) async fn request(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> Response {
    send(app, method, path, headers, Body::empty()).await
}

pub(super) async fn send(
    app: &Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Response {
    let mut req = Request::builder().method(method).uri(path);
    for &(name, value) in headers {
        req = req.header(name, value);
    }
    app.clone().oneshot(req.body(body).unwrap()).await.unwrap()
}

pub(super) async fn body(response: Response) -> Bytes {
    to_bytes(response.into_body(), 64 * 1024).await.unwrap()
}

pub(super) async fn mock_create(
    server: &MockServer,
    folder: &str,
    name: &str,
    ext: &str,
    size: usize,
) {
    let mut payload = json!({
        "folderUuid": folder, "plainName": name, "type": ext, "size": size, "bucket": BUCKET
    });
    if size > 0 {
        payload["fileId"] = json!("uploaded");
    }
    let create = Mock::given(method("POST"))
        .and(path("/files"))
        .and(body_partial_json(&payload));
    payload["uuid"] = json!(format!("{name}-uuid"));
    payload["createdAt"] = json!(MTIME);
    payload["updatedAt"] = json!(MTIME);
    create
        .respond_with(ResponseTemplate::new(201).set_body_json(payload))
        .expect(1)
        .mount(server)
        .await;
}

pub(super) async fn assert_no_writes(server: &MockServer) {
    for req in server.received_requests().await.unwrap() {
        assert_eq!(
            req.method.as_str(),
            "GET",
            "unexpected request to {}",
            req.url
        );
    }
}
