use async_trait::async_trait;
use drive_api::app_config::AppConfig;
use drive_api::app_error::{AppError, Result};
use drive_api::credentials_store::{CredentialsFileStore, CredentialsStore};
use drive_api::crypto::file_key_derivation::validate_mnemonic;
use drive_api::crypto::openssl_legacy_cipher::{
    decrypt_lib_aes_gcm, encrypt_password_hash, openssl_salted_decrypt,
};
use drive_api::drive_client::{DriveClient, TokenRefresher};
use drive_api::jwt_token::{
    TokenStatus, decode_jwt_claims, evaluate_token_status, now_unix_secs, seconds_until_refresh,
};
use drive_api::process_lock::{
    DEFAULT_PROCESS_LOCK_POLL_INTERVAL, DEFAULT_PROCESS_LOCK_TIMEOUT, ProcessLockGuard,
    ProcessLockService, acquire_process_lock,
};
use drive_api::service::AuthService;
use drive_api::stored_credentials::{
    LoginCheckResult, StoredCredentials, UserProfile, parse_sso_deeplink, resolve_totp_code,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};

#[derive(Clone)]
pub struct AuthServiceImpl {
    config: AppConfig,
    base_client: Arc<dyn DriveClient>,
    credentials_store: Arc<dyn CredentialsStore>,
    credentials_file_store: Arc<dyn CredentialsFileStore>,
    credentials_secret_file: Option<PathBuf>,
    totp_secret_file: Option<PathBuf>,
    process_locks: Option<Arc<dyn ProcessLockService>>,
}

impl AuthServiceImpl {
    pub fn new(
        config: AppConfig,
        base_client: Arc<dyn DriveClient>,
        credentials_store: Arc<dyn CredentialsStore>,
        credentials_file_store: Arc<dyn CredentialsFileStore>,
    ) -> Self {
        Self {
            config,
            base_client,
            credentials_store,
            credentials_file_store,
            credentials_secret_file: None,
            totp_secret_file: None,
            process_locks: None,
        }
    }

    pub fn with_credentials_secret_file(mut self, secret_file: Option<PathBuf>) -> Self {
        self.credentials_secret_file = secret_file;
        self
    }

    pub fn with_totp_secret_file(mut self, totp_secret_file: Option<PathBuf>) -> Self {
        self.totp_secret_file = totp_secret_file;
        self
    }

    pub fn with_process_locks(mut self, process_locks: Arc<dyn ProcessLockService>) -> Self {
        self.process_locks = Some(process_locks);
        self
    }

    async fn acquire_refresh_lock(&self) -> Result<Option<Box<dyn ProcessLockGuard>>> {
        let Some(process_locks) = &self.process_locks else {
            return Ok(None);
        };
        acquire_process_lock(
            process_locks.as_ref(),
            "credentials-refresh",
            DEFAULT_PROCESS_LOCK_TIMEOUT,
            DEFAULT_PROCESS_LOCK_POLL_INTERVAL,
        )
        .await
        .map(Some)
    }

    async fn refresh_or_relogin_locked(
        &self,
        client: &dyn DriveClient,
        creds: &mut StoredCredentials,
        credentials_file: Option<&Path>,
    ) -> Result<bool> {
        match self
            .refresh_credentials_if_needed(client, creds, true)
            .await
        {
            Ok(changed) => Ok(changed),
            Err(refresh_err) => {
                if let Some(cred_path) = credentials_file {
                    warn!(
                        error = %refresh_err,
                        path = %cred_path.display(),
                        "Token refresh failed; re-authenticating via credentials file"
                    );
                    let new_creds = self.login_with_credentials_file(cred_path, None).await?;
                    client.set_token(new_creds.new_token.clone()).await;
                    *creds = new_creds;
                    info!(
                        email = %creds.user.email,
                        "Re-authenticated Internxt session via credentials file"
                    );
                    return Ok(true);
                }
                Err(refresh_err)
            }
        }
    }
}

