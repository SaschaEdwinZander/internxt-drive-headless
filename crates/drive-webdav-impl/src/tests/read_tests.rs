use super::{DATA, FILE, app, body, filesystem, request};
use axum::http::{StatusCode, header};
use tempfile::TempDir;

#[tokio::test]
async fn rclone_downloads_from_an_isolated_server_when_installed() {
    let dir = TempDir::new().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(crate::serve(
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
async fn colon_filename_is_listed_and_readable() {
    let app = app(None).await;
    let listing = request(&app, "PROPFIND", "/", &[("depth", "1")]).await;
    assert_eq!(listing.status(), StatusCode::MULTI_STATUS);
    let xml = String::from_utf8(body(listing).await.to_vec()).unwrap();
    assert!(
        xml.contains("foo:bar.txt") || xml.contains("foo%3Abar.txt"),
        "{xml}"
    );
    let get = request(&app, "GET", "/foo:bar.txt", &[]).await;
    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(body(get).await.as_ref(), DATA);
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
