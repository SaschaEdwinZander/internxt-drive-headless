mod bridge_download;
mod bridge_transfer_dto;
mod bridge_upload;

use crate::http_retry_policy::{
    RetryPolicy, is_retryable_reqwest_error, is_retryable_status, retry_after_header,
};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use drive_api::app_config::AppConfig;
use drive_api::app_error::{AppError, Result};
use drive_api::domain_model::{BridgeCredentials, DownloadShard};
use drive_api::storage_bridge::StorageBridge;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, RequestBuilder, Response};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tracing::warn;

pub(super) fn http_err(e: reqwest::Error) -> AppError {
    AppError::Http(e.to_string())
}

#[derive(Clone)]
pub struct StorageBridgeImpl {
    pub(super) http: Client,
    pub(super) s3_http: Client,
    pub(super) base_url: String,
    pub(super) retry_policy: RetryPolicy,
    pub(super) multipart_concurrency: usize,
    client_name: String,
    client_version: String,
    desktop_header: String,
    workspace_header: Option<String>,
}

impl StorageBridgeImpl {
    pub fn new(config: &AppConfig, workspace_header: Option<String>) -> Result<Self> {
        let user_agent = format!("{}/{} (Linux)", config.client_name, config.client_version);
        let upload_timeout_secs = config.upload_timeout_secs.max(1);
        let connect_timeout_secs = upload_timeout_secs.min(30);
        let read_timeout_secs = upload_timeout_secs.clamp(1, 120);

        let http = Client::builder()
            .connect_timeout(Duration::from_secs(connect_timeout_secs))
            .read_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(60))
            .cookie_store(true)
            .user_agent(&user_agent)
            .build()
            .map_err(http_err)?;
        let s3_http = Client::builder()
            .connect_timeout(Duration::from_secs(connect_timeout_secs))
            .read_timeout(Duration::from_secs(read_timeout_secs))
            .timeout(Duration::from_secs(upload_timeout_secs))
            .user_agent(user_agent)
            .build()
            .map_err(http_err)?;

        let multipart_concurrency = if config.upload_concurrency <= 1 { 1 } else { 6 };

