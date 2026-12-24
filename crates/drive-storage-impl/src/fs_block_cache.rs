use async_trait::async_trait;
use dashmap::DashMap;
use drive_api::app_error::Result;
use drive_api::block_cache::BlockCache;
use drive_api::domain_model::{BridgeCredentials, DownloadShard};
use drive_api::storage_bridge::StorageBridge;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Mutex;
use tracing::{debug, warn};

const INFO_CACHE_TTL: Duration = Duration::from_secs(180);

#[derive(Clone)]
struct CachedDownloadInfo {
    fetched_at: Instant,
    index_hex: String,
    total_size: u64,
    shards: Vec<DownloadShard>,
}

type InFlightMap = DashMap<(String, String, String, u64), Arc<Mutex<()>>>;

#[derive(Clone)]
pub struct BlockCacheImpl {
    cache_dir: PathBuf,
    block_size: usize,
    prefetch_blocks: usize,
    max_bytes: u64,
    in_flight: Arc<InFlightMap>,
    info_cache: Arc<DashMap<(String, String, String), CachedDownloadInfo>>,
    evict_lock: Arc<Mutex<()>>,
}

impl BlockCacheImpl {
    pub fn new(
        cache_dir: PathBuf,
        block_size: usize,
        prefetch_blocks: usize,
        max_bytes: u64,
    ) -> Result<Self> {
        std::fs::create_dir_all(&cache_dir)?;
        Ok(Self {
            cache_dir,
            block_size: block_size.max(64 * 1024),
            prefetch_blocks,
            max_bytes,
            in_flight: Arc::new(DashMap::new()),
            info_cache: Arc::new(DashMap::new()),
            evict_lock: Arc::new(Mutex::new(())),
        })
    }

