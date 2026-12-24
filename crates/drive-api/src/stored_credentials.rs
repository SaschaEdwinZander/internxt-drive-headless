use crate::api_dto::UserDto;
use crate::app_error::{AppError, Result};
use crate::crypto::file_key_derivation::validate_mnemonic;
use crate::crypto::openssl_legacy_cipher::{
    openssl_salted_decrypt_b64_compat, openssl_salted_encrypt_b64_pbkdf2,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::Path;
use url::Url;

pub use crate::crypto::totp::{ENV_TOTP_SECRET, ENV_TOTP_SECRET_FILE, resolve_totp_code};

pub const ENV_CREDENTIALS_SECRET_FILE: &str = "INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET_FILE";
pub const ENV_CREDENTIALS_SECRET: &str = "INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    pub email: String,
    pub user_id: String,
    pub uuid: String,
    pub bridge_user: String,
    pub bucket: String,
    pub backups_bucket: Option<String>,
    pub root_folder_id: String,
}

impl From<&UserDto> for UserProfile {
    fn from(u: &UserDto) -> Self {
        Self {
            email: u.email.clone(),
            user_id: u.user_id.clone(),
            uuid: u.uuid.clone(),
            bridge_user: u.bridge_user.clone(),
            bucket: u.bucket.clone(),
            backups_bucket: u.backups_bucket.clone(),
            root_folder_id: u.root_folder_id.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredCredentials {
    pub new_token: String,
    pub mnemonic: String,
    pub private_key: Option<String>,
    pub user: UserProfile,
}

#[derive(Debug, Clone)]
pub struct LoginCheckResult {
    pub s_key: String,
    pub tfa_required: bool,
    pub use_opaque: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncryptedCredentialsFile {
    /// Format A (`secret: Some(base64)`) and Format B (`secret: None`, external secret).
    Encrypted {
        cred_enc: String,
        secret: Option<String>,
        totp_secret: Option<String>,
    },
    /// Format C: plaintext JSON (`{ "email": "...", "password": "..." }`) for
    /// `systemd-creds encrypt` / Docker Secrets.
    Plaintext {
        email: String,
        password: String,
        totp_secret: Option<String>,
    },
}

#[derive(Serialize)]
struct SerializedEncrypted<'a> {
    cred_enc: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    totp_secret: Option<&'a str>,
}

#[derive(Serialize)]
struct SerializedPlaintext<'a> {
    email: &'a str,
    password: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    totp_secret: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCredentialsFile {
    cred_enc: Option<String>,
    secret: Option<String>,
    email: Option<String>,
    password: Option<String>,
    totp_secret: Option<String>,
}

impl Serialize for EncryptedCredentialsFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Encrypted {
                cred_enc,
                secret,
                totp_secret,
            } => SerializedEncrypted {
                cred_enc,
                secret: secret.as_deref(),
                totp_secret: totp_secret.as_deref(),
            }
            .serialize(serializer),
            Self::Plaintext {
                email,
                password,
                totp_secret,
            } => SerializedPlaintext {
                email,
                password,
                totp_secret: totp_secret.as_deref(),
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for EncryptedCredentialsFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = RawCredentialsFile::deserialize(deserializer)?;
        Self::from_raw(raw).map_err(serde::de::Error::custom)
    }
}

impl EncryptedCredentialsFile {
    fn from_raw(raw: RawCredentialsFile) -> Result<Self> {
        let totp_secret = match raw.totp_secret {
            Some(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Err(AppError::Config(
                        "Credentials file field 'totp_secret' cannot be empty".into(),
                    ));
                }
                Some(trimmed.to_string())
            }
            None => None,
        };
        match (raw.cred_enc, raw.secret, raw.email, raw.password) {
            (Some(cred_enc), secret, None, None) => {
                if cred_enc.trim().is_empty() {
                    return Err(AppError::Config(
                        "Credentials file field 'cred_enc' cannot be empty".into(),
                    ));
                }
                Ok(Self::Encrypted {
                    cred_enc,
                    secret,
                    totp_secret,
                })
            }
            (Some(_), _, Some(_), _) | (Some(_), _, _, Some(_)) => Err(AppError::Config(
                "Invalid credentials file: cannot mix encrypted ('cred_enc') and plaintext ('email'/'password') fields".into(),
            )),
            (None, Some(_), _, _) => Err(AppError::Config(
                "Invalid credentials file: 'secret' cannot be set without 'cred_enc'".into(),
            )),
            (None, None, Some(email), Some(password)) => {
                let email_trimmed = email.trim();
                if email_trimmed.is_empty() || password.is_empty() {
                    return Err(AppError::Auth(
                        "Plaintext credentials file must contain non-empty 'email' and 'password'"
                            .into(),
                    ));
                }
                Ok(Self::Plaintext {
                    email: email_trimmed.to_string(),
                    password,
                    totp_secret,
                })
            }
            (None, None, Some(_), None) | (None, None, None, Some(_)) => Err(AppError::Config(
                "Invalid plaintext credentials file: both 'email' and 'password' must be provided"
                    .into(),
            )),
            (None, None, None, None) => Err(AppError::Config(
                "Invalid credentials file: expected either 'cred_enc' (with optional 'secret') or 'email' + 'password'".into(),
            )),
        }
    }

    pub fn parse_json(raw: &str) -> Result<Self> {
        let parsed: RawCredentialsFile = serde_json::from_str(raw)
            .map_err(|e| AppError::Config(format!("Invalid JSON in credentials file: {e}")))?;
        Self::from_raw(parsed)
    }

    pub fn create(email: &str, password: &str, plain_secret: &str) -> Result<Self> {
        Self::create_with_options(email, password, plain_secret, false)
    }

    pub fn create_with_options(
        email: &str,
        password: &str,
        plain_secret: &str,
        omit_secret: bool,
    ) -> Result<Self> {
        if email.trim().is_empty() || password.is_empty() || plain_secret.is_empty() {
            return Err(AppError::Auth(
                "Email, password, and secret must all be non-empty".into(),
            ));
        }
        let secret_bytes = plain_secret.as_bytes();
        let payload = format!("{}:{password}", email.trim());
        let layer1 = openssl_salted_encrypt_b64_pbkdf2(payload.as_bytes(), secret_bytes)?;
        let cred_enc = openssl_salted_encrypt_b64_pbkdf2(layer1.as_bytes(), secret_bytes)?;
        let secret = if omit_secret {
            None
        } else {
            Some(BASE64.encode(secret_bytes))
        };

        Ok(Self::Encrypted {
            cred_enc,
            secret,
            totp_secret: None,
        })
    }

    pub fn totp_secret(&self) -> Option<&str> {
        match self {
            Self::Encrypted { totp_secret, .. } | Self::Plaintext { totp_secret, .. } => {
                totp_secret.as_deref()
            }
        }
    }

    pub fn with_totp_secret(mut self, totp_secret: Option<String>) -> Result<Self> {
        let normalized = match totp_secret {
            Some(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Err(AppError::Config(
                        "Credentials file field 'totp_secret' cannot be empty".into(),
                    ));
                }
                crate::crypto::totp::decode_base32(trimmed)?;
                Some(trimmed.to_string())
            }
            None => None,
        };
        match &mut self {
            Self::Encrypted {
                totp_secret: slot, ..
            }
            | Self::Plaintext {
                totp_secret: slot, ..
            } => *slot = normalized,
        }
        Ok(self)
    }

