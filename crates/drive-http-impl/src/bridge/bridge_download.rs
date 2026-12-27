use super::{StorageBridgeImpl, http_err};
use drive_api::app_error::{AppError, Result};
use drive_api::crypto::aes_ctr_cipher::{CtrStreamCipher, decrypt_at_offset};
use drive_api::crypto::file_key_derivation::{ShardHasher, generate_file_key};
use drive_api::domain_model::{
    BridgeCredentials, DownloadLinksResponse, DownloadShard, LegacyMirror,
};
use drive_api::storage_bridge::StorageBridge;
use futures::stream::TryStreamExt;
use reqwest::header::RANGE;
use std::path::Path;
use tokio::io::AsyncWriteExt;

impl StorageBridgeImpl {
    pub(super) async fn get_download_info_impl(
        &self,
        creds: &BridgeCredentials,
        bucket_id: &str,
        file_id: &str,
    ) -> Result<(String, u64, Vec<DownloadShard>)> {
        let info_url = format!("{}/buckets/{bucket_id}/files/{file_id}/info", self.base_url);
        let resp = self
            .send_with_retry("bridge.download_info", || {
                Ok(self
                    .http
                    .get(&info_url)
                    .headers(self.build_basic_headers(creds, true)?))
            })
            .await?;
        let status = resp.status();
        let body = resp.text().await.map_err(http_err)?;
        if !status.is_success() {
            return Err(AppError::Bridge(format!(
                "Bridge /info failed ({status}): {body}"
            )));
        }

        let parsed: DownloadLinksResponse = serde_json::from_str(&body)
            .map_err(|e| AppError::Bridge(format!("Invalid /info JSON: {e}; body={body}")))?;

        if parsed.version.unwrap_or(1) >= 2 && !parsed.shards.is_empty() {
            let mut shards = parsed.shards;
            shards.sort_by_key(|s| s.index);
            if shards.len() == 1 && shards[0].size == 0 {
                shards[0].size = parsed.size;
            }
            return Ok((parsed.index, parsed.size, shards));
        }

        // Legacy v1 fallback: fetch mirrors list
        let mut shards = Vec::new();
        let mut skip = 0usize;
        let limit = 3usize;
        loop {
            let mirrors_url = format!(
                "{}/buckets/{bucket_id}/files/{file_id}?limit={limit}&skip={skip}&exclude=",
                self.base_url
            );
            let r = self
                .send_with_retry("bridge.legacy_mirrors", || {
                    Ok(self
                        .http
                        .get(&mirrors_url)
                        .headers(self.build_basic_headers(creds, false)?))
                })
                .await?;
            let st = r.status();
            let txt = r.text().await.map_err(http_err)?;
            if !st.is_success() {
                return Err(AppError::Bridge(format!(
                    "Bridge mirrors failed ({st}): {txt}"
                )));
            }
            let batch: Vec<LegacyMirror> = serde_json::from_str(&txt)
                .map_err(|e| AppError::Bridge(format!("Invalid mirrors JSON: {e}")))?;
            if batch.is_empty() {
                break;
            }
            let batch_len = batch.len();
            for m in batch {
                if !m.parity {
                    shards.push(DownloadShard {
                        index: m.index,
                        size: m.size,
                        hash: m.hash,
                        url: m.url,
                    });
                }
            }
            if batch_len < limit {
                break;
            }
            skip += batch_len;
        }
        shards.sort_by_key(|s| s.index);
        Ok((parsed.index, parsed.size, shards))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn download_range_with_info_impl(
        &self,
        mnemonic: &str,
        bucket_id: &str,
        index_hex: &str,
        total_size: u64,
        shards: &[DownloadShard],
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>> {
        if length == 0 || offset >= total_size {
            return Ok(Vec::new());
        }
        let clamped_len = (length as u64).min(total_size - offset) as usize;
        if shards.len() != 1 {
            return self
                .download_range_multi_shard(
                    mnemonic,
                    bucket_id,
                    index_hex,
                    shards,
                    offset,
                    clamped_len,
                )
                .await;
        }

        let index_bytes = hex::decode(index_hex)
            .map_err(|e| AppError::Crypto(format!("Invalid index hex: {e}")))?;
        if index_bytes.len() < 16 {
            return Err(AppError::Crypto("File index shorter than 16 bytes".into()));
        }
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = generate_file_key(mnemonic, bucket_id, &index_bytes)?;

        let end = offset + clamped_len as u64 - 1;
        let range_header = format!("bytes={offset}-{end}");
        let resp = self
            .send_with_retry("s3.download_range", || {
                Ok(self
                    .s3_http
                    .get(&shards[0].url)
                    .header(RANGE, &range_header))
            })
            .await?;
        let st = resp.status();
        if !st.is_success() && st.as_u16() != 206 {
            let txt = resp.text().await.unwrap_or_default();
            return Err(AppError::Bridge(format!(
                "Range download failed ({st}): {txt}"
            )));
        }
        let encrypted = resp.bytes().await.map_err(http_err)?;
        Ok(decrypt_at_offset(&encrypted, &key, &iv, offset))
    }

    async fn download_range_multi_shard(
        &self,
        mnemonic: &str,
        bucket_id: &str,
        index_hex: &str,
        shards: &[DownloadShard],
        offset: u64,
        length: usize,
    ) -> Result<Vec<u8>> {
        let index_bytes = hex::decode(index_hex)
            .map_err(|e| AppError::Crypto(format!("Invalid index hex: {e}")))?;
        if index_bytes.len() < 16 {
            return Err(AppError::Crypto("File index shorter than 16 bytes".into()));
        }
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = generate_file_key(mnemonic, bucket_id, &index_bytes)?;

        let mut out = Vec::with_capacity(length);
        let target_end = offset + length as u64;
        let mut shard_start = 0u64;

        for shard in shards {
            let shard_end = shard_start + shard.size;
            if shard_end > offset && shard_start < target_end {
                let req_start = offset.max(shard_start) - shard_start;
                let req_end = target_end.min(shard_end) - shard_start - 1;
                let range_header = format!("bytes={req_start}-{req_end}");
                let resp = self
                    .send_with_retry("s3.download_multi_shard_range", || {
                        Ok(self.s3_http.get(&shard.url).header(RANGE, &range_header))
                    })
                    .await?;
                let st = resp.status();
                if !st.is_success() && st.as_u16() != 206 {
                    let txt = resp.text().await.unwrap_or_default();
                    return Err(AppError::Bridge(format!(
                        "Multi-shard range download failed ({st}): {txt}"
                    )));
                }
                let enc = resp.bytes().await.map_err(http_err)?;
                let abs_pos = shard_start + req_start;
                let dec = decrypt_at_offset(&enc, &key, &iv, abs_pos);
                out.extend_from_slice(&dec);
            }
            shard_start = shard_end;
        }
        Ok(out)
    }

    pub(super) async fn download_to_file_impl(
        &self,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        dest_path: &Path,
    ) -> Result<u64> {
        let (index_hex, total_size, shards) =
            self.get_download_info(creds, bucket_id, file_id).await?;
        if total_size == 0 {
            tokio::fs::File::create(dest_path).await?;
            return Ok(0);
        }

        let index_bytes = hex::decode(&index_hex)
            .map_err(|e| AppError::Crypto(format!("Invalid index hex: {e}")))?;
        let iv: [u8; 16] = index_bytes[..16]
            .try_into()
            .map_err(|_| AppError::Crypto("File index shorter than 16 bytes".into()))?;
        let key = generate_file_key(mnemonic, bucket_id, &index_bytes)?;
        let mut cipher = CtrStreamCipher::new(&key, &iv);

        let mut out = tokio::fs::File::create(dest_path).await?;
        let mut written = 0u64;

        for shard in shards {
            let resp = self
                .send_with_retry("s3.download_shard", || Ok(self.s3_http.get(&shard.url)))
                .await?;
            let st = resp.status();
            if !st.is_success() {
                let txt = resp.text().await.unwrap_or_default();
                return Err(AppError::Bridge(format!(
                    "Shard download failed ({st}): {txt}"
                )));
            }
            let mut hasher = ShardHasher::new();
            let mut stream = resp.bytes_stream();
            while let Some(chunk) = stream.try_next().await.map_err(http_err)? {
                hasher.update(&chunk);
                let mut plain = chunk.to_vec();
                cipher.apply_in_place(&mut plain);
                out.write_all(&plain).await?;
                written += plain.len() as u64;
            }
            let got_hash = hasher.finalize_hex();
            if !shard.hash.is_empty() && got_hash != shard.hash {
                return Err(AppError::Bridge(format!(
                    "Shard hash mismatch: expected {}, got {got_hash}",
                    shard.hash
                )));
            }
        }
        out.flush().await?;
        Ok(written)
    }
}