    fn safe_file_key(file_id: &str) -> String {
        file_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    fn block_path(&self, bucket_id: &str, file_id: &str, version: &str, block_idx: u64) -> PathBuf {
        let key = Self::safe_file_key(file_id);
        let version_key = Self::version_key(bucket_id, file_id, version);
        self.cache_dir
            .join(format!("{key}_{version_key}_{block_idx}.blk"))
    }

    fn version_key(bucket_id: &str, file_id: &str, version: &str) -> String {
        let digest = Sha256::digest(format!("{bucket_id}\0{file_id}\0{version}").as_bytes());
        digest
            .iter()
            .take(16)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    async fn get_download_info_cached(
        &self,
        bridge: &dyn StorageBridge,
        creds: &BridgeCredentials,
        bucket_id: &str,
        file_id: &str,
        version: &str,
        force_refresh: bool,
    ) -> Result<(String, u64, Vec<DownloadShard>)> {
        let cache_key = (
            bucket_id.to_string(),
            file_id.to_string(),
            version.to_string(),
        );
        if !force_refresh
            && let Some(entry) = self.info_cache.get(&cache_key)
            && entry.fetched_at.elapsed() < INFO_CACHE_TTL
        {
            return Ok((
                entry.index_hex.clone(),
                entry.total_size,
                entry.shards.clone(),
            ));
        }
        let (index_hex, total_size, shards) =
            bridge.get_download_info(creds, bucket_id, file_id).await?;
        self.info_cache.insert(
            cache_key,
            CachedDownloadInfo {
                fetched_at: Instant::now(),
                index_hex: index_hex.clone(),
                total_size,
                shards: shards.clone(),
            },
        );
        Ok((index_hex, total_size, shards))
    }

    #[allow(clippy::too_many_arguments)]
    async fn get_or_fetch_block(
        &self,
        bridge: &dyn StorageBridge,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        version: &str,
        block_idx: u64,
        block_start: u64,
        block_expected_len: usize,
    ) -> Result<Vec<u8>> {
        let path = self.block_path(bucket_id, file_id, version, block_idx);
        if let Some(bytes) = try_read_exact_block(&path, block_expected_len).await {
            return Ok(bytes);
        }

        let lock = self
            .in_flight
            .entry((
                bucket_id.to_string(),
                file_id.to_string(),
                version.to_string(),
                block_idx,
            ))
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = lock.lock().await;

        // Re-check after acquiring lock in case another task just populated it
        if let Some(bytes) = try_read_exact_block(&path, block_expected_len).await {
            self.in_flight.remove(&(
                bucket_id.to_string(),
                file_id.to_string(),
                version.to_string(),
                block_idx,
            ));
            return Ok(bytes);
        }

        let res = self
            .fetch_block_from_bridge(
                bridge,
                creds,
                mnemonic,
                bucket_id,
                file_id,
                version,
                block_start,
                block_expected_len,
            )
            .await;

        let data = match res {
            Ok(d) => d,
            Err(e) => {
                self.in_flight.remove(&(
                    bucket_id.to_string(),
                    file_id.to_string(),
                    version.to_string(),
                    block_idx,
                ));
                return Err(e);
            }
        };

        let tmp_name = format!(
            ".{}_{}_{}_{}.tmp",
            Self::safe_file_key(file_id),
            Self::version_key(bucket_id, file_id, version),
            block_idx,
            rand::random::<u32>()
        );
        let tmp_path = self.cache_dir.join(tmp_name);
        if let Err(e) = tokio::fs::write(&tmp_path, &data).await {
            warn!(error = %e, "Failed writing block cache temp file");
            let _ = tokio::fs::remove_file(&tmp_path).await;
        } else if let Err(e) = tokio::fs::rename(&tmp_path, &path).await {
            warn!(error = %e, "Failed renaming block cache file");
            let _ = tokio::fs::remove_file(&tmp_path).await;
        }

        self.in_flight.remove(&(
            bucket_id.to_string(),
            file_id.to_string(),
            version.to_string(),
            block_idx,
        ));

        let cache = self.clone();
        tokio::spawn(async move {
            cache.evict_if_needed().await;
        });

        Ok(data)
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_block_from_bridge(
        &self,
        bridge: &dyn StorageBridge,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        version: &str,
        block_start: u64,
        block_expected_len: usize,
    ) -> Result<Vec<u8>> {
        let (index_hex, total_size, shards) = self
            .get_download_info_cached(bridge, creds, bucket_id, file_id, version, false)
            .await?;

        match bridge
            .download_range_with_info(
                mnemonic,
                bucket_id,
                &index_hex,
                total_size,
                &shards,
                block_start,
                block_expected_len,
            )
            .await
        {
            Ok(data) => Ok(data),
            Err(first_err) => {
                debug!(file_id, error = %first_err, "Retrying block fetch after refreshing Bridge /info");
                let (index_hex, total_size, shards) = self
                    .get_download_info_cached(bridge, creds, bucket_id, file_id, version, true)
                    .await?;
                bridge
                    .download_range_with_info(
                        mnemonic,
                        bucket_id,
                        &index_hex,
                        total_size,
                        &shards,
                        block_start,
                        block_expected_len,
                    )
                    .await
            }
        }
    }

    async fn evict_if_needed(&self) {
        let Ok(_guard) = self.evict_lock.try_lock() else {
            return;
        };
        let cache_dir = self.cache_dir.clone();
        let max_bytes = self.max_bytes;
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(entries) = std::fs::read_dir(&cache_dir) else {
                return;
            };
            let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
            let mut total: u64 = 0;
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("blk") {
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    let len = meta.len();
                    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    total += len;
                    files.push((path, len, mtime));
                }
            }
            if total <= max_bytes {
                return;
            }
            let target = (max_bytes as f64 * 0.85) as u64;
            files.sort_by_key(|(_, _, mtime)| *mtime);
            for (path, len, _) in files {
                if total <= target {
                    break;
                }
                if std::fs::remove_file(&path).is_ok() {
                    total = total.saturating_sub(len);
                }
            }
        })
        .await;
    }
}