    pub fn decrypt_credentials(&self) -> Result<(String, String)> {
        self.decrypt_credentials_with_secret_file(None)
    }

    pub fn decrypt_credentials_with_secret_file(
        &self,
        secret_file: Option<&Path>,
    ) -> Result<(String, String)> {
        match self {
            Self::Plaintext {
                email, password, ..
            } => {
                let email_trimmed = email.trim();
                if email_trimmed.is_empty() || password.is_empty() {
                    return Err(AppError::Auth(
                        "Plaintext credentials file must contain non-empty 'email' and 'password'"
                            .into(),
                    ));
                }
                Ok((email_trimmed.to_string(), password.clone()))
            }
            Self::Encrypted {
                cred_enc, secret, ..
            } => {
                let secret_bytes = match secret {
                    Some(embedded_b64) => {
                        let cleaned_secret: String = embedded_b64
                            .chars()
                            .filter(|c| !c.is_ascii_whitespace())
                            .collect();
                        let decoded = BASE64.decode(cleaned_secret).map_err(|e| {
                            AppError::Auth(format!("Invalid Base64 in 'secret' field: {e}"))
                        })?;
                        if decoded.is_empty() {
                            return Err(AppError::Auth("Decoded 'secret' cannot be empty".into()));
                        }
                        decoded
                    }
                    None => resolve_external_secret(secret_file)?,
                };

                let inner_b64 = openssl_salted_decrypt_b64_compat(cred_enc, &secret_bytes)
                    .map_err(|e| {
                        AppError::Auth(format!("Failed outer decrypt of 'cred_enc': {e}"))
                    })?;
                let plain = openssl_salted_decrypt_b64_compat(inner_b64.trim(), &secret_bytes)
                    .map_err(|e| {
                        AppError::Auth(format!("Failed inner decrypt of 'cred_enc': {e}"))
                    })?;

                let (user, pass) = plain
                    .trim_end_matches(['\r', '\n'])
                    .split_once(':')
                    .ok_or_else(|| {
                        AppError::Auth(
                            "Decrypted 'cred_enc' payload must have 'username:password' format"
                                .into(),
                        )
                    })?;
                if user.is_empty() || pass.is_empty() {
                    return Err(AppError::Auth(
                        "Decrypted username or password cannot be empty".into(),
                    ));
                }
                Ok((user.to_string(), pass.to_string()))
            }
        }
    }
}