struct AuthTokenRefresherImpl {
    auth: AuthServiceImpl,
    client: Arc<dyn DriveClient>,
    creds: Arc<RwLock<StoredCredentials>>,
    credentials_file: Option<PathBuf>,
}

#[async_trait]
impl TokenRefresher for AuthTokenRefresherImpl {
    async fn refresh_on_unauthorized(&self, failed_token: Option<&str>) -> Result<()> {
        let mut guard = self.creds.write().await;
        if let Some(failed) = failed_token
            && guard.new_token != failed
        {
            self.client.set_token(guard.new_token.clone()).await;
            return Ok(());
        }
        self.auth
            .refresh_or_relogin_locked(
                self.client.as_ref(),
                &mut guard,
                self.credentials_file.as_deref(),
            )
            .await?;
        Ok(())
    }
}

#[async_trait]
impl AuthService for AuthServiceImpl {
    async fn check_login_requirements(&self, email: &str) -> Result<LoginCheckResult> {
        let resp = self.base_client.auth_login(&email.to_lowercase()).await?;
        Ok(LoginCheckResult {
            s_key: resp.s_key,
            tfa_required: resp.tfa.unwrap_or(false),
            use_opaque: resp.use_opaque_login.unwrap_or(false),
        })
    }

    async fn login_with_password(
        &self,
        email: &str,
        password: &str,
        s_key: &str,
        tfa_code: Option<String>,
    ) -> Result<StoredCredentials> {
        let email_lower = email.to_lowercase();
        let encrypted_pw = encrypt_password_hash(password, s_key, &self.config.app_crypto_secret)?;
        let resp = self
            .base_client
            .auth_login_access(&email_lower, &encrypted_pw, tfa_code)
            .await?;

        let clear_mnemonic = openssl_salted_decrypt(&resp.user.mnemonic, password)?;
        validate_mnemonic(&clear_mnemonic)?;

        let private_key = resp
            .user
            .keys
            .as_ref()
            .and_then(|k| k.ecc.as_ref())
            .and_then(|e| e.private_key.as_ref())
            .and_then(|enc| {
                if enc.len() > 129 {
                    decrypt_lib_aes_gcm(enc, password, 2145).ok()
                } else {
                    None
                }
            });

        let credentials = StoredCredentials {
            new_token: resp.new_token,
            mnemonic: clear_mnemonic,
            private_key,
            user: UserProfile::from(&resp.user),
        };
        self.credentials_store.save(&credentials)?;
        Ok(credentials)
    }

    async fn login_with_sso(&self, raw_url: &str) -> Result<StoredCredentials> {
        let sso = parse_sso_deeplink(raw_url)?;
        let client = self.base_client.with_token(Some(sso.new_token.clone()));
        let refreshed = client.refresh_user().await?;
        let creds = StoredCredentials {
            new_token: refreshed.new_token,
            mnemonic: sso.mnemonic,
            private_key: Some(sso.private_key),
            user: UserProfile::from(&refreshed.user),
        };
        self.credentials_store.save(&creds)?;
        Ok(creds)
    }

    async fn login_with_credentials_file(
        &self,
        cred_path: &Path,
        tfa: Option<String>,
    ) -> Result<StoredCredentials> {
        let doc = self
            .credentials_file_store
            .load_encrypted_credentials_file(cred_path)?;
        let (email, password) =
            doc.decrypt_credentials_with_secret_file(self.credentials_secret_file.as_deref())?;
        let check = self.check_login_requirements(&email).await?;
        if check.use_opaque {
            return Err(AppError::Auth(
                "Account uses OPAQUE/SSO login, which cannot use password-based --credentials-file; run `internxt-drive-headless login --sso-url ...` instead".into(),
            ));
        }
        let effective_tfa = if check.tfa_required {
            let code = match tfa {
                Some(c) => Some(c),
                None => resolve_totp_code(self.totp_secret_file.as_deref(), doc.totp_secret())?,
            };
            if code.is_none() {
                return Err(AppError::Auth(
                    "Account requires 2FA; provide --tfa <CODE>, --totp-secret-file <PATH>, or set 'totp_secret' in the credentials file".into(),
                ));
            }
            code
        } else {
            tfa
        };

        self.login_with_password(&email, &password, &check.s_key, effective_tfa)
            .await
    }

