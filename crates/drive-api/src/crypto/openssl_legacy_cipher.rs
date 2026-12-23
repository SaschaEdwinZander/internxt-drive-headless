use crate::app_error::{AppError, Result};
use aes::Aes256;
use aes_gcm::{AesGcm, KeyInit, Nonce, aead::Aead, aead::consts::U16};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use cbc::{Decryptor, Encryptor};
use cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use md5::Md5;
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

type Aes256CbcEnc = Encryptor<Aes256>;
type Aes256CbcDec = Decryptor<Aes256>;
type Aes256Gcm16 = AesGcm<Aes256, U16>;

/// 3-round MD5 OpenSSL EVP_BytesToKey derivation used by `@internxt/cli` (`getKeyAndIvFrom`).
fn evp_bytes_to_key_md5_3rounds(secret: &[u8], salt: &[u8; 8]) -> ([u8; 32], [u8; 16]) {
    let mut password = Vec::with_capacity(secret.len() + 8);
    password.extend_from_slice(secret);
    password.extend_from_slice(salt);

    let mut hashes = [[0u8; 16]; 3];
    let mut input = password.clone();
    for slot in &mut hashes {
        let digest = Md5::digest(&input);
        slot.copy_from_slice(&digest);
        input.clear();
        input.extend_from_slice(slot);
        input.extend_from_slice(&password);
    }

    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&hashes[0]);
    key[16..].copy_from_slice(&hashes[1]);
    (key, hashes[2])
}

pub fn openssl_salted_encrypt(plaintext: &str, secret: &str) -> Result<String> {
    let mut salt = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut salt);
    openssl_salted_encrypt_with_salt(plaintext, secret, &salt)
}

pub fn openssl_salted_encrypt_with_salt(
    plaintext: &str,
    secret: &str,
    salt: &[u8; 8],
) -> Result<String> {
    let (key, iv) = evp_bytes_to_key_md5_3rounds(secret.as_bytes(), salt);
    let pt = plaintext.as_bytes();
    let mut buf = vec![0u8; pt.len() + 16];
    buf[..pt.len()].copy_from_slice(pt);

    let enc = Aes256CbcEnc::new(&key.into(), &iv.into())
        .encrypt_padded::<Pkcs7>(&mut buf, pt.len())
        .map_err(|e| AppError::Crypto(format!("AES-256-CBC encrypt failed: {e}")))?;

    let mut out = Vec::with_capacity(16 + enc.len());
    out.extend_from_slice(b"Salted__");
    out.extend_from_slice(salt);
    out.extend_from_slice(enc);
    Ok(hex::encode(out))
}

pub fn openssl_salted_decrypt(hex_cipher: &str, secret: &str) -> Result<String> {
    let bytes = hex::decode(hex_cipher)
        .map_err(|e| AppError::Crypto(format!("Invalid hex ciphertext: {e}")))?;
    if bytes.len() < 16 || &bytes[..8] != b"Salted__" {
        return Err(AppError::Crypto(
            "Ciphertext missing OpenSSL 'Salted__' prefix".into(),
        ));
    }

    let salt: [u8; 8] = bytes[8..16].try_into().unwrap();
    let (key, iv) = evp_bytes_to_key_md5_3rounds(secret.as_bytes(), &salt);

    let mut buf = bytes[16..].to_vec();
    let dec = Aes256CbcDec::new(&key.into(), &iv.into())
        .decrypt_padded::<Pkcs7>(&mut buf)
        .map_err(|e| AppError::Crypto(format!("AES-256-CBC decrypt failed: {e}")))?;

    String::from_utf8(dec.to_vec())
        .map_err(|e| AppError::Crypto(format!("Decrypted text is not valid UTF-8: {e}")))
}

