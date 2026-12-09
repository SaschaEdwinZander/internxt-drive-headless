use super::bridge_transfer_dto::{
    FinishShard, FinishUploadPayload, FinishUploadResponse, StartUploadItem, StartUploadPayload,
    StartUploadResponse, UploadedPartRef,
};
use super::{StorageBridgeImpl, http_err};
use crate::http_retry_policy::{
    is_retryable_reqwest_error, is_retryable_status, retry_after_header,
};
use drive_api::app_error::{AppError, Result};
use drive_api::crypto::aes_ctr_cipher::CtrStreamCipher;
use drive_api::crypto::file_key_derivation::{
    ShardHasher, generate_file_key, generate_random_index,
};
use drive_api::domain_model::BridgeCredentials;
use futures::stream::{self, StreamExt};
use reqwest::StatusCode;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE};
use std::path::Path;
use tokio::io::AsyncReadExt;
use tracing::{debug, warn};

const MULTIPART_THRESHOLD: u64 = 100 * 1024 * 1024; // 100 MiB
const MULTIPART_PART_SIZE: usize = 15 * 1024 * 1024; // 15 MiB
const MAX_PRESIGNED_URL_REFRESHES: u32 = 2;

#[derive(Debug)]
enum UploadStageError {
    PresignedUrlExpired(String),
    Fatal(AppError),
}

impl From<AppError> for UploadStageError {
    fn from(err: AppError) -> Self {
        Self::Fatal(err)
    }
}

impl From<std::io::Error> for UploadStageError {
    fn from(err: std::io::Error) -> Self {
        Self::Fatal(AppError::Io(err))
    }
}