fn read_secret_file(path: &Path) -> Result<Vec<u8>> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        AppError::Auth(format!(
            "Failed to read credentials secret file '{}': {e}",
            path.display()
        ))
    })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Auth(format!(
            "Credentials secret file '{}' is empty",
            path.display()
        )));
    }
    Ok(trimmed.as_bytes().to_vec())
}

fn resolve_external_secret(secret_file: Option<&Path>) -> Result<Vec<u8>> {
    if let Some(path) = secret_file {
        return read_secret_file(path);
    }

    if let Ok(env_path) = std::env::var(ENV_CREDENTIALS_SECRET_FILE) {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            return read_secret_file(Path::new(trimmed));
        }
    }

    if let Ok(env_secret) = std::env::var(ENV_CREDENTIALS_SECRET)
        && !env_secret.is_empty()
    {
        return Ok(env_secret.into_bytes());
    }

    Err(AppError::Auth(format!(
        "Credentials file omits 'secret', but no external secret was provided. Pass --credentials-secret-file <PATH>, or set {ENV_CREDENTIALS_SECRET_FILE} or {ENV_CREDENTIALS_SECRET}"
    )))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoTokens {
    pub mnemonic: String,
    pub new_token: String,
    pub private_key: String,
}

/// Parses `internxt://login-success?mnemonic=...&newToken=...&privateKey=...`
/// matching `proccess-deeplink.ts` in `drive-desktop-linux`.
pub fn parse_sso_deeplink(raw_url: &str) -> Result<SsoTokens> {
    let parsed =
        Url::parse(raw_url.trim()).map_err(|e| AppError::Auth(format!("Invalid SSO URL: {e}")))?;

    if parsed.scheme() != "internxt" {
        return Err(AppError::Auth(format!(
            "Unsupported URL scheme '{}', expected 'internxt'",
            parsed.scheme()
        )));
    }
    if parsed.host_str() != Some("login-success") {
        return Err(AppError::Auth(format!(
            "Unsupported deeplink host '{:?}', expected 'login-success'",
            parsed.host_str()
        )));
    }

    let mut b64_mnemonic = None;
    let mut b64_token = None;
    let mut b64_pk = None;

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "mnemonic" => b64_mnemonic = Some(v.into_owned()),
            "newToken" => b64_token = Some(v.into_owned()),
            "privateKey" => b64_pk = Some(v.into_owned()),
            _ => {}
        }
    }

    let b64_mnemonic =
        b64_mnemonic.ok_or_else(|| AppError::Auth("Missing 'mnemonic' query parameter".into()))?;
    let b64_token =
        b64_token.ok_or_else(|| AppError::Auth("Missing 'newToken' query parameter".into()))?;
    let b64_pk =
        b64_pk.ok_or_else(|| AppError::Auth("Missing 'privateKey' query parameter".into()))?;

    let mnemonic = decode_b64_utf8(&b64_mnemonic, "mnemonic")?;
    let new_token = decode_b64_utf8(&b64_token, "newToken")?;
    let private_key = decode_b64_utf8(&b64_pk, "privateKey")?;

    validate_mnemonic(&mnemonic)?;

    Ok(SsoTokens {
        mnemonic,
        new_token,
        private_key,
    })
}

