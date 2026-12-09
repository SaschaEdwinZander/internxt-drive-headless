use crate::app_error::{AppError, Result};
use bip39::{Language, Mnemonic};
use rand::RngCore;
use ripemd::Ripemd160;
use sha2::{Digest, Sha256, Sha512};

pub fn validate_mnemonic(phrase: &str) -> Result<Mnemonic> {
    Mnemonic::parse_in_normalized(Language::English, phrase)
        .map_err(|e| AppError::Crypto(format!("Invalid BIP39 mnemonic: {e}")))
}

pub fn generate_random_index() -> [u8; 32] {
    let mut index = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut index);
    index
}

/// Derives the 32-byte AES-256-CTR file key matching `@internxt/inxt-js` `GenerateFileKey`:
/// 1. `seed = bip39_to_seed(mnemonic, "")` (64 bytes)
/// 2. `bucket_key = sha512(seed || hex::decode(bucket_id))` (64 bytes)
/// 3. `file_key = sha512(bucket_key[0..32] || index)[0..32]`
pub fn generate_file_key(mnemonic: &str, bucket_id: &str, index: &[u8]) -> Result<[u8; 32]> {
    let parsed = validate_mnemonic(mnemonic)?;
    let seed = parsed.to_seed_normalized("");
    let bucket_bytes = hex::decode(bucket_id)
        .map_err(|e| AppError::Crypto(format!("Invalid bucket_id hex: {e}")))?;

    let mut h1 = Sha512::new();
    h1.update(seed);
    h1.update(&bucket_bytes);
    let bucket_key = h1.finalize();

    let mut h2 = Sha512::new();
    h2.update(&bucket_key[..32]);
    h2.update(index);
    let file_key_full = h2.finalize();

    let mut key = [0u8; 32];
    key.copy_from_slice(&file_key_full[..32]);
    Ok(key)
}

/// Computes `ripemd160(sha256(data))` as used by Internxt shard hashing.
pub fn shard_hash_bytes(data: &[u8]) -> [u8; 20] {
    let sha = Sha256::digest(data);
    let ripe = Ripemd160::digest(sha);
    let mut out = [0u8; 20];
    out.copy_from_slice(&ripe);
    out
}

pub struct ShardHasher {
    sha: Sha256,
}

impl Default for ShardHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl ShardHasher {
    pub fn new() -> Self {
        Self { sha: Sha256::new() }
    }

    pub fn update(&mut self, chunk: &[u8]) {
        self.sha.update(chunk);
    }

    pub fn finalize_hex(self) -> String {
        let sha_digest = self.sha.finalize();
        let ripe = Ripemd160::digest(sha_digest);
        hex::encode(ripe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_inxt_js_generate_file_key_vector() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let bucket_id = "0123456789abcdef0123456789abcdef";
        let index = hex::decode("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff")
            .unwrap();
        let key = generate_file_key(mnemonic, bucket_id, &index).unwrap();
        assert_eq!(
            hex::encode(key),
            "db3f9013d3c6dbc65947f9b2eda62bb091fa462a6a9d40ef9c5dbc52f92cde65"
        );
    }

    #[test]
    fn matches_inxt_js_shard_hash_vector() {
        let ciphertext = hex::decode(
            "69eb344bae6d4796be9482d19e859aecf1cd4dba28ad163ea6e8adacd7ba59b2b95205529db940fdc6eb110483aea7aecc5bb9b49c193887e1d0b8b6a4212a88",
        )
        .unwrap();
        assert_eq!(
            hex::encode(shard_hash_bytes(&ciphertext)),
            "3a2e45a9e2eae2174ef6abb53c3dcc186b457646"
        );
    }

    #[test]
    fn streams_shard_hash_and_validates_inputs() {
        let data = b"hello streaming shard hash";
        let mut hasher = ShardHasher::default();
        hasher.update(&data[..10]);
        hasher.update(&data[10..]);
        assert_eq!(hasher.finalize_hex(), hex::encode(shard_hash_bytes(data)));

        let idx = generate_random_index();
        assert_eq!(idx.len(), 32);

        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        assert!(generate_file_key(mnemonic, "not-hex", &idx).is_err());
        assert!(validate_mnemonic("invalid words").is_err());
    }
}
