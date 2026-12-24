use super::{DriveFs, WriteContext, router};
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
use drive_api::stored_credentials::{StoredCredentials, UserProfile};
use drive_http_impl::{DriveClientImpl, StorageBridgeImpl};
use drive_impl::{DriveServiceImpl, SyncServiceImpl};
use drive_sqlite_impl::MetadataRepositoryImpl;
use drive_storage_impl::{ProcessLockManager, WriteStagingImpl};
use serde_json::{from_value, json};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const DATA: &[u8] = b"0123456789";
const FILE: &str = "/sample.txt";
const MTIME: &str = "2024-01-01T12:34:56Z";
const BUCKET: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";

struct TestCache {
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

async fn app(auth: Option<(String, String)>) -> Router {
    router(filesystem("http://127.0.0.1:1", None).await, auth)
}

#[tokio::test]
async fn rclone_downloads_from_an_isolated_server_when_installed() {
    let dir = TempDir::new().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(super::serve(
        listener,
        filesystem("http://127.0.0.1:1", None).await,
        None,
    ));
    for operation in ["lsd", "copy", "sync"] {
        let mut cmd = tokio::process::Command::new("rclone");
        cmd.env_clear().args([
            "--config",
            "/dev/null",
            "--webdav-url",
            &url,
            "--webdav-vendor",
            "other",
            "--retries",
            "1",
            operation,
            ":webdav:",
        ]);
        let dest = dir.path().join(operation);
        if operation != "lsd" {
            cmd.arg(&dest);
        }
        let output = match cmd.output().await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                server.abort();
                return;
            }
            result => result.unwrap(),
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if operation == "lsd" {
            assert!(String::from_utf8_lossy(&output.stdout).contains("docs"));
        } else {
            assert_eq!(std::fs::read(dest.join("sample.txt")).unwrap(), DATA);
        }
    }
    server.abort();
}

