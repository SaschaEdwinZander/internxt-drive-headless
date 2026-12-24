use crate::app_error::{AppError, Result};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

const TOTP_STEP_SECS: u64 = 30;
const TOTP_MODULO: u32 = 1_000_000;

pub const ENV_TOTP_SECRET_FILE: &str = "INTERNXT_DRIVE_HEADLESS_TOTP_SECRET_FILE";
pub const ENV_TOTP_SECRET: &str = "INTERNXT_DRIVE_HEADLESS_TOTP_SECRET";

/// Extracts a raw Base32 secret from either a plain Base32 string or an `otpauth://` URI
/// and decodes it according to RFC 4648 (case-insensitive, ignoring spaces, hyphens, and `=` padding).
pub fn decode_base32(input: &str) -> Result<Vec<u8>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AppError::Auth("TOTP secret cannot be empty".into()));
    }

    let raw_secret = if trimmed.starts_with("otpauth://") {
        let parsed =
            Url::parse(trimmed).map_err(|e| AppError::Auth(format!("Invalid otpauth URI: {e}")))?;
        parsed
            .query_pairs()
            .find(|(k, _)| k == "secret")
            .map(|(_, v)| v.into_owned())
            .ok_or_else(|| {
                AppError::Auth("otpauth URI is missing required 'secret' query parameter".into())
            })?
    } else {
        trimmed.to_string()
    };

    let mut bits: u32 = 0;
    let mut bit_count: u8 = 0;
    let mut out = Vec::new();
    let mut saw_padding = false;

    for ch in raw_secret.chars() {
        if ch.is_ascii_whitespace() || ch == '-' {
            continue;
        }
        if ch == '=' {
            saw_padding = true;
            continue;
        }
        if saw_padding {
            return Err(AppError::Auth(
                "Invalid Base32 TOTP secret: unexpected character after '=' padding".into(),
            ));
        }
        let val: u32 = match ch.to_ascii_uppercase() {
            'A'..='Z' => (ch.to_ascii_uppercase() as u32) - ('A' as u32),
            '2'..='7' => 26 + ((ch as u32) - ('2' as u32)),
            _ => {
                return Err(AppError::Auth(format!(
                    "Invalid character '{ch}' in Base32 TOTP secret"
                )));
            }
        };
        bits = (bits << 5) | val;
        bit_count += 5;
        if bit_count >= 8 {
            bit_count -= 8;
            out.push(((bits >> bit_count) & 0xff) as u8);
            bits &= (1u32 << bit_count) - 1;
        }
    }

    if out.is_empty() {
        return Err(AppError::Auth(
            "TOTP secret does not decode to any key bytes".into(),
        ));
    }

    Ok(out)
}

/// Generates a 6-digit RFC 6238 HMAC-SHA1 TOTP code for the given Unix timestamp (seconds).
pub fn generate_totp_at(secret: &str, unix_secs: u64) -> Result<String> {
    let key = decode_base32(secret)?;
    let counter = unix_secs / TOTP_STEP_SECS;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key)
        .map_err(|e| AppError::Auth(format!("Invalid TOTP HMAC key: {e}")))?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();

    let offset = (digest[19] & 0x0f) as usize;
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    let code = binary % TOTP_MODULO;
    Ok(format!("{code:06}"))
}

/// Generates a 6-digit RFC 6238 HMAC-SHA1 TOTP code for the current wall-clock time.
pub fn generate_totp(secret: &str) -> Result<String> {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| AppError::Auth(format!("System clock is before Unix epoch: {e}")))?
        .as_secs();
    generate_totp_at(secret, unix_secs)
}

/// Reads and trims a TOTP secret (Base32 or `otpauth://` URI) from disk.
pub fn read_totp_secret_file(path: &Path) -> Result<String> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        AppError::Auth(format!(
            "Failed to read TOTP secret file '{}': {e}",
            path.display()
        ))
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Auth(format!(
            "TOTP secret file '{}' is empty",
            path.display()
        )));
    }
    Ok(trimmed.to_string())
}

/// Resolves a 6-digit TOTP code using priority:
/// 1. explicit `--totp-secret-file`
/// 2. `INTERNXT_DRIVE_HEADLESS_TOTP_SECRET_FILE`
/// 3. `INTERNXT_DRIVE_HEADLESS_TOTP_SECRET`
/// 4. `totp_secret` embedded in the credentials JSON file
pub fn resolve_totp_code(
    totp_secret_file: Option<&Path>,
    embedded_totp_secret: Option<&str>,
) -> Result<Option<String>> {
    let secret = if let Some(path) = totp_secret_file.filter(|p| !p.as_os_str().is_empty()) {
        Some(read_totp_secret_file(path)?)
    } else if let Some(env_path) = std::env::var(ENV_TOTP_SECRET_FILE)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(read_totp_secret_file(Path::new(&env_path))?)
    } else if let Some(env_secret) = std::env::var(ENV_TOTP_SECRET)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(env_secret)
    } else {
        embedded_totp_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    match secret {
        Some(s) => Ok(Some(generate_totp(&s)?)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFC_SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

    #[test]
    fn matches_rfc6238_sha1_vectors() {
        assert_eq!(generate_totp_at(RFC_SECRET, 59).unwrap(), "287082");
        assert_eq!(
            generate_totp_at(RFC_SECRET, 1_111_111_109).unwrap(),
            "081804"
        );
        assert_eq!(
            generate_totp_at(RFC_SECRET, 1_234_567_890).unwrap(),
            "005924"
        );
        assert_eq!(
            generate_totp_at(RFC_SECRET, 2_000_000_000).unwrap(),
            "279037"
        );
    }

    #[test]
    fn accepts_lowercase_spaces_hyphens_padding_and_otpauth_uri() {
        let formatted = "gezd gnbv-gy3t qojq gezd gnbv gy3t qojq====";
        assert_eq!(
            generate_totp_at(formatted, 1_234_567_890).unwrap(),
            "005924"
        );

        let uri = "otpauth://totp/Internxt:user@example.com?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Internxt";
        assert_eq!(generate_totp_at(uri, 1_234_567_890).unwrap(), "005924");
    }

    #[test]
    fn rejects_empty_and_invalid_secrets() {
        assert!(decode_base32("").is_err());
        assert!(decode_base32("   ").is_err());
        assert!(decode_base32("INVALID!1890").is_err());
        assert!(decode_base32("GEZD=GNBV").is_err());
        assert!(decode_base32("otpauth://totp/Internxt:u?issuer=Internxt").is_err());
        assert!(decode_base32("otpauth://[").is_err());
    }
}