fn decode_b64_utf8(input: &str, field: &str) -> Result<String> {
    let bytes = BASE64
        .decode(input.as_bytes())
        .map_err(|e| AppError::Auth(format!("Invalid base64 in '{field}': {e}")))?;
    String::from_utf8(bytes).map_err(|e| AppError::Auth(format!("Invalid UTF-8 in '{field}': {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static SECRET_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn parses_valid_deeplink() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
        let url = format!(
            "internxt://login-success?mnemonic={}&newToken={}&privateKey={}",
            BASE64.encode(mnemonic),
            BASE64.encode("jwt.token.here"),
            BASE64.encode("pk-data")
        );
        let res = parse_sso_deeplink(&url).unwrap();
        assert_eq!(res.mnemonic, mnemonic);
        assert_eq!(res.new_token, "jwt.token.here");
        assert_eq!(res.private_key, "pk-data");
    }

    #[test]
    fn rejects_invalid_mnemonic() {
        let url = format!(
            "internxt://login-success?mnemonic={}&newToken={}&privateKey={}",
            BASE64.encode("not a valid mnemonic"),
            BASE64.encode("jwt"),
            BASE64.encode("pk")
        );
        assert!(parse_sso_deeplink(&url).is_err());
    }

    #[test]
    fn decrypts_real_openssl_pbkdf2_double_encrypted_vector() {
        let doc = EncryptedCredentialsFile::Encrypted {
            secret: Some("TXlUZXN0U2VjcmV0ITQy".into()),
            cred_enc: "U2FsdGVkX1/o/K33apxURPnN6zVh0b6PIxlZ0lBo4AFgOdjjCzkw5ZkhM+IfMdtcTyqydODSXKhNI2Yzu6ZcDrn2E2nn7jz92GPWA+8jMiLDipXFwW8gPQCOVCJNYTV0".into(),
            totp_secret: None,
        };
        let (email, pass) = doc.decrypt_credentials().unwrap();
        assert_eq!(email, "alice@example.com");
        assert_eq!(pass, "p@ss:word!");
    }

    #[test]
    fn decrypts_real_openssl_md5_double_encrypted_vector() {
        let doc = EncryptedCredentialsFile::Encrypted {
            secret: Some("TXlUZXN0U2VjcmV0ITQy".into()),
            cred_enc: "U2FsdGVkX19xJXwTSUogaOdV+64fgzsYDSWZwvTe9RrmLyIP4vvLAO+H11InzGPHgFL9LJcZ5v7nSavdH95G+kCJyp8kReEIsoHFHThfDAsr3oPAsKfL+Se0HvhLgoe5".into(),
            totp_secret: None,
        };
        let (email, pass) = doc.decrypt_credentials().unwrap();
        assert_eq!(email, "alice@example.com");
        assert_eq!(pass, "p@ss:word!");
    }

    #[test]
    fn creates_and_roundtrips_format_a_and_validates_inputs() {
        assert!(EncryptedCredentialsFile::create("  ", "pw", "sec").is_err());
        assert!(EncryptedCredentialsFile::create("a@b.c", "", "sec").is_err());
        assert!(EncryptedCredentialsFile::create("a@b.c", "pw", "").is_err());

        let created =
            EncryptedCredentialsFile::create(" user@test.io ", "p@ss:123", "my-secret").unwrap();
        let json = serde_json::to_string(&created).unwrap();
        assert!(json.contains("\"cred_enc\""));
        assert!(json.contains("\"secret\""));
        let reparsed = EncryptedCredentialsFile::parse_json(&json).unwrap();
        let (email, pass) = reparsed.decrypt_credentials().unwrap();
        assert_eq!(email, "user@test.io");
        assert_eq!(pass, "p@ss:123");

        let EncryptedCredentialsFile::Encrypted { cred_enc, .. } = created else {
            panic!("expected Encrypted variant");
        };

        let bad_b64 = EncryptedCredentialsFile::Encrypted {
            secret: Some("not!base64".into()),
            cred_enc: cred_enc.clone(),
            totp_secret: None,
        };
        assert!(bad_b64.decrypt_credentials().is_err());

        let empty_sec = EncryptedCredentialsFile::Encrypted {
            secret: Some("".into()),
            cred_enc,
            totp_secret: None,
        };
        assert!(empty_sec.decrypt_credentials().is_err());
    }

    #[test]
    fn format_b_resolves_secret_from_cli_file_env_file_and_env_secret() {
        let _guard = SECRET_ENV_LOCK.lock().unwrap();
        unsafe {
            std::env::remove_var(ENV_CREDENTIALS_SECRET_FILE);
            std::env::remove_var(ENV_CREDENTIALS_SECRET);
        }

        let created = EncryptedCredentialsFile::create_with_options(
            "b@example.com",
            "pw:B!",
            "sep-secret",
            true,
        )
        .unwrap();
        let json = serde_json::to_string(&created).unwrap();
        assert!(json.contains("\"cred_enc\""));
        assert!(!json.contains("\"secret\""));

        // Also accepts explicit `"secret": null`
        let EncryptedCredentialsFile::Encrypted { ref cred_enc, .. } = created else {
            panic!("expected Encrypted");
        };
        let null_secret_json = format!(r#"{{"cred_enc":"{cred_enc}","secret":null}}"#);
        let parsed_null = EncryptedCredentialsFile::parse_json(&null_secret_json).unwrap();
        assert_eq!(parsed_null, created);

        // No secret configured -> AppError::Auth
        assert!(matches!(
            created.decrypt_credentials_with_secret_file(None),
            Err(AppError::Auth(_))
        ));

        let tmp = tempfile::tempdir().unwrap();
        let cli_secret_path = tmp.path().join("cli.secret");
        let env_secret_path = tmp.path().join("env.secret");
        let empty_secret_path = tmp.path().join("empty.secret");
        std::fs::write(&cli_secret_path, "  sep-secret \n").unwrap();
        std::fs::write(&env_secret_path, "sep-secret\n").unwrap();
        std::fs::write(&empty_secret_path, "   \n").unwrap();

        // 3. Env INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET
        unsafe {
            std::env::set_var(ENV_CREDENTIALS_SECRET, "sep-secret");
        }
        let (email, pass) = created.decrypt_credentials_with_secret_file(None).unwrap();
        assert_eq!(email, "b@example.com");
        assert_eq!(pass, "pw:B!");

        // 2. Env INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET_FILE takes precedence over env secret
        unsafe {
            std::env::set_var(ENV_CREDENTIALS_SECRET, "wrong-secret");
            std::env::set_var(ENV_CREDENTIALS_SECRET_FILE, &env_secret_path);
        }
        let (email, pass) = created.decrypt_credentials_with_secret_file(None).unwrap();
        assert_eq!(email, "b@example.com");
        assert_eq!(pass, "pw:B!");

        // 1. Explicit CLI --credentials-secret-file takes precedence over env vars
        unsafe {
            std::env::set_var(ENV_CREDENTIALS_SECRET_FILE, tmp.path().join("nonexistent"));
        }
        let (email, pass) = created
            .decrypt_credentials_with_secret_file(Some(&cli_secret_path))
            .unwrap();
        assert_eq!(email, "b@example.com");
        assert_eq!(pass, "pw:B!");

        // Empty secret file is rejected
        assert!(matches!(
            created.decrypt_credentials_with_secret_file(Some(&empty_secret_path)),
            Err(AppError::Auth(_))
        ));

        unsafe {
            std::env::remove_var(ENV_CREDENTIALS_SECRET_FILE);
            std::env::remove_var(ENV_CREDENTIALS_SECRET);
        }
    }

    #[test]
    fn format_c_plaintext_and_invalid_mixed_documents() {
        let doc = EncryptedCredentialsFile::parse_json(
            r#"{"email": " plain@example.com ", "password": "s3cr3t:value"}"#,
        )
        .unwrap();
        let (email, pass) = doc.decrypt_credentials().unwrap();
        assert_eq!(email, "plain@example.com");
        assert_eq!(pass, "s3cr3t:value");

        // Empty email or password rejected
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{"email": "  ", "password": "pw"}"#),
            Err(AppError::Auth(_))
        ));
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{"email": "a@b.c", "password": ""}"#),
            Err(AppError::Auth(_))
        ));

        // Partial plaintext rejected
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{"email": "a@b.c"}"#),
            Err(AppError::Config(_))
        ));
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{"password": "pw"}"#),
            Err(AppError::Config(_))
        ));

        // Mixed encrypted + plaintext rejected
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(
                r#"{"cred_enc": "abc", "email": "a@b.c", "password": "pw"}"#
            ),
            Err(AppError::Config(_))
        ));

        // Secret without cred_enc rejected
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{"secret": "abc"}"#),
            Err(AppError::Config(_))
        ));

        // Empty object / empty cred_enc / unknown field rejected
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{}"#),
            Err(AppError::Config(_))
        ));
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{"cred_enc": "   "}"#),
            Err(AppError::Config(_))
        ));
        assert!(matches!(
            EncryptedCredentialsFile::parse_json(r#"{"email":"a@b.c","password":"pw","extra":1}"#),
            Err(AppError::Config(_))
        ));
    }

    #[test]
    fn validates_deeplink_errors_and_converts_user_profile() {
        assert!(parse_sso_deeplink("not a url").is_err());
        assert!(parse_sso_deeplink("https://login-success?mnemonic=a").is_err());
        assert!(parse_sso_deeplink("internxt://other-host?mnemonic=a").is_err());
        assert!(
            parse_sso_deeplink("internxt://login-success?newToken=eA==&privateKey=eA==").is_err()
        );
        assert!(
            parse_sso_deeplink("internxt://login-success?mnemonic=eA==&privateKey=eA==").is_err()
        );
        assert!(
            parse_sso_deeplink("internxt://login-success?mnemonic=eA==&newToken=eA==").is_err()
        );
        assert!(
            parse_sso_deeplink(
                "internxt://login-success?mnemonic=!!!&newToken=eA==&privateKey=eA=="
            )
            .is_err()
        );

        let dto = UserDto {
            email: "u@example.com".into(),
            user_id: "42".into(),
            mnemonic: "m".into(),
            root_folder_id: "root".into(),
            name: None,
            lastname: None,
            uuid: "u-uuid".into(),
            username: None,
            bridge_user: "buser".into(),
            bucket: "bkt".into(),
            backups_bucket: Some("bbkt".into()),
            keys: None,
        };
        let profile = UserProfile::from(&dto);
        assert_eq!(profile.email, "u@example.com");
        assert_eq!(profile.backups_bucket.as_deref(), Some("bbkt"));
    }

    #[test]
    fn parses_totp_secret_and_resolves_totp_code_precedence() {
        let _guard = SECRET_ENV_LOCK.lock().unwrap();
        unsafe {
            std::env::remove_var(ENV_TOTP_SECRET_FILE);
            std::env::remove_var(ENV_TOTP_SECRET);
        }

        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let doc = EncryptedCredentialsFile::create("u@e.com", "pw", "sec")
            .unwrap()
            .with_totp_secret(Some(format!("  {secret}  ")))
            .unwrap();
        assert_eq!(doc.totp_secret(), Some(secret));
        let json = serde_json::to_string(&doc).unwrap();
        let reparsed = EncryptedCredentialsFile::parse_json(&json).unwrap();
        assert_eq!(reparsed.totp_secret(), Some(secret));

        let plain = EncryptedCredentialsFile::parse_json(
            r#"{"email":"u@e.com","password":"pw","totp_secret":"GEZDGNBVGY3TQOJQ"}"#,
        )
        .unwrap();
        assert_eq!(plain.totp_secret(), Some("GEZDGNBVGY3TQOJQ"));

        assert!(
            EncryptedCredentialsFile::parse_json(
                r#"{"email":"u@e.com","password":"pw","totp_secret":"   "}"#
            )
            .is_err()
        );
        assert!(
            EncryptedCredentialsFile::create("u@e.com", "pw", "sec")
                .unwrap()
                .with_totp_secret(Some("not-valid!18".into()))
                .is_err()
        );

        assert_eq!(resolve_totp_code(None, None).unwrap(), None);
        let from_embedded = resolve_totp_code(None, Some(secret)).unwrap().unwrap();
        assert_eq!(from_embedded.len(), 6);
        assert!(from_embedded.chars().all(|c| c.is_ascii_digit()));

        let tmp = tempfile::tempdir().unwrap();
        let bad_file = tmp.path().join("bad.totp");
        std::fs::write(&bad_file, "!!!").unwrap();
        // Explicit file takes precedence over embedded secret
        assert!(resolve_totp_code(Some(&bad_file), Some(secret)).is_err());

        let good_file = tmp.path().join("good.totp");
        std::fs::write(&good_file, format!("{secret}\n")).unwrap();
        let from_file = resolve_totp_code(Some(&good_file), None).unwrap().unwrap();
        assert_eq!(from_file.len(), 6);
        assert!(from_file.chars().all(|c| c.is_ascii_digit()));
    }
}