async fn filesystem(base_url: &str, tmp: Option<&TempDir>) -> DriveFs {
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
        "plainName": "sample", "type": "txt", "size": DATA.len(), "bucket": BUCKET,
        "createdAt": MTIME, "updatedAt": MTIME, "modificationTime": MTIME
    }))
    .unwrap();
    repo.upsert_files(SCOPE_PERSONAL, &[file]).await.unwrap();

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
        Arc::new(WriteContext {
            service: Arc::new(DriveServiceImpl::new(
                repo.clone(),
                Arc::new(SyncServiceImpl::new(repo.clone())),
                target.bridge_client.clone(),
            )),
            client: target.drive_client.clone(),
            credentials: StoredCredentials {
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
            },
            staging: Arc::new(WriteStagingImpl::new(tmp.path().join("staging"), 2).unwrap()),
            locks: Arc::new(ProcessLockManager::new(tmp.path().join("locks"))),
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

async fn writable_app() -> (Router, MockServer, TempDir) {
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

async fn request(app: &Router, method: &str, path: &str, headers: &[(&str, &str)]) -> Response {
    send(app, method, path, headers, Body::empty()).await
}

async fn send(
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

async fn mock_create(server: &MockServer, folder: &str, name: &str, ext: &str, size: usize) {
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

#[tokio::test]
async fn empty_put_creates_metadata_without_bridge_upload() {
    let (app, server, _tmp) = writable_app().await;
    mock_create(&server, "root", "empty", "txt", 0).await;
    let response = request(&app, "PUT", "/empty.txt", &[("content-length", "0")]).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let head = request(&app, "HEAD", "/empty.txt", &[]).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "0");
    let requests = server.received_requests().await.unwrap();
    assert!(!requests.iter().any(|r| r.url.path().contains("/buckets/")));
    let create = requests.iter().find(|r| r.url.path() == "/files").unwrap();
    assert!(
        create
            .body_json::<serde_json::Value>()
            .unwrap()
            .get("fileId")
            .is_none()
    );
}

#[tokio::test]
async fn temporary_upload_is_moved_to_final_name() {
    let (app, server, _tmp) = writable_app().await;
    Mock::given(method("POST"))
        .and(path(format!("/v2/buckets/{BUCKET}/files/start")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "uploads": [{"uuid": "part", "url": format!("{}/upload", server.uri())}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload"))
        .and(|req: &wiremock::Request| req.body.len() == DATA.len())
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v2/buckets/{BUCKET}/files/finish")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "uploaded"})))
        .expect(1)
        .mount(&server)
        .await;
    mock_create(&server, "root", "upload", "tmp", DATA.len()).await;
    Mock::given(method("PUT"))
        .and(path("/files/upload-uuid/meta"))
        .and(body_partial_json(
            json!({"plainName": "final", "type": "txt"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "uuid": "upload-uuid", "fileId": "uploaded", "folderUuid": "root",
            "plainName": "final", "type": "txt", "size": DATA.len(), "bucket": BUCKET,
            "createdAt": MTIME, "updatedAt": MTIME
        })))
        .expect(1)
        .mount(&server)
        .await;

    let put = send(
        &app,
        "PUT",
        "/upload.tmp",
        &[("content-length", "10")],
        Body::from(DATA),
    )
    .await;
    assert_eq!(put.status(), StatusCode::CREATED);
    let moved = request(
        &app,
        "MOVE",
        "/upload.tmp",
        &[("destination", "/final.txt")],
    )
    .await;
    assert_eq!(moved.status(), StatusCode::CREATED);
    assert_eq!(
        request(&app, "HEAD", "/upload.tmp", &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    let head = request(&app, "HEAD", "/final.txt", &[]).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "10");
}

#[tokio::test]
async fn mkcol_copy_and_delete_preserve_the_source() {
    let (app, server, _tmp) = writable_app().await;
    Mock::given(method("POST"))
        .and(path("/folders"))
        .and(body_partial_json(
            json!({"parentFolderUuid": "root", "plainName": "new"}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "uuid": "new-dir", "parentUuid": "root", "plainName": "new",
            "createdAt": MTIME, "updatedAt": MTIME
        })))
        .expect(1)
        .mount(&server)
        .await;
    mock_create(&server, "root", "source", "txt", 0).await;
    mock_create(&server, "new-dir", "copy", "txt", 0).await;
    Mock::given(method("POST"))
        .and(path("/storage/trash/add"))
        .and(body_partial_json(
            json!({"items": [{"type": "file", "uuid": "copy-uuid"}]}),
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    assert_eq!(
        request(&app, "MKCOL", "/new/", &[]).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        request(&app, "PUT", "/source.txt", &[("content-length", "0")])
            .await
            .status(),
        StatusCode::CREATED
    );
    let dest = "/new/copy.txt";
    let copy = request(&app, "COPY", "/source.txt", &[("destination", dest)]).await;
    assert_eq!(copy.status(), StatusCode::CREATED);
    assert_eq!(
        request(&app, "HEAD", dest, &[]).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        request(&app, "DELETE", dest, &[]).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&app, "HEAD", dest, &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(&app, "HEAD", "/source.txt", &[]).await.status(),
        StatusCode::OK
    );
}

async fn assert_no_writes(server: &MockServer) {
    for req in server.received_requests().await.unwrap() {
        assert_eq!(
            req.method.as_str(),
            "GET",
            "unexpected request to {}",
            req.url
        );
    }
}

#[tokio::test]
async fn overwrite_false_protects_existing_destination() {
    let (app, server, _tmp) = writable_app().await;
    mock_create(&server, "root", "existing", "txt", 0).await;
    let put = request(&app, "PUT", "/existing.txt", &[("content-length", "0")]).await;
    assert_eq!(put.status(), StatusCode::CREATED);
    server.verify().await;
    server.reset().await;
    for verb in ["COPY", "MOVE"] {
        let response = request(
            &app,
            verb,
            FILE,
            &[("destination", "/existing.txt"), ("overwrite", "F")],
        )
        .await;
        assert_eq!(response.status(), StatusCode::PRECONDITION_FAILED, "{verb}");
    }
    assert_no_writes(&server).await;
    let head = request(&app, "HEAD", "/existing.txt", &[]).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "0");
    assert_eq!(
        body(request(&app, "GET", FILE, &[]).await).await.as_ref(),
        DATA
    );
}

#[tokio::test]
async fn interrupted_put_never_commits_partial_data() {
    let (app, server, _tmp) = writable_app().await;
    let stream = futures_util::stream::iter([
        Ok(Bytes::from_static(b"partial")),
        Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
    ]);
    let response = send(
        &app,
        "PUT",
        "/broken.txt",
        &[("content-length", "10")],
        Body::from_stream(stream),
    )
    .await;
    assert!(response.status().is_client_error() || response.status().is_server_error());
    assert_eq!(
        request(&app, "HEAD", "/broken.txt", &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_no_writes(&server).await;
}

#[tokio::test]
async fn exclusive_lock_blocks_delete_until_unlocked() {
    let (app, server, _tmp) = writable_app().await;
    let xml = r#"<D:lockinfo xmlns:D="DAV:"><D:lockscope><D:exclusive/></D:lockscope>
        <D:locktype><D:write/></D:locktype><D:owner>test</D:owner></D:lockinfo>"#;
    let lock = send(
        &app,
        "LOCK",
        FILE,
        &[("content-type", "application/xml"), ("depth", "0")],
        Body::from(xml),
    )
    .await;
    assert_eq!(lock.status(), StatusCode::OK);
    let token = lock.headers()["lock-token"].to_str().unwrap();
    assert_eq!(
        request(&app, "DELETE", FILE, &[]).await.status(),
        StatusCode::LOCKED
    );
    let unlock = request(&app, "UNLOCK", FILE, &[("lock-token", token)]).await;
    assert_eq!(unlock.status(), StatusCode::NO_CONTENT);
    assert_no_writes(&server).await;
    Mock::given(method("POST"))
        .and(path("/storage/trash/add"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(
        request(&app, "DELETE", FILE, &[]).await.status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn proppatch_does_not_report_success_for_unknown_properties() {
    let (app, server, _tmp) = writable_app().await;
    let xml = r#"<D:propertyupdate xmlns:D="DAV:" xmlns:X="urn:test"><D:set><D:prop>
        <X:unknown>value</X:unknown></D:prop></D:set></D:propertyupdate>"#;
    let response = send(
        &app,
        "PROPPATCH",
        FILE,
        &[("content-type", "application/xml")],
        Body::from(xml),
    )
    .await;
    if response.status() == StatusCode::MULTI_STATUS {
        let xml = String::from_utf8(body(response).await.to_vec()).unwrap();
        assert!(xml.contains("unknown"), "{xml}");
        assert!(!xml.contains(" 200 "), "{xml}");
        assert!(
            xml.contains("HTTP/1.1 4") || xml.contains("HTTP/1.1 5"),
            "{xml}"
        );
    } else {
        assert!(matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
        ));
    }
    assert_no_writes(&server).await;
}