    async fn load_authenticated_session(
        &self,
        credentials_file: Option<&Path>,
    ) -> Result<(StoredCredentials, Arc<dyn DriveClient>)> {
        match self.credentials_store.load() {
            Ok(mut creds) => {
                let client = self.base_client.with_token(Some(creds.new_token.clone()));
                let status = evaluate_token_status(&creds.new_token, now_unix_secs());
                match status {
                    TokenStatus::RefreshRequired => {
                        if let Err(err) = self
                            .refresh_credentials_if_needed(client.as_ref(), &mut creds, true)
                            .await
                        {
                            if let Some(cred_path) = credentials_file {
                                warn!(error = %err, "Token refresh failed; re-authenticating via credentials file");
                                let new_creds =
                                    self.login_with_credentials_file(cred_path, None).await?;
                                let new_client = self
                                    .base_client
                                    .with_token(Some(new_creds.new_token.clone()));
                                return Ok((new_creds, new_client));
                            }
                            return Err(err);
                        }
                    }
                    TokenStatus::Expired => {
                        if let Some(cred_path) = credentials_file {
                            info!(path = %cred_path.display(), "Session expired; re-authenticating via credentials file");
                            let new_creds =
                                self.login_with_credentials_file(cred_path, None).await?;
                            let new_client = self
                                .base_client
                                .with_token(Some(new_creds.new_token.clone()));
                            return Ok((new_creds, new_client));
                        }
                        return Err(AppError::Auth(
                            "Session token expired; please run `internxt-drive-headless login` again".into(),
                        ));
                    }
                    TokenStatus::Invalid => {
                        if let Some(cred_path) = credentials_file {
                            info!(path = %cred_path.display(), "Stored token invalid; re-authenticating via credentials file");
                            let new_creds =
                                self.login_with_credentials_file(cred_path, None).await?;
                            let new_client = self
                                .base_client
                                .with_token(Some(new_creds.new_token.clone()));
                            return Ok((new_creds, new_client));
                        }
                        return Err(AppError::Auth(
                            "Stored token is invalid; please run `internxt-drive-headless login` again"
                                .into(),
                        ));
                    }
                    TokenStatus::Valid => {}
                }
                Ok((creds, client))
            }
            Err(AppError::NotAuthenticated) => {
                if let Some(cred_path) = credentials_file {
                    info!(path = %cred_path.display(), "No stored session; authenticating via credentials file");
                    let creds = self.login_with_credentials_file(cred_path, None).await?;
                    let client = self.base_client.with_token(Some(creds.new_token.clone()));
                    return Ok((creds, client));
                }
                Err(AppError::NotAuthenticated)
            }
            Err(other) => Err(other),
        }
    }

    async fn refresh_credentials_if_needed(
        &self,
        client: &dyn DriveClient,
        creds: &mut StoredCredentials,
        force: bool,
    ) -> Result<bool> {
        let _process_lock = self.acquire_refresh_lock().await?;
        let original_user_id = creds.user.user_id.clone();
        match self.credentials_store.load() {
            Ok(latest) => {
                if latest.user.user_id != original_user_id {
                    return Err(AppError::Auth(
                        "Credentials changed to a different account while refreshing the token"
                            .into(),
                    ));
                }
                if latest.new_token != creds.new_token {
                    *creds = latest;
                    client.set_token(creds.new_token.clone()).await;
                    if evaluate_token_status(&creds.new_token, now_unix_secs())
                        == TokenStatus::Valid
                    {
                        return Ok(false);
                    }
                }
            }
            Err(AppError::NotAuthenticated) => {}
            Err(error) => return Err(error),
        }

        let status = evaluate_token_status(&creds.new_token, now_unix_secs());
        match status {
            TokenStatus::Invalid => return Err(AppError::Auth("Stored token is invalid".into())),
            TokenStatus::Expired => {
                return Err(AppError::Auth(
                    "Session token has expired; please login again".into(),
                ));
            }
            TokenStatus::Valid if !force => return Ok(false),
            TokenStatus::Valid | TokenStatus::RefreshRequired => {}
        }

        let refreshed = client.refresh_user().await?;
        creds.new_token = refreshed.new_token.clone();
        creds.user = UserProfile::from(&refreshed.user);
        client.set_token(refreshed.new_token).await;
        self.credentials_store.save(creds)?;
        info!(email = %creds.user.email, "Refreshed Internxt session token");
        Ok(true)
    }

