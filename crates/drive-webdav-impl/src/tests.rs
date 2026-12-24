use super::{DriveFs, router};
use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use drive_api::app_config::AppConfig;
use drive_api::app_error::Result;
use drive_api::block_cache::BlockCache;
use drive_api::domain_model::{BridgeCredentials, SCOPE_PERSONAL, ScopeTarget};
use drive_api::metadata_repository::MetadataRepository;
use drive_api::storage_bridge::StorageBridge;
use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
use drive_sqlite_impl::MetadataRepositoryImpl;
use serde_json::{from_value, json};
use std::sync::Arc;
use tower::ServiceExt;

const DATA: &[u8] = b"0123456789";
const FILE: &str = "/sample.txt";
const MTIME: &str = "2024-01-01T12:34:56Z";

struct TestCache;

#[async_trait]
impl BlockCache for TestCache {
    fn invalidate_file(&self, _: &str) {
        panic!("read-only requests must not invalidate cached files");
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
        assert_eq!(bucket_id, "bucket");
        assert_eq!(file_id, "content-id");
        assert_eq!(total_size, DATA.len() as u64);
        let start = offset as usize;
        Ok(DATA[start..(start + len).min(DATA.len())].to_vec())
    }
}

async fn app(auth: Option<(String, String)>) -> Router {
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
    let file = from_value(json!({
        "uuid": "file-uuid", "fileId": "content-id", "folderUuid": "root",
        "plainName": "sample", "type": "txt", "size": DATA.len(), "bucket": "bucket",
        "createdAt": MTIME, "updatedAt": MTIME, "modificationTime": MTIME
    }))
    .unwrap();
    repo.upsert_files(SCOPE_PERSONAL, &[file]).await.unwrap();

    let cfg = AppConfig {
        drive_url: "http://127.0.0.1:1".into(),
        bridge_url: "http://127.0.0.1:1".into(),
        ..Default::default()
    };
    let target = ScopeTarget {
        scope: SCOPE_PERSONAL.into(),
        root_uuid: "root".into(),
        bucket: "bucket".into(),
        workspace_id: None,
        drive_client: Arc::new(DriveClientImpl::new(&cfg, Some("test".into())).unwrap()),
        bridge_client: Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap()),
        bridge_creds: BridgeCredentials {
            bridge_user: "user".into(),
            bridge_pass: "pass".into(),
        },
        mnemonic: "test".into(),
        read_only: true,
    };
    router(
        DriveFs {
            target,
            repo,
            cache: Arc::new(TestCache),
        },
        auth,
    )
}

async fn request(app: &Router, method: &str, path: &str, headers: &[(&str, &str)]) -> Response {
    let mut req = Request::builder().method(method).uri(path);
    for &(name, value) in headers {
        req = req.header(name, value);
    }
    app.clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn body(response: Response) -> Bytes {
    to_bytes(response.into_body(), 64 * 1024).await.unwrap()
}

#[tokio::test]
async fn options_advertises_read_only_webdav() {
    let response = request(&app(None).await, "OPTIONS", "/", &[]).await;
    assert!(response.status().is_success());
    let headers = response.headers();
    assert!(
        headers["dav"]
            .to_str()
            .unwrap()
            .split(',')
            .any(|v| v.trim() == "1")
    );
    let allow: Vec<_> = headers[header::ALLOW]
        .to_str()
        .unwrap()
        .split(',')
        .map(str::trim)
        .collect();
    for method in ["OPTIONS", "PROPFIND", "HEAD", "GET"] {
        assert!(allow.contains(&method), "missing {method}");
    }
    assert!(!allow.contains(&"PUT"));
    assert!(!allow.contains(&"DELETE"));
}

#[tokio::test]
async fn propfind_depth_limits_listing_to_direct_children() {
    let app = app(None).await;
    for depth in ["0", "1"] {
        let response = request(&app, "PROPFIND", "/", &[("depth", depth)]).await;
        assert_eq!(response.status(), StatusCode::MULTI_STATUS);
        let xml = String::from_utf8(body(response).await.to_vec()).unwrap();
        assert!(xml.contains("multistatus") && xml.contains("DAV:"));
        assert!(xml.contains("href>/</"));
        assert!(xml.contains("collection"));
        assert_eq!(xml.contains("/docs/"), depth == "1");
        assert_eq!(xml.contains(FILE), depth == "1");
        assert!(!xml.contains("nested"));
    }
}

#[tokio::test]
async fn head_and_get_share_file_metadata_but_only_get_returns_bytes() {
    let app = app(None).await;
    let head = request(&app, "HEAD", FILE, &[]).await;
    let get = request(&app, "GET", FILE, &[]).await;
    for response in [&head, &get] {
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[header::CONTENT_LENGTH], "10");
        assert_eq!(
            headers[header::LAST_MODIFIED],
            "Mon, 01 Jan 2024 12:34:56 GMT"
        );
        let etag = headers[header::ETAG].to_str().unwrap();
        assert!(etag.trim_start_matches("W/").starts_with('"') && etag.ends_with('"'));
    }
    assert_eq!(head.headers()[header::ETAG], get.headers()[header::ETAG]);
    assert!(body(head).await.is_empty());
    assert_eq!(body(get).await.as_ref(), DATA);
}

#[tokio::test]
async fn get_range_returns_inclusive_slice_or_416_past_eof() {
    let app = app(None).await;
    let response = request(&app, "GET", FILE, &[("range", "bytes=2-5")]).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 2-5/10");
    assert_eq!(response.headers()[header::CONTENT_LENGTH], "4");
    assert_eq!(body(response).await.as_ref(), b"2345");

    let response = request(&app, "GET", FILE, &[("range", "bytes=10-")]).await;
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */10");
}

#[tokio::test]
async fn basic_auth_challenges_missing_or_wrong_credentials() {
    let app = app(Some(("user".into(), "pass".into()))).await;
    for headers in [&[][..], &[("authorization", "Basic dXNlcjpiYWQ=")]] {
        let response = request(&app, "GET", FILE, headers).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let challenge = response.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap();
        assert!(challenge.starts_with("Basic "));
    }
    let response = request(
        &app,
        "GET",
        FILE,
        &[("authorization", "Basic dXNlcjpwYXNz")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await.as_ref(), DATA);
}

#[tokio::test]
async fn write_methods_are_rejected_and_leave_file_intact() {
    let app = app(None).await;
    for method in ["PUT", "DELETE", "MKCOL", "MOVE", "COPY", "PROPPATCH"] {
        let response = request(&app, method, FILE, &[]).await;
        assert!(
            matches!(
                response.status(),
                StatusCode::FORBIDDEN | StatusCode::METHOD_NOT_ALLOWED
            ),
            "{method}: {}",
            response.status()
        );
    }
    let response = request(&app, "GET", FILE, &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await.as_ref(), DATA);
}