impl StorageBridgeImpl {
    pub(super) async fn upload_from_file_impl(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        src_path: &Path,
    ) -> Result<String> {
        let meta = tokio::fs::metadata(src_path).await?;
        let file_size = meta.len();
        if file_size == 0 {
            return Err(AppError::Bridge(
                "Zero-byte files must not be uploaded to Bridge".into(),
            ));
        }

        let max_outer = self
            .retry_policy
            .max_retries
            .min(MAX_PRESIGNED_URL_REFRESHES);
        for outer_attempt in 0..=max_outer {
            match self
                .upload_from_file_once(creds, mnemonic, bucket_id, src_path, file_size)
                .await
            {
                Ok(file_id) => return Ok(file_id),
                Err(UploadStageError::PresignedUrlExpired(msg)) if outer_attempt < max_outer => {
                    let delay = self.retry_policy.compute_delay(outer_attempt, None);
                    warn!(
                        outer_attempt = outer_attempt + 1,
                        max_outer,
                        wait_ms = delay.as_millis() as u64,
                        detail = %msg,
                        "Presigned upload URL rejected (403); requesting fresh startUpload URLs"
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(UploadStageError::PresignedUrlExpired(msg)) => {
                    return Err(AppError::Bridge(msg));
                }
                Err(UploadStageError::Fatal(err)) => return Err(err),
            }
        }

        Err(AppError::Bridge(
            "Upload failed after exhausting presigned URL refreshes".into(),
        ))
    }

    async fn upload_from_file_once(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        src_path: &Path,
        file_size: u64,
    ) -> std::result::Result<String, UploadStageError> {
        let index = generate_random_index();
        let iv: [u8; 16] = index[..16].try_into().unwrap();
        let key = generate_file_key(mnemonic, bucket_id, &index)?;
        let index_hex = hex::encode(index);

        let parts_count = if file_size > MULTIPART_THRESHOLD {
            file_size.div_ceil(MULTIPART_PART_SIZE as u64) as usize
        } else {
            1
        };

        let start_url = format!(
            "{}/v2/buckets/{bucket_id}/files/start?multiparts={parts_count}",
            self.base_url
        );
        let start_body = StartUploadPayload {
            uploads: vec![StartUploadItem {
                index: 0,
                size: file_size,
            }],
        };
        let resp = self
            .send_with_retry("bridge.start_upload", || {
                Ok(self
                    .http
                    .post(&start_url)
                    .headers(self.build_basic_headers(creds, false)?)
                    .json(&start_body))
            })
            .await?;
        let st = resp.status();
        let txt = resp.text().await.map_err(http_err)?;
        if !st.is_success() {
            return Err(UploadStageError::Fatal(AppError::Bridge(format!(
                "Bridge startUpload failed ({st}): {txt}"
            ))));
        }
        let start_resp: StartUploadResponse = serde_json::from_str(&txt)
            .map_err(|e| AppError::Bridge(format!("Invalid startUpload JSON: {e}")))?;
        let entry = start_resp
            .uploads
            .into_iter()
            .next()
            .ok_or_else(|| AppError::Bridge("Empty startUpload response".into()))?;

        let finish_shard = if parts_count == 1 {
            let put_url = entry
                .url
                .ok_or_else(|| AppError::Bridge("Missing single-part upload URL".into()))?;
            let hash = self
                .upload_single_part(&put_url, src_path, file_size, &key, &iv)
                .await?;
            FinishShard {
                hash,
                uuid: entry.uuid,
                upload_id: None,
                parts: None,
            }
        } else {
            let urls = entry
                .urls
                .ok_or_else(|| AppError::Bridge("Missing multipart upload URLs".into()))?;
            let upload_id = entry
                .upload_id
                .ok_or_else(|| AppError::Bridge("Missing UploadId".into()))?;
            let (hash, parts) = self.upload_multi_parts(urls, src_path, &key, &iv).await?;
            FinishShard {
                hash,
                uuid: entry.uuid,
                upload_id: Some(upload_id),
                parts: Some(parts),
            }
        };

        let finish_url = format!("{}/v2/buckets/{bucket_id}/files/finish", self.base_url);
        let finish_payload = FinishUploadPayload {
            index: index_hex,
            shards: vec![finish_shard],
        };
        let finish_resp = self
            .send_with_retry("bridge.finish_upload", || {
                Ok(self
                    .http
                    .post(&finish_url)
                    .headers(self.build_basic_headers(creds, false)?)
                    .json(&finish_payload))
            })
            .await?;
        let fst = finish_resp.status();
        let ftxt = finish_resp.text().await.map_err(http_err)?;
        if !fst.is_success() {
            return Err(UploadStageError::Fatal(AppError::Bridge(format!(
                "Bridge finishUpload failed ({fst}): {ftxt}"
            ))));
        }
        let finished: FinishUploadResponse = serde_json::from_str(&ftxt)
            .map_err(|e| AppError::Bridge(format!("Invalid finishUpload JSON: {e}")))?;
        debug!(file_id = %finished.id, file_size, "Bridge upload completed");
        Ok(finished.id)
    }

    async fn upload_single_part(
        &self,
        put_url: &str,
        src_path: &Path,
        file_size: u64,
        key: &[u8; 32],
        iv: &[u8; 16],
    ) -> std::result::Result<String, UploadStageError> {
        for attempt in 0..=self.retry_policy.max_retries {
            let mut f = tokio::fs::File::open(src_path).await?;
            let mut cipher = CtrStreamCipher::new(key, iv);
            let mut hasher = ShardHasher::new();

            // Stream in 256 KiB chunks so memory stays tiny even up to 100 MiB
            let (tx, rx) =
                tokio::sync::mpsc::channel::<std::result::Result<bytes::Bytes, std::io::Error>>(8);
            let hash_task = tokio::spawn(async move {
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    match f.read(&mut buf).await {
                        Ok(0) => break,
                        Ok(n) => {
                            let slice = &mut buf[..n];
                            cipher.apply_in_place(slice);
                            hasher.update(slice);
                            let chunk = bytes::Bytes::copy_from_slice(slice);
                            if tx.send(Ok(chunk)).await.is_err() {
                                return Err(AppError::Bridge("Upload stream aborted".into()));
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e)).await;
                            return Err(AppError::Bridge("Failed reading source file".into()));
                        }
                    }
                }
                Ok(hasher.finalize_hex())
            });

            let body_stream = tokio_stream_wrapper(rx);
            let send_res = self
                .s3_http
                .put(put_url)
                .header(CONTENT_TYPE, "application/octet-stream")
                .header(CONTENT_LENGTH, file_size)
                .body(reqwest::Body::wrap_stream(body_stream))
                .send()
                .await;

            match send_res {
                Ok(resp) => {
                    let st = resp.status();
                    if st.is_success() {
                        let hash = hash_task.await.map_err(|e| {
                            AppError::Bridge(format!("Hash task join error: {e}"))
                        })??;
                        return Ok(hash);
                    }
                    hash_task.abort();
                    if st == StatusCode::FORBIDDEN {
                        let txt = resp.text().await.unwrap_or_default();
                        return Err(UploadStageError::PresignedUrlExpired(format!(
                            "PUT upload forbidden ({st}): {txt}"
                        )));
                    }
                    if is_retryable_status(st) && attempt < self.retry_policy.max_retries {
                        let delay = self
                            .retry_policy
                            .compute_delay(attempt, retry_after_header(resp.headers()));
                        let txt = resp.text().await.unwrap_or_default();
                        warn!(
                            status = st.as_u16(),
                            attempt = attempt + 1,
                            max_retries = self.retry_policy.max_retries,
                            wait_ms = delay.as_millis() as u64,
                            file_size,
                            body = %txt,
                            "Single-part S3 PUT returned transient status, retrying from byte 0"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    let txt = resp.text().await.unwrap_or_default();
                    return Err(UploadStageError::Fatal(AppError::Bridge(format!(
                        "PUT upload failed ({st}): {txt}"
                    ))));
                }
                Err(err) => {
                    hash_task.abort();
                    if is_retryable_reqwest_error(&err) && attempt < self.retry_policy.max_retries {
                        let delay = self.retry_policy.compute_delay(attempt, None);
                        warn!(
                            attempt = attempt + 1,
                            max_retries = self.retry_policy.max_retries,
                            wait_ms = delay.as_millis() as u64,
                            file_size,
                            error = %err,
                            "Single-part S3 PUT transport error, retrying from byte 0"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Err(UploadStageError::Fatal(http_err(err)));
                }
            }
        }

        Err(UploadStageError::Fatal(AppError::Bridge(format!(
            "PUT upload failed after {} retries",
            self.retry_policy.max_retries
        ))))
    }

    async fn upload_multi_parts(
        &self,
        urls: Vec<String>,
        src_path: &Path,
        key: &[u8; 32],
        iv: &[u8; 16],
    ) -> std::result::Result<(String, Vec<UploadedPartRef>), UploadStageError> {
        let mut f = tokio::fs::File::open(src_path).await?;
        let mut cipher = CtrStreamCipher::new(key, iv);
        let mut hasher = ShardHasher::new();

        let batch_limit = self.multipart_concurrency.max(1);
        let mut part_jobs: Vec<(usize, String, bytes::Bytes)> = Vec::new();
        let mut idx = 0usize;
        let mut all_parts = Vec::with_capacity(urls.len());

        for url in urls {
            idx += 1;
            let mut part_buf = vec![0u8; MULTIPART_PART_SIZE];
            let mut filled = 0usize;
            while filled < MULTIPART_PART_SIZE {
                let n = f.read(&mut part_buf[filled..]).await?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                break;
            }
            part_buf.truncate(filled);
            cipher.apply_in_place(&mut part_buf);
            hasher.update(&part_buf);
            part_jobs.push((idx, url, bytes::Bytes::from(part_buf)));

            if part_jobs.len() >= batch_limit {
                let batch = std::mem::take(&mut part_jobs);
                let mut uploaded = self.flush_part_batch(batch).await?;
                all_parts.append(&mut uploaded);
            }
        }
        if !part_jobs.is_empty() {
            let mut uploaded = self.flush_part_batch(part_jobs).await?;
            all_parts.append(&mut uploaded);
        }

        all_parts.sort_by_key(|p| p.part_number);
        Ok((hasher.finalize_hex(), all_parts))
    }

    async fn flush_part_batch(
        &self,
        batch: Vec<(usize, String, bytes::Bytes)>,
    ) -> std::result::Result<Vec<UploadedPartRef>, UploadStageError> {
        let concurrency = self.multipart_concurrency.max(1);
        let results: Vec<std::result::Result<UploadedPartRef, UploadStageError>> =
            stream::iter(batch)
                .map(|(part_number, url, data)| async move {
                    self.upload_one_multipart_chunk(part_number, &url, data)
                        .await
                })
                .buffer_unordered(concurrency)
                .collect()
                .await;

        results.into_iter().collect()
    }

    async fn upload_one_multipart_chunk(
        &self,
        part_number: usize,
        url: &str,
        data: bytes::Bytes,
    ) -> std::result::Result<UploadedPartRef, UploadStageError> {
        let len = data.len();
        for attempt in 0..=self.retry_policy.max_retries {
            let send_res = self
                .s3_http
                .put(url)
                .header(CONTENT_LENGTH, len)
                .body(data.clone())
                .send()
                .await;

            match send_res {
                Ok(resp) => {
                    let st = resp.status();
                    if st.is_success() {
                        let etag = resp
                            .headers()
                            .get("etag")
                            .and_then(|v| v.to_str().ok())
                            .map(|s| s.to_string())
                            .ok_or_else(|| {
                                AppError::Bridge(format!(
                                    "Missing ETag on multipart part {part_number}"
                                ))
                            })?;
                        return Ok(UploadedPartRef { part_number, etag });
                    }
                    if st == StatusCode::FORBIDDEN {
                        let txt = resp.text().await.unwrap_or_default();
                        return Err(UploadStageError::PresignedUrlExpired(format!(
                            "Multipart part {part_number} forbidden ({st}): {txt}"
                        )));
                    }
                    if is_retryable_status(st) && attempt < self.retry_policy.max_retries {
                        let delay = self
                            .retry_policy
                            .compute_delay(attempt, retry_after_header(resp.headers()));
                        let txt = resp.text().await.unwrap_or_default();
                        warn!(
                            part_number,
                            status = st.as_u16(),
                            attempt = attempt + 1,
                            max_retries = self.retry_policy.max_retries,
                            wait_ms = delay.as_millis() as u64,
                            body = %txt,
                            "Multipart chunk PUT returned transient status, retrying chunk"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    let txt = resp.text().await.unwrap_or_default();
                    return Err(UploadStageError::Fatal(AppError::Bridge(format!(
                        "Multipart part {part_number} failed ({st}): {txt}"
                    ))));
                }
                Err(err) => {
                    if is_retryable_reqwest_error(&err) && attempt < self.retry_policy.max_retries {
                        let delay = self.retry_policy.compute_delay(attempt, None);
                        warn!(
                            part_number,
                            attempt = attempt + 1,
                            max_retries = self.retry_policy.max_retries,
                            wait_ms = delay.as_millis() as u64,
                            error = %err,
                            "Multipart chunk PUT transport error, retrying chunk"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Err(UploadStageError::Fatal(http_err(err)));
                }
            }
        }

        Err(UploadStageError::Fatal(AppError::Bridge(format!(
            "Multipart part {part_number} failed after {} retries",
            self.retry_policy.max_retries
        ))))
    }
}

fn tokio_stream_wrapper(
    mut rx: tokio::sync::mpsc::Receiver<std::result::Result<bytes::Bytes, std::io::Error>>,
) -> impl futures::Stream<Item = std::result::Result<bytes::Bytes, std::io::Error>> {
    futures::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive_api::app_config::AppConfig;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn uploads_multi_parts_and_collects_etags() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/p1"))
            .respond_with(ResponseTemplate::new(200).insert_header("etag", "\"etag-1\""))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/p2"))
            .respond_with(ResponseTemplate::new(200).insert_header("etag", "\"etag-2\""))
            .mount(&server)
            .await;

        let cfg = AppConfig {
            bridge_url: server.uri(),
            ..Default::default()
        };
        let bridge = StorageBridgeImpl::new(&cfg, None).unwrap();
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("multi.bin");
        std::fs::write(&src, b"small multipart payload").unwrap();

        let (hash, parts) = bridge
            .upload_multi_parts(
                vec![
                    format!("{}/p1", server.uri()),
                    format!("{}/p2", server.uri()),
                ],
                &src,
                &[1u8; 32],
                &[2u8; 16],
            )
            .await
            .unwrap();
        assert_eq!(hash.len(), 40);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].part_number, 1);
        assert_eq!(parts[0].etag, "\"etag-1\"");

        // Error case: missing ETag on part upload
        Mock::given(method("PUT"))
            .and(path("/no-etag"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        assert!(
            bridge
                .flush_part_batch(vec![(
                    1,
                    format!("{}/no-etag", server.uri()),
                    bytes::Bytes::from_static(b"x"),
                )])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn retries_transient_errors_across_start_put_finish_and_multipart_chunks() {
        const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let server = MockServer::start().await;
        let bucket_id = "dddddddddddddddddddddddd";
        let put_url = format!("{}/s3/retry-put", server.uri());

        // startUpload fails once with 503 then succeeds
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/start")))
            .respond_with(ResponseTemplate::new(503).set_body_string("busy"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/start")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{ "uuid": "u-retry", "url": put_url }]
            })))
            .mount(&server)
            .await;

        // Single-part PUT fails once with 502 then succeeds
        Mock::given(method("PUT"))
            .and(path("/s3/retry-put"))
            .respond_with(ResponseTemplate::new(502).set_body_string("bad gateway"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/s3/retry-put"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        // finishUpload fails once with 429 then succeeds
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/finish")))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/finish")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "fid-after-retries"
            })))
            .mount(&server)
            .await;

        let cfg = AppConfig {
            bridge_url: server.uri(),
            upload_concurrency: 1,
            upload_max_retries: 4,
            upload_retry_backoff_ms: 0,
            upload_timeout_secs: 30,
            ..Default::default()
        };
        let bridge = StorageBridgeImpl::new(&cfg, None).unwrap();
        assert_eq!(bridge.multipart_concurrency, 1);

        let creds = BridgeCredentials {
            bridge_user: "u".into(),
            bridge_pass: "p".into(),
        };
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("payload.bin");
        std::fs::write(&src, b"retryable upload data").unwrap();

        let fid = bridge
            .upload_from_file_impl(&creds, MNEMONIC, bucket_id, &src)
            .await
            .unwrap();
        assert_eq!(fid, "fid-after-retries");

        // Multipart per-part retry: part 1 fails twice with 500, part 2 succeeds immediately
        Mock::given(method("PUT"))
            .and(path("/mp/1"))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/mp/1"))
            .respond_with(ResponseTemplate::new(200).insert_header("etag", "\"e1\""))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/mp/2"))
            .respond_with(ResponseTemplate::new(200).insert_header("etag", "\"e2\""))
            .mount(&server)
            .await;

        let mut parts = bridge
            .flush_part_batch(vec![
                (
                    1,
                    format!("{}/mp/1", server.uri()),
                    bytes::Bytes::from_static(b"aaa"),
                ),
                (
                    2,
                    format!("{}/mp/2", server.uri()),
                    bytes::Bytes::from_static(b"bbb"),
                ),
            ])
            .await
            .unwrap();
        parts.sort_by_key(|p| p.part_number);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].etag, "\"e1\"");
        assert_eq!(parts[1].etag, "\"e2\"");
    }

    #[tokio::test]
    async fn refreshes_presigned_url_on_403_during_upload() {
        const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let server = MockServer::start().await;
        let bucket_id = "eeeeeeeeeeeeeeeeeeeeeeee";
        let expired_url = format!("{}/s3/expired", server.uri());
        let fresh_url = format!("{}/s3/fresh", server.uri());

        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/start")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{ "uuid": "u-exp", "url": expired_url }]
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/start")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{ "uuid": "u-fresh", "url": fresh_url }]
            })))
            .mount(&server)
            .await;

        Mock::given(method("PUT"))
            .and(path("/s3/expired"))
            .respond_with(ResponseTemplate::new(403).set_body_string("Request has expired"))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/s3/fresh"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{bucket_id}/files/finish")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "fid-refreshed-url"
            })))
            .mount(&server)
            .await;

        let cfg = AppConfig {
            bridge_url: server.uri(),
            upload_max_retries: 3,
            upload_retry_backoff_ms: 0,
            ..Default::default()
        };
        let bridge = StorageBridgeImpl::new(&cfg, None).unwrap();
        let creds = BridgeCredentials {
            bridge_user: "u".into(),
            bridge_pass: "p".into(),
        };
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("exp.bin");
        std::fs::write(&src, b"presigned refresh payload").unwrap();

        let fid = bridge
            .upload_from_file_impl(&creds, MNEMONIC, bucket_id, &src)
            .await
            .unwrap();
        assert_eq!(fid, "fid-refreshed-url");
    }
}