    fn spawn_token_refresh_loop(
        &self,
        client: Arc<dyn DriveClient>,
        creds: Arc<RwLock<StoredCredentials>>,
        credentials_file: Option<PathBuf>,
    ) -> tokio::task::JoinHandle<()> {
        let svc = self.clone();
        tokio::spawn(async move {
            loop {
                let wait_secs = {
                    let guard = creds.read().await;
                    match decode_jwt_claims(&guard.new_token) {
                        Ok(claims) => seconds_until_refresh(&claims, now_unix_secs()).max(60),
                        Err(e) => {
                            warn!(error = %e, "Failed to decode JWT claims for refresh scheduler");
                            300
                        }
                    }
                };
                debug!(wait_secs, "Scheduled next token refresh");
                tokio::time::sleep(Duration::from_secs(wait_secs)).await;

                let mut guard = creds.write().await;
                if let Err(e) = svc
                    .refresh_or_relogin_locked(
                        client.as_ref(),
                        &mut guard,
                        credentials_file.as_deref(),
                    )
                    .await
                {
                    error!(error = %e, "Background token refresh failed");
                    let retry_secs = if credentials_file.is_some() { 60 } else { 300 };
                    drop(guard);
                    tokio::time::sleep(Duration::from_secs(retry_secs)).await;
                }
            }
        })
    }

    fn make_token_refresher(
        &self,
        client: Arc<dyn DriveClient>,
        creds: Arc<RwLock<StoredCredentials>>,
        credentials_file: Option<PathBuf>,
    ) -> Arc<dyn TokenRefresher> {
        Arc::new(AuthTokenRefresherImpl {
            auth: self.clone(),
            client,
            creds,
            credentials_file,
        })
    }

    async fn logout(&self) -> Result<()> {
        if let Ok(creds) = self.credentials_store.load() {
            let client = self.base_client.with_token(Some(creds.new_token));
            let _ = client.logout().await;
        }
        self.credentials_store.clear()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive_api::crypto::openssl_legacy_cipher::openssl_salted_encrypt;
    use drive_api::stored_credentials::EncryptedCredentialsFile;
    use drive_http_impl::DriveClientImpl;
    use std::sync::Mutex;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    #[derive(Default)]
    struct MemCredStore(Mutex<Option<StoredCredentials>>);

    impl CredentialsStore for MemCredStore {
        fn load(&self) -> Result<StoredCredentials> {
            self.0
                .lock()
                .unwrap()
                .clone()
                .ok_or(AppError::NotAuthenticated)
        }
        fn save(&self, creds: &StoredCredentials) -> Result<()> {
            *self.0.lock().unwrap() = Some(creds.clone());
            Ok(())
        }
        fn clear(&self) -> Result<()> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    #[derive(Default)]
    struct MemCredFileStore(Mutex<Option<EncryptedCredentialsFile>>);

    impl CredentialsFileStore for MemCredFileStore {
        fn save_encrypted_credentials_file(
            &self,
            _path: &Path,
            doc: &EncryptedCredentialsFile,
        ) -> Result<()> {
            *self.0.lock().unwrap() = Some(doc.clone());
            Ok(())
        }
        fn load_encrypted_credentials_file(
            &self,
            _path: &Path,
        ) -> Result<EncryptedCredentialsFile> {
            self.0
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| AppError::Config("missing creds file".into()))
        }
    }

    fn b64url(bytes: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as usize;
            let b1 = *chunk.get(1).unwrap_or(&0) as usize;
            let b2 = *chunk.get(2).unwrap_or(&0) as usize;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(T[(n >> 18) & 63] as char);
            out.push(T[(n >> 12) & 63] as char);
            if chunk.len() > 1 {
                out.push(T[(n >> 6) & 63] as char);
            }
            if chunk.len() > 2 {
                out.push(T[n & 63] as char);
            }
        }
        out
    }

