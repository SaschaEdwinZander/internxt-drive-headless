use super::{
    BUCKET, DATA, FILE, MTIME, assert_no_writes, body, mock_create, request, send, writable_app,
};
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, ResponseTemplate};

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