#[async_trait]
impl BlockCache for BlockCacheImpl {
    fn invalidate_file(&self, file_id: &str) {
        self.info_cache
            .retain(|(_, cached_file_id, _), _| cached_file_id != file_id);
        let prefix = format!("{}_", Self::safe_file_key(file_id));
        if let Ok(entries) = std::fs::read_dir(&self.cache_dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && name.starts_with(&prefix)
                    && name.ends_with(".blk")
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_range(
        &self,
        bridge: Arc<dyn StorageBridge>,
        creds: &BridgeCredentials,
        mnemonic: &str,
        bucket_id: &str,
        file_id: &str,
        version: &str,
        total_size: u64,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>> {
        if total_size == 0 || len == 0 || offset >= total_size {
            return Ok(Vec::new());
        }

        let actual_len = (len as u64).min(total_size - offset) as usize;
        let bs = self.block_size as u64;
        let first_block = offset / bs;
        let last_block = (offset + actual_len as u64 - 1) / bs;
        let total_blocks = total_size.div_ceil(bs);

        let mut out = Vec::with_capacity(actual_len);
        let mut cursor = offset;
        let target_end = offset + actual_len as u64;

        for block_idx in first_block..=last_block {
            let block_start = block_idx * bs;
            let block_expected_len = bs.min(total_size - block_start) as usize;
            let block_data = self
                .get_or_fetch_block(
                    bridge.as_ref(),
                    creds,
                    mnemonic,
                    bucket_id,
                    file_id,
                    version,
                    block_idx,
                    block_start,
                    block_expected_len,
                )
                .await?;

            let slice_start = (cursor - block_start) as usize;
            let slice_end = (target_end - block_start).min(block_data.len() as u64) as usize;
            if slice_end > slice_start {
                out.extend_from_slice(&block_data[slice_start..slice_end]);
            }
            cursor = block_start + block_expected_len as u64;
        }

        // Background prefetch of subsequent blocks
        if self.prefetch_blocks > 0 && last_block + 1 < total_blocks {
            let max_prefetch = (last_block + 1 + self.prefetch_blocks as u64).min(total_blocks);
            for next_idx in (last_block + 1)..max_prefetch {
                let b_path = self.block_path(bucket_id, file_id, version, next_idx);
                if b_path.exists() {
                    continue;
                }
                let key = (
                    bucket_id.to_string(),
                    file_id.to_string(),
                    version.to_string(),
                    next_idx,
                );
                if self.in_flight.contains_key(&key) {
                    continue;
                }
                let cache = self.clone();
                let bridge = bridge.clone();
                let creds = creds.clone();
                let mnemonic = mnemonic.to_string();
                let bucket_id = bucket_id.to_string();
                let file_id = file_id.to_string();
                let version = version.to_string();
                let block_start = next_idx * bs;
                let block_len = bs.min(total_size - block_start) as usize;

                tokio::spawn(async move {
                    if let Err(e) = cache
                        .get_or_fetch_block(
                            bridge.as_ref(),
                            &creds,
                            &mnemonic,
                            &bucket_id,
                            &file_id,
                            &version,
                            next_idx,
                            block_start,
                            block_len,
                        )
                        .await
                    {
                        debug!(file_id, block_idx = next_idx, error = %e, "Prefetch failed");
                    }
                });
            }
        }

        Ok(out)
    }
}

async fn try_read_exact_block(path: &Path, expected_len: usize) -> Option<Vec<u8>> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    if meta.len() != expected_len as u64 {
        return None;
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    if bytes.len() == expected_len {
        Some(bytes)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive_api::app_config::AppConfig;
    use drive_api::crypto::aes_ctr_cipher::CtrStreamCipher;
    use drive_api::crypto::file_key_derivation::{generate_file_key, shard_hash_bytes};
    use drive_http_impl::StorageBridgeImpl;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[test]
    fn block_cache_path_changes_when_content_version_changes() {
        let temp = TempDir::new().unwrap();
        let cache = BlockCacheImpl::new(temp.path().to_path_buf(), 65536, 0, 0).unwrap();

        let original = cache.block_path("bucket", "file", "updated-1:10", 0);
        let updated = cache.block_path("bucket", "file", "updated-2:10", 0);
        assert_ne!(original, updated);
    }

    #[tokio::test]
    async fn caches_blocks_and_serves_unaligned_multi_block_reads() {
        let server = MockServer::start().await;
        let bucket_id = "aaaaaaaaaaaaaaaaaaaaaaaa";
        let file_id = "file-abc-123";
        let index_bytes = [0x33u8; 32];
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = generate_file_key(MNEMONIC, bucket_id, &index_bytes).unwrap();

        // 150 KiB plaintext -> with 64 KiB block_size this spans 3 blocks
        let plaintext: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 251) as u8).collect();
        let mut ciphertext = plaintext.clone();
        let mut cipher = CtrStreamCipher::new(&key, &iv);
        cipher.apply_in_place(&mut ciphertext);
        let hash = hex::encode(shard_hash_bytes(&ciphertext));

        let shard_url = format!("{}/s3/object-1", server.uri());
        let info_body = serde_json::json!({
            "bucket": bucket_id,
            "index": hex::encode(index_bytes),
            "size": plaintext.len(),
            "version": 2,
            "shards": [{
                "index": 0,
                "size": plaintext.len(),
                "hash": hash,
                "url": shard_url,
            }]
        });

        Mock::given(method("GET"))
            .and(path(format!("/buckets/{bucket_id}/files/{file_id}/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(info_body))
            .expect(1)
            .mount(&server)
            .await;

        let ct_clone = ciphertext.clone();
        Mock::given(method("GET"))
            .and(path("/s3/object-1"))
            .respond_with(move |req: &Request| {
                let range = req
                    .headers
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .unwrap();
                let spec = range.strip_prefix("bytes=").unwrap();
                let (s, e) = spec.split_once('-').unwrap();
                let start: usize = s.parse().unwrap();
                let end: usize = e.parse().unwrap();
                ResponseTemplate::new(206).set_body_bytes(ct_clone[start..=end].to_vec())
            })
            .mount(&server)
            .await;

        let cfg = AppConfig {
            bridge_url: server.uri(),
            ..Default::default()
        };
        let bridge: Arc<dyn StorageBridge> = Arc::new(StorageBridgeImpl::new(&cfg, None).unwrap());
        let creds = BridgeCredentials {
            bridge_user: "u".into(),
            bridge_pass: "p".into(),
        };

        let tmp = TempDir::new().unwrap();
        let cache =
            BlockCacheImpl::new(tmp.path().to_path_buf(), 64 * 1024, 0, 1024 * 1024).unwrap();

        // Read across block 0 -> block 1 boundary
        let offset = 60 * 1024u64;
        let len = 10 * 1024usize;
        let got = cache
            .read_range(
                bridge.clone(),
                &creds,
                MNEMONIC,
                bucket_id,
                file_id,
                "v1",
                plaintext.len() as u64,
                offset,
                len,
            )
            .await
            .unwrap();
        assert_eq!(got, &plaintext[offset as usize..(offset as usize + len)]);

        // Second read from block 0..1 should be served completely from disk cache without hitting /info again
        let got2 = cache
            .read_range(
                bridge.clone(),
                &creds,
                MNEMONIC,
                bucket_id,
                file_id,
                "v1",
                plaintext.len() as u64,
                offset,
                len,
            )
            .await
            .unwrap();
        assert_eq!(got2, got);

        // Edge cases: empty / EOF reads
        assert!(
            cache
                .read_range(
                    bridge.clone(),
                    &creds,
                    MNEMONIC,
                    bucket_id,
                    file_id,
                    "v1",
                    0,
                    0,
                    10
                )
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            cache
                .read_range(
                    bridge.clone(),
                    &creds,
                    MNEMONIC,
                    bucket_id,
                    file_id,
                    "v1",
                    plaintext.len() as u64,
                    plaintext.len() as u64,
                    10
                )
                .await
                .unwrap()
                .is_empty()
        );

        // Invalidate removes cached info and .blk files
        cache.invalidate_file(file_id);
        assert!(
            std::fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("blk"))
                .count()
                == 0
        );

        // Eviction test with small max_bytes and prefetch=1
        let small_dir = TempDir::new().unwrap();
        let small_cache =
            BlockCacheImpl::new(small_dir.path().to_path_buf(), 64 * 1024, 1, 70 * 1024).unwrap();
        std::fs::write(small_dir.path().join("old_0.blk"), vec![1u8; 50 * 1024]).unwrap();
        std::fs::write(small_dir.path().join("old_1.blk"), vec![2u8; 50 * 1024]).unwrap();
        small_cache.evict_if_needed().await;
        let remaining: u64 = std::fs::read_dir(small_dir.path())
            .unwrap()
            .flatten()
            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
            .sum();
        assert!(remaining <= 70 * 1024);
    }
}