    fn b64std(bytes: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as usize;
            let b1 = *chunk.get(1).unwrap_or(&0) as usize;
            let b2 = *chunk.get(2).unwrap_or(&0) as usize;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(T[(n >> 18) & 63] as char);
            out.push(T[(n >> 12) & 63] as char);
            out.push(if chunk.len() > 1 {
                T[(n >> 6) & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                T[n & 63] as char
            } else {
                '='
            });
        }
        out
    }

    fn make_jwt(iat: i64, exp: i64) -> String {
        let h = b64url(br#"{"alg":"HS256","typ":"JWT"}"#);
        let p = b64url(format!(r#"{{"iat":{iat},"exp":{exp}}}"#).as_bytes());
        format!("{h}.{p}.sig")
    }

    #[tokio::test]
    async fn uses_token_refreshed_by_another_process_instead_of_refreshing_again() {
        let server = MockServer::start().await;
        let cfg = AppConfig {
            drive_url: server.uri(),
            ..Default::default()
        };
        let now = now_unix_secs();
        let old_token = make_jwt(now - 10_000, now + 100);
        let latest_token = make_jwt(now - 60, now + 86_400);
        let store = Arc::new(MemCredStore::default());
        let credentials = StoredCredentials {
            new_token: latest_token.clone(),
            mnemonic: MNEMONIC.into(),
            private_key: None,
            user: UserProfile {
                email: "user@example.com".into(),
                user_id: "user-1".into(),
                uuid: "uuid-1".into(),
                bridge_user: "bridge-user".into(),
                bucket: "bucket".into(),
                backups_bucket: None,
                root_folder_id: "root-1".into(),
            },
        };
        store.save(&credentials).unwrap();
        let auth = AuthServiceImpl::new(
            cfg.clone(),
            Arc::new(DriveClientImpl::new(&cfg, None).unwrap()),
            store,
            Arc::new(MemCredFileStore::default()),
        );
        let client = DriveClientImpl::new(&cfg, Some(old_token.clone())).unwrap();
        let mut stale_credentials = credentials;
        stale_credentials.new_token = old_token;

        assert!(
            !auth
                .refresh_credentials_if_needed(&client, &mut stale_credentials, true)
                .await
                .unwrap()
        );
        assert_eq!(stale_credentials.new_token, latest_token);
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn handles_password_sso_credentials_file_refresh_and_logout() {
        let server = MockServer::start().await;
        let cfg = AppConfig {
            drive_url: server.uri(),
            ..Default::default()
        };
        let enc_salt = openssl_salted_encrypt("0011223344556677", &cfg.app_crypto_secret).unwrap();
        let enc_mnemonic = openssl_salted_encrypt(MNEMONIC, "pw123").unwrap();
        let now = now_unix_secs();
        let valid_jwt = make_jwt(now - 60, now + 86400);
        let refresh_jwt = make_jwt(now - 10_000, now + 100);
        let expired_jwt = make_jwt(now - 10_000, now - 10);

        let user_json = serde_json::json!({
            "email": "u@e.com",
            "userId": "1",
            "mnemonic": enc_mnemonic,
            "rootFolderId": "rf",
            "uuid": "uu",
            "bridgeUser": "bu",
            "bucket": "bk"
        });

        Mock::given(method("POST"))
            .and(path("/auth/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sKey": enc_salt, "tfa": false, "useOpaqueLogin": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/login/access"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "user": user_json, "newToken": valid_jwt
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "user": user_json, "newToken": valid_jwt
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/auth/logout"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let store = Arc::new(MemCredStore::default());
        let file_store = Arc::new(MemCredFileStore::default());
        let doc = EncryptedCredentialsFile::create("u@e.com", "pw123", "sec").unwrap();
        file_store
            .save_encrypted_credentials_file(Path::new("/tmp/c.json"), &doc)
            .unwrap();

        let client = Arc::new(DriveClientImpl::new(&cfg, None).unwrap());
        let auth = AuthServiceImpl::new(cfg, client.clone(), store.clone(), file_store);

        // 1. NotAuthenticated -> fallback to credentials_file
        let (c1, _) = auth
            .load_authenticated_session(Some(Path::new("/tmp/c.json")))
            .await
            .unwrap();
        assert_eq!(c1.mnemonic, MNEMONIC);

        // 2. Valid token -> loads without refresh
        let (c2, _) = auth.load_authenticated_session(None).await.unwrap();
        assert_eq!(c2.user.email, "u@e.com");

        // 3. RefreshRequired -> refreshes token
        let mut need_refresh = c2.clone();
        need_refresh.new_token = refresh_jwt;
        store.save(&need_refresh).unwrap();
        let (c3, _) = auth.load_authenticated_session(None).await.unwrap();
        assert_eq!(c3.new_token, valid_jwt);

        // 4. Expired -> errors without file, re-auths with file
        let mut exp_creds = c2.clone();
        exp_creds.new_token = expired_jwt;
        store.save(&exp_creds).unwrap();
        assert!(auth.load_authenticated_session(None).await.is_err());
        let (c4, _) = auth
            .load_authenticated_session(Some(Path::new("/tmp/c.json")))
            .await
            .unwrap();
        assert_eq!(c4.new_token, valid_jwt);

        // 5. Invalid -> errors without file, re-auths with file
        let mut inv_creds = c2.clone();
        inv_creds.new_token = "bad.jwt".into();
        store.save(&inv_creds).unwrap();
        assert!(auth.load_authenticated_session(None).await.is_err());
        let (c5, _) = auth
            .load_authenticated_session(Some(Path::new("/tmp/c.json")))
            .await
            .unwrap();
        assert_eq!(c5.new_token, valid_jwt);

        // 6. SSO login
        let sso_url = format!(
            "internxt://login-success?mnemonic={}&newToken={}&privateKey={}",
            b64std(MNEMONIC.as_bytes()),
            b64std(valid_jwt.as_bytes()),
            b64std(b"pk")
        );
        let sso_creds = auth.login_with_sso(&sso_url).await.unwrap();
        assert_eq!(sso_creds.private_key.as_deref(), Some("pk"));

        // 7. Logout clears store
        auth.logout().await.unwrap();
        assert!(matches!(store.load(), Err(AppError::NotAuthenticated)));
        assert!(matches!(
            auth.load_authenticated_session(None).await,
            Err(AppError::NotAuthenticated)
        ));
    }

    #[tokio::test]
    async fn token_refresher_recovers_expired_token_via_credentials_file() {
        let server = MockServer::start().await;
        let cfg = AppConfig {
            drive_url: server.uri(),
            ..Default::default()
        };
        let enc_salt = openssl_salted_encrypt("0011223344556677", &cfg.app_crypto_secret).unwrap();
        let enc_mnemonic = openssl_salted_encrypt(MNEMONIC, "pw123").unwrap();
        let now = now_unix_secs();
        let expired_jwt = make_jwt(now - 10_000, now - 10);
        let fresh_jwt = make_jwt(now - 5, now + 86400);

        let user_json = serde_json::json!({
            "email": "u@e.com",
            "userId": "1",
            "mnemonic": enc_mnemonic,
            "rootFolderId": "rf",
            "uuid": "uu",
            "bridgeUser": "bu",
            "bucket": "bk"
        });

        Mock::given(method("GET"))
            .and(path("/users/refresh"))
            .respond_with(ResponseTemplate::new(401).set_body_string("expired"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sKey": enc_salt, "tfa": false, "useOpaqueLogin": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/login/access"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "user": user_json, "newToken": fresh_jwt
            })))
            .mount(&server)
            .await;

        let store = Arc::new(MemCredStore::default());
        let file_store = Arc::new(MemCredFileStore::default());
        let cred_path = PathBuf::from("/tmp/relogin-test.json");
        let doc = EncryptedCredentialsFile::create("u@e.com", "pw123", "sec").unwrap();
        file_store
            .save_encrypted_credentials_file(&cred_path, &doc)
            .unwrap();

        let client = Arc::new(DriveClientImpl::new(&cfg, Some(expired_jwt.clone())).unwrap());
        let auth = AuthServiceImpl::new(cfg, client.clone(), store.clone(), file_store);

        let creds = Arc::new(RwLock::new(StoredCredentials {
            new_token: expired_jwt.clone(),
            mnemonic: MNEMONIC.into(),
            private_key: None,
            user: drive_api::stored_credentials::UserProfile {
                email: "u@e.com".into(),
                user_id: "1".into(),
                uuid: "uu".into(),
                bridge_user: "bu".into(),
                bucket: "bk".into(),
                backups_bucket: None,
                root_folder_id: "rf".into(),
            },
        }));

        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .and(wiremock::matchers::header(
                "authorization",
                format!("Bearer {fresh_jwt}").as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "total": 42
            })))
            .mount(&server)
            .await;

        let refresher = auth.make_token_refresher(client.clone(), creds.clone(), Some(cred_path));
        refresher
            .refresh_on_unauthorized(Some(&expired_jwt))
            .await
            .unwrap();

        assert_eq!(creds.read().await.new_token, fresh_jwt);
        assert_eq!(client.get_usage().await.unwrap().total, 42);
        assert_eq!(store.load().unwrap().new_token, fresh_jwt);

        // Second concurrent caller passing the old failed token is a no-op (single-flight)
        refresher
            .refresh_on_unauthorized(Some(&expired_jwt))
            .await
            .unwrap();
        assert_eq!(creds.read().await.new_token, fresh_jwt);
    }

    #[tokio::test]
    async fn login_with_credentials_file_generates_totp_when_2fa_required() {
        let server = MockServer::start().await;
        let cfg = AppConfig {
            drive_url: server.uri(),
            ..Default::default()
        };
        let enc_salt = openssl_salted_encrypt("0011223344556677", &cfg.app_crypto_secret).unwrap();
        let enc_mnemonic = openssl_salted_encrypt(MNEMONIC, "pw123").unwrap();
        let now = now_unix_secs();
        let fresh_jwt = make_jwt(now - 5, now + 86400);

        Mock::given(method("POST"))
            .and(path("/auth/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sKey": enc_salt, "tfa": true, "useOpaqueLogin": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/login/access"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "user": {
                    "email": "u@e.com",
                    "userId": "1",
                    "mnemonic": enc_mnemonic,
                    "rootFolderId": "rf",
                    "uuid": "uu",
                    "bridgeUser": "bu",
                    "bucket": "bk"
                },
                "newToken": fresh_jwt
            })))
            .mount(&server)
            .await;

        let store = Arc::new(MemCredStore::default());
        let file_store = Arc::new(MemCredFileStore::default());
        let cred_path = PathBuf::from("/tmp/totp-login.json");
        let doc = EncryptedCredentialsFile::create("u@e.com", "pw123", "sec")
            .unwrap()
            .with_totp_secret(Some("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".into()))
            .unwrap();
        file_store
            .save_encrypted_credentials_file(&cred_path, &doc)
            .unwrap();

        let client = Arc::new(DriveClientImpl::new(&cfg, None).unwrap());
        let auth = AuthServiceImpl::new(cfg, client, store.clone(), file_store);

        let creds = auth
            .login_with_credentials_file(&cred_path, None)
            .await
            .unwrap();
        assert_eq!(creds.new_token, fresh_jwt);

        let requests = server.received_requests().await.unwrap();
        let access_req = requests
            .iter()
            .find(|r| r.url.path() == "/auth/login/access")
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&access_req.body).unwrap();
        let tfa = body["tfa"].as_str().expect("expected tfa code in request");
        assert_eq!(tfa.len(), 6);
        assert!(tfa.chars().all(|c| c.is_ascii_digit()));
    }
}