        Ok(Self {
            http,
            s3_http,
            base_url: config.bridge_url.trim_end_matches('/').to_string(),
            retry_policy: RetryPolicy::from_config(config),
            multipart_concurrency,
            client_name: config.client_name.clone(),
            client_version: config.client_version.clone(),
            desktop_header: config.desktop_header.clone(),
            workspace_header,
        })
    }

    pub(super) async fn send_with_retry<F>(
        &self,
        op_name: &str,
        mut make_req: F,
    ) -> Result<Response>
    where
        F: FnMut() -> Result<RequestBuilder>,
    {
        for attempt in 0..=self.retry_policy.max_retries {
            let req = make_req()?;
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if is_retryable_status(status) && attempt < self.retry_policy.max_retries {
                        let delay = self
                            .retry_policy
                            .compute_delay(attempt, retry_after_header(resp.headers()));
                        warn!(
                            op = op_name,
                            status = status.as_u16(),
                            attempt = attempt + 1,
                            max_retries = self.retry_policy.max_retries,
                            wait_ms = delay.as_millis() as u64,
                            "Transient Bridge/S3 HTTP status, retrying"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Ok(resp);
                }
                Err(err) => {
                    if is_retryable_reqwest_error(&err) && attempt < self.retry_policy.max_retries {
                        let delay = self.retry_policy.compute_delay(attempt, None);
                        warn!(
                            op = op_name,
                            attempt = attempt + 1,
                            max_retries = self.retry_policy.max_retries,
                            wait_ms = delay.as_millis() as u64,
                            error = %err,
                            "Transient Bridge/S3 transport error, retrying"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Err(http_err(err));
                }
            }
        }
        Err(AppError::Bridge(format!(
            "{op_name} failed after {} retries",
            self.retry_policy.max_retries
        )))
    }

    pub(super) fn build_basic_headers(
        &self,
        creds: &BridgeCredentials,
        api_v2: bool,
    ) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/plain, */*"),
        );
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        headers.insert(
            HeaderName::from_static("internxt-client"),
            HeaderValue::from_str(&self.client_name)
                .map_err(|e| AppError::Bridge(format!("Invalid client_name: {e}")))?,
        );
        headers.insert(
            HeaderName::from_static("internxt-version"),
            HeaderValue::from_str(&self.client_version)
                .map_err(|e| AppError::Bridge(format!("Invalid client_version: {e}")))?,
        );
        if !self.desktop_header.is_empty() {
            headers.insert(
                HeaderName::from_static("x-internxt-desktop-header"),
                HeaderValue::from_str(&self.desktop_header)
                    .map_err(|e| AppError::Bridge(format!("Invalid desktop_header: {e}")))?,
            );
        }
        if let Some(ws) = &self.workspace_header {
            headers.insert(
                HeaderName::from_static("x-internxt-workspace"),
                HeaderValue::from_str(ws)
                    .map_err(|e| AppError::Bridge(format!("Invalid workspace header: {e}")))?,
            );
        }
        if api_v2 {
            headers.insert(
                HeaderName::from_static("x-api-version"),
                HeaderValue::from_static("2"),
            );
        }

        let pass_sha256 = hex::encode(Sha256::digest(creds.bridge_pass.as_bytes()));
        let token = BASE64.encode(format!("{}:{pass_sha256}", creds.bridge_user));
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Basic {token}"))
                .map_err(|e| AppError::Bridge(format!("Invalid auth header: {e}")))?,
        );
        Ok(headers)
    }
}

#[async_trait]
impl StorageBridge for StorageBridgeImpl {
    fn with_workspace_header(&self, workspace_header: Option<String>) -> Arc<dyn StorageBridge> {
        Arc::new(Self {
            http: self.http.clone(),
            s3_http: self.s3_http.clone(),
            base_url: self.base_url.clone(),
            retry_policy: self.retry_policy,
            multipart_concurrency: self.multipart_concurrency,
            client_name: self.client_name.clone(),
            client_version: self.client_version.clone(),
            desktop_header: self.desktop_header.clone(),
            workspace_header,
        })
    }

    async fn get_download_info(
        &self,
        creds: &BridgeCredentials,
        bucket_id: &str,
        file_id: &str,
    ) -> Result<(String, u64, Vec<DownloadShard>)> {
        self.get_download_info_impl(creds, bucket_id, file_id).await
    }

    async fn download_range(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>> {
        if length == 0 {
            return Ok(Vec::new());
        }
        let (index_hex, total_size, shards) =
            self.get_download_info(creds, bucket_id, file_id).await?;
        self.download_range_with_info(
            mnemonic, bucket_id, &index_hex, total_size, &shards, offset, length,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_range_with_info(
        &self,
        mnemonic: &str,
        bucket_id: &str,
        index_hex: &str,
        total_size: u64,
        shards: &[DownloadShard],
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>> {
        self.download_range_with_info_impl(
            mnemonic, bucket_id, index_hex, total_size, shards, offset, length,
        )
        .await
    }

    async fn download_to_file(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        dest_path: &Path,
    ) -> Result<u64> {
        self.download_to_file_impl(creds, mnemonic, bucket_id, file_id, dest_path)
            .await
    }

    async fn upload_from_file(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        src_path: &Path,
    ) -> Result<String> {
        self.upload_from_file_impl(creds, mnemonic, bucket_id, src_path)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[tokio::test]
    async fn roundtrips_upload_and_download_with_shard_hash_check() {
        let server = MockServer::start().await;
        let bucket_id = "cccccccccccccccccccccccc";
        let stored_cipher: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let stored_index: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let stored_hash: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

        let put_url = format!("{}/s3/put-1", server.uri());
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/start")))
            .and(query_param("multiparts", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{ "uuid": "shard-uuid-1", "url": put_url }]
            })))
            .mount(&server)
            .await;

        let sc_put = stored_cipher.clone();
        Mock::given(method("PUT"))
            .and(path("/s3/put-1"))
            .respond_with(move |req: &Request| {
                *sc_put.lock().unwrap() = req.body.clone();
                ResponseTemplate::new(200)
            })
            .mount(&server)
            .await;

        let si_fin = stored_index.clone();
        let sh_fin = stored_hash.clone();
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/finish")))
            .respond_with(move |req: &Request| {
                let v: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                *si_fin.lock().unwrap() = v["index"].as_str().unwrap().to_string();
                *sh_fin.lock().unwrap() = v["shards"][0]["hash"].as_str().unwrap().to_string();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": "bridge-fid-rt"
                }))
            })
            .mount(&server)
            .await;

        let sc_info = stored_cipher.clone();
        let si_info = stored_index.clone();
        let sh_info = stored_hash.clone();
        let get_url = format!("{}/s3/get-1", server.uri());
        Mock::given(method("GET"))
            .and(path(format!(
                "/buckets/{bucket_id}/files/bridge-fid-rt/info"
            )))
            .respond_with(move |_req: &Request| {
                let len = sc_info.lock().unwrap().len();
                let idx = si_info.lock().unwrap().clone();
                let h = sh_info.lock().unwrap().clone();
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "bucket": bucket_id,
                    "index": idx,
                    "size": len,
                    "version": 2,
                    "shards": [{
                        "index": 0,
                        "size": len,
                        "hash": h,
                        "url": get_url
                    }]
                }))
            })
            .mount(&server)
            .await;

        let sc_get = stored_cipher.clone();
        Mock::given(method("GET"))
            .and(path("/s3/get-1"))
            .respond_with(move |req: &Request| {
                let data = sc_get.lock().unwrap().clone();
                if let Some(range) = req.headers.get("range").and_then(|v| v.to_str().ok()) {
                    let spec = range.strip_prefix("bytes=").unwrap();
                    let (s, e) = spec.split_once('-').unwrap();
                    let start: usize = s.parse().unwrap();
                    let end: usize = e.parse().unwrap();
                    ResponseTemplate::new(206).set_body_bytes(data[start..=end].to_vec())
                } else {
                    ResponseTemplate::new(200).set_body_bytes(data)
                }
            })
            .mount(&server)
            .await;

        let cfg = AppConfig {
            bridge_url: server.uri(),
            ..Default::default()
        };
        let bridge = StorageBridgeImpl::new(&cfg, None).unwrap();
        let creds = BridgeCredentials {
            bridge_user: "u".into(),
            bridge_pass: "p".into(),
        };

        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src.bin");
        let dst = tmp.path().join("dst.bin");
        let payload: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &payload).unwrap();

        let fid = bridge
            .upload_from_file(&creds, MNEMONIC, bucket_id, &src)
            .await
            .unwrap();
        assert_eq!(fid, "bridge-fid-rt");

        let written = bridge
            .download_to_file(&creds, MNEMONIC, bucket_id, &fid, &dst)
            .await
            .unwrap();
        assert_eq!(written, payload.len() as u64);
        assert_eq!(std::fs::read(&dst).unwrap(), payload);

        let sub = bridge
            .download_range(&creds, MNEMONIC, bucket_id, &fid, 12345, 500)
            .await
            .unwrap();
        assert_eq!(sub, &payload[12345..12845]);

        // Zero-length range read short-circuits cleanly
        assert!(
            bridge
                .download_range(&creds, MNEMONIC, bucket_id, &fid, 0, 0)
                .await
                .unwrap()
                .is_empty()
        );
        let ws_bridge = bridge.with_workspace_header(Some("ws-hdr".into()));

        // Zero-byte upload must be rejected
        let zero_src = tmp.path().join("zero.bin");
        std::fs::write(&zero_src, b"").unwrap();
        assert!(
            ws_bridge
                .upload_from_file(&creds, MNEMONIC, bucket_id, &zero_src)
                .await
                .is_err()
        );

        // Legacy v1 mirrors + multi-shard range download + zero-byte download
        let index_bytes = [0x11u8; 32];
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = drive_api::crypto::file_key_derivation::generate_file_key(
            MNEMONIC,
            bucket_id,
            &index_bytes,
        )
        .unwrap();
        let multi_plain = b"hello_first_shard|second_shard_end".to_vec();
        let mut multi_ct = multi_plain.clone();
        drive_api::crypto::aes_ctr_cipher::CtrStreamCipher::new(&key, &iv)
            .apply_in_place(&mut multi_ct);

        let shard0 = multi_ct[..18].to_vec();
        let shard1 = multi_ct[18..].to_vec();
        let shard0_url = format!("{}/s3/legacy-0", server.uri());
        let shard1_url = format!("{}/s3/legacy-1", server.uri());

        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/legacy-fid/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "bucket": bucket_id,
                "index": hex::encode(index_bytes),
                "size": multi_plain.len(),
                "version": 1,
                "shards": []
            })))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/legacy-fid")))
            .and(query_param("skip", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"index": 0, "size": shard0.len(), "hash": "", "parity": false, "url": shard0_url},
                {"index": 1, "size": shard1.len(), "hash": "", "parity": false, "url": shard1_url},
                {"index": 2, "size": 10, "hash": "", "parity": true, "url": shard0_url}
            ])))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/legacy-fid")))
            .and(query_param("skip", "3"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;

        let s0 = shard0.clone();
        Mock::given(method("GET"))
            .and(path("/s3/legacy-0"))
            .respond_with(move |req: &Request| {
                let range = req
                    .headers
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .unwrap();
                let (a, b) = range
                    .strip_prefix("bytes=")
                    .unwrap()
                    .split_once('-')
                    .unwrap();
                ResponseTemplate::new(206).set_body_bytes(
                    s0[a.parse::<usize>().unwrap()..=b.parse::<usize>().unwrap()].to_vec(),
                )
            })
            .mount(&server)
            .await;

        let s1 = shard1.clone();
        Mock::given(method("GET"))
            .and(path("/s3/legacy-1"))
            .respond_with(move |req: &Request| {
                let range = req
                    .headers
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .unwrap();
                let (a, b) = range
                    .strip_prefix("bytes=")
                    .unwrap()
                    .split_once('-')
                    .unwrap();
                ResponseTemplate::new(206).set_body_bytes(
                    s1[a.parse::<usize>().unwrap()..=b.parse::<usize>().unwrap()].to_vec(),
                )
            })
            .mount(&server)
            .await;

        let got_multi = bridge
            .download_range(&creds, MNEMONIC, bucket_id, "legacy-fid", 6, 20)
            .await
            .unwrap();
        assert_eq!(got_multi, &multi_plain[6..26]);

        // Hash mismatch detection on download_to_file
        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/bad-hash/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "bucket": bucket_id,
                "index": hex::encode(index_bytes),
                "size": 5,
                "version": 2,
                "shards": [{"index": 0, "size": 5, "hash": "0000", "url": format!("{}/s3/get-1", server.uri())}]
            })))
            .mount(&server)
            .await;
        assert!(
            bridge
                .download_to_file(&creds, MNEMONIC, bucket_id, "bad-hash", &dst)
                .await
                .is_err()
        );

        // Zero-byte download creates empty file
        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/zero-fid/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "bucket": bucket_id, "index": hex::encode(index_bytes), "size": 0, "version": 2, "shards": []
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/zero-fid")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let zero_dst = tmp.path().join("zero_out.bin");
        assert_eq!(
            bridge
                .download_to_file(&creds, MNEMONIC, bucket_id, "zero-fid", &zero_dst)
                .await
                .unwrap(),
            0
        );
        assert_eq!(std::fs::read(&zero_dst).unwrap().len(), 0);
    }

    #[tokio::test]
    async fn parses_v2_info_response_without_shard_size() {
        let server = MockServer::start().await;
        let bucket_id = "dddddddddddddddddddddddd";
        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let bridge = StorageBridgeImpl::new(&cfg, None).unwrap();
        let creds = BridgeCredentials {
            bridge_user: "u".into(),
            bridge_pass: "p".into(),
        };

        let index_bytes = [0x22u8; 32];
        let index_hex = hex::encode(index_bytes);
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = drive_api::crypto::file_key_derivation::generate_file_key(
            MNEMONIC,
            bucket_id,
            &index_bytes,
        )
        .unwrap();
        let plaintext = b"v2 bridge payload without per-shard size".to_vec();
        let mut ciphertext = plaintext.clone();
        drive_api::crypto::aes_ctr_cipher::CtrStreamCipher::new(&key, &iv)
            .apply_in_place(&mut ciphertext);
        let mut hasher = drive_api::crypto::file_key_derivation::ShardHasher::new();
        hasher.update(&ciphertext);
        let shard_hash = hasher.finalize_hex();

        let shard_url = format!("{}/s3/v2-no-size", server.uri());
        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/v2-fid/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "index": index_hex,
                "bucket": bucket_id,
                "mimetype": "application/octet-stream",
                "created": "2026-11-25T18:03:59.063Z",
                "version": 2,
                "size": plaintext.len(),
                "renewal": "2027-02-23T18:03:59.063Z",
                "filename": "5c75ae06-a14d-446f-bf08-624ee4f2f7d9",
                "id": "v2-fid",
                "shards": [{
                    "index": 0,
                    "hash": shard_hash,
                    "url": shard_url
                }]
            })))
            .mount(&server)
            .await;

        let ct_for_get = ciphertext.clone();
        Mock::given(method("GET"))
            .and(path("/s3/v2-no-size"))
            .respond_with(move |req: &Request| {
                if let Some(range) = req.headers.get("range").and_then(|v| v.to_str().ok()) {
                    let spec = range.strip_prefix("bytes=").unwrap();
                    let (a, b) = spec.split_once('-').unwrap();
                    let start: usize = a.parse().unwrap();
                    let end: usize = b.parse().unwrap();
                    ResponseTemplate::new(206).set_body_bytes(ct_for_get[start..=end].to_vec())
                } else {
                    ResponseTemplate::new(200).set_body_bytes(ct_for_get.clone())
                }
            })
            .mount(&server)
            .await;

        let (got_index, got_size, got_shards) = bridge
            .get_download_info(&creds, bucket_id, "v2-fid")
            .await
            .unwrap();
        assert_eq!(got_index, index_hex);
        assert_eq!(got_size, plaintext.len() as u64);
        assert_eq!(got_shards.len(), 1);
        assert_eq!(got_shards[0].size, got_size);

        let range = bridge
            .download_range_with_info(MNEMONIC, bucket_id, &got_index, got_size, &got_shards, 3, 6)
            .await
            .unwrap();
        assert_eq!(range, &plaintext[3..9]);

        let tmp = TempDir::new().unwrap();
        let dst = tmp.path().join("v2_out.bin");
        let written = bridge
            .download_to_file(&creds, MNEMONIC, bucket_id, "v2-fid", &dst)
            .await
            .unwrap();
        assert_eq!(written, plaintext.len() as u64);
        assert_eq!(std::fs::read(&dst).unwrap(), plaintext);
    }
}