/// Derives `encryptPasswordHash(password, encryptedSalt)` matching `@internxt/cli` `CryptoService`.
pub fn encrypt_password_hash(
    password: &str,
    encrypted_salt_hex: &str,
    app_crypto_secret: &str,
) -> Result<String> {
    let salt_hex = openssl_salted_decrypt(encrypted_salt_hex, app_crypto_secret)?;
    let salt_bytes = hex::decode(salt_hex.trim())
        .map_err(|e| AppError::Crypto(format!("Invalid decrypted salt hex: {e}")))?;

    let mut hash = [0u8; 32];
    pbkdf2_hmac::<Sha1>(password.as_bytes(), &salt_bytes, 10_000, &mut hash);
    let hash_hex = hex::encode(hash);

    openssl_salted_encrypt(&hash_hex, app_crypto_secret)
}

/// Decrypts `@internxt/lib` `aes.encrypt` payload: `base64(salt[64] || iv[16] || tag[16] || ciphertext)`.
pub fn decrypt_lib_aes_gcm(b64: &str, password: &str, iterations: u32) -> Result<String> {
    let raw = BASE64
        .decode(b64)
        .map_err(|e| AppError::Crypto(format!("Invalid base64 payload: {e}")))?;
    if raw.len() <= 96 {
        return Err(AppError::Crypto("Encrypted payload too short".into()));
    }
    let salt = &raw[..64];
    let iv = &raw[64..80];
    let tag = &raw[80..96];
    let ct = &raw[96..];

    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha512>(password.as_bytes(), salt, iterations, &mut key);

    let mut combined = Vec::with_capacity(ct.len() + 16);
    combined.extend_from_slice(ct);
    combined.extend_from_slice(tag);

    let cipher = Aes256Gcm16::new_from_slice(&key)
        .map_err(|e| AppError::Crypto(format!("AES-GCM key init error: {e}")))?;
    let nonce =
        Nonce::try_from(iv).map_err(|_| AppError::Crypto("Invalid AES-GCM IV length".into()))?;
    let pt = cipher
        .decrypt(&nonce, combined.as_slice())
        .map_err(|e| AppError::Crypto(format!("AES-GCM decrypt failed: {e}")))?;

    String::from_utf8(pt)
        .map_err(|e| AppError::Crypto(format!("Decrypted AES-GCM text not UTF-8: {e}")))
}

fn evp_bytes_to_key_pbkdf2_sha256(secret: &[u8], salt: &[u8; 8]) -> ([u8; 32], [u8; 16]) {
    let mut derived = [0u8; 48];
    pbkdf2_hmac::<Sha256>(secret, salt, 10_000, &mut derived);
    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&derived[..32]);
    iv.copy_from_slice(&derived[32..48]);
    (key, iv)
}

/// Encrypts bytes using OpenSSL `enc -aes-256-cbc -pbkdf2 -a` format (`"Salted__" || salt || ct`).
pub fn openssl_salted_encrypt_b64_pbkdf2(plaintext: &[u8], secret: &[u8]) -> Result<String> {
    let mut salt = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut salt);
    let (key, iv) = evp_bytes_to_key_pbkdf2_sha256(secret, &salt);

    let mut buf = vec![0u8; plaintext.len() + 16];
    buf[..plaintext.len()].copy_from_slice(plaintext);

    let enc = Aes256CbcEnc::new(&key.into(), &iv.into())
        .encrypt_padded::<Pkcs7>(&mut buf, plaintext.len())
        .map_err(|e| AppError::Crypto(format!("AES-256-CBC encrypt failed: {e}")))?;

    let mut out = Vec::with_capacity(16 + enc.len());
    out.extend_from_slice(b"Salted__");
    out.extend_from_slice(&salt);
    out.extend_from_slice(enc);
    Ok(BASE64.encode(out))
}

/// Decrypts OpenSSL Base64 salted AES-256-CBC (`-pbkdf2` first, falling back to legacy `-md md5`).
pub fn openssl_salted_decrypt_b64_compat(b64_cipher: &str, secret: &[u8]) -> Result<String> {
    let cleaned: String = b64_cipher
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let bytes = BASE64
        .decode(cleaned)
        .map_err(|e| AppError::Crypto(format!("Invalid base64 ciphertext: {e}")))?;
    if bytes.len() < 16 || &bytes[..8] != b"Salted__" {
        return Err(AppError::Crypto(
            "Ciphertext missing OpenSSL 'Salted__' prefix".into(),
        ));
    }

    let salt: [u8; 8] = bytes[8..16].try_into().unwrap();
    let ct = &bytes[16..];

    let try_decrypt = |key: [u8; 32], iv: [u8; 16]| -> Result<String> {
        let mut buf = ct.to_vec();
        let dec = Aes256CbcDec::new(&key.into(), &iv.into())
            .decrypt_padded::<Pkcs7>(&mut buf)
            .map_err(|e| AppError::Crypto(format!("AES-256-CBC decrypt failed: {e}")))?;
        String::from_utf8(dec.to_vec())
            .map_err(|e| AppError::Crypto(format!("Decrypted text is not valid UTF-8: {e}")))
    };

    let (pbkdf_key, pbkdf_iv) = evp_bytes_to_key_pbkdf2_sha256(secret, &salt);
    if let Ok(plain) = try_decrypt(pbkdf_key, pbkdf_iv) {
        return Ok(plain);
    }

    let (md5_key, md5_iv) = evp_bytes_to_key_md5_3rounds(secret, &salt);
    try_decrypt(md5_key, md5_iv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_node_openssl_salted_vector() {
        let secret = "6KYQBP847D4ATSFA";
        let salt = [1, 2, 3, 4, 5, 6, 7, 8];
        let enc = openssl_salted_encrypt_with_salt("hello-salt-hex", secret, &salt).unwrap();
        assert_eq!(
            enc,
            "53616c7465645f5f01020304050607088dcb63ef150a25059af2801f4be073ef"
        );
        let dec = openssl_salted_decrypt(&enc, secret).unwrap();
        assert_eq!(dec, "hello-salt-hex");
    }

    #[test]
    fn matches_node_lib_aes_gcm_vector() {
        let b64 = "qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqru7u7u7u7u7u7u7u7u7u7tU5PkhGd5/Yg1GGzw6ak7rzGaNHR4XkTG92mRfqLyVayFJ";
        let dec = decrypt_lib_aes_gcm(b64, "my-pass", 2145).unwrap();
        assert_eq!(dec, "secret-private-key");
    }

    #[test]
    fn encrypts_password_hash_and_handles_invalid_inputs() {
        let secret = "6KYQBP847D4ATSFA";
        let random_enc = openssl_salted_encrypt("hello-random", secret).unwrap();
        assert_eq!(
            openssl_salted_decrypt(&random_enc, secret).unwrap(),
            "hello-random"
        );

        let enc_salt = openssl_salted_encrypt("0011223344556677", secret).unwrap();
        let enc_pw_hash = encrypt_password_hash("secret-pass", &enc_salt, secret).unwrap();
        let dec_hash_hex = openssl_salted_decrypt(&enc_pw_hash, secret).unwrap();
        assert_eq!(dec_hash_hex.len(), 64);

        let b64_pbkdf2 = openssl_salted_encrypt_b64_pbkdf2(b"compat-payload", b"key").unwrap();
        assert_eq!(
            openssl_salted_decrypt_b64_compat(&b64_pbkdf2, b"key").unwrap(),
            "compat-payload"
        );

        assert!(openssl_salted_decrypt("not-hex", secret).is_err());
        assert!(openssl_salted_decrypt("001122", secret).is_err());
        assert!(decrypt_lib_aes_gcm("!!!", "p", 1).is_err());
        assert!(decrypt_lib_aes_gcm(&BASE64.encode([0u8; 32]), "p", 1).is_err());
        assert!(openssl_salted_decrypt_b64_compat("!!!", b"k").is_err());
        assert!(openssl_salted_decrypt_b64_compat(&BASE64.encode(b"short"), b"k").is_err());
    }
}
