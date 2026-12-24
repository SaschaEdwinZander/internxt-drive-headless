use crate::app_error::Result;
use crate::drive_client::{DriveClient, TokenRefresher};
use crate::stored_credentials::{LoginCheckResult, StoredCredentials};
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

#[async_trait]
pub trait AuthService: Send + Sync {
    async fn check_login_requirements(&self, email: &str) -> Result<LoginCheckResult>;

    async fn login_with_password(
        &self,
        email: &str,
        password: &str,
        s_key: &str,
        tfa_code: Option<String>,
    ) -> Result<StoredCredentials>;

    async fn login_with_sso(&self, raw_url: &str) -> Result<StoredCredentials>;

    async fn login_with_credentials_file(
        &self,
        cred_path: &Path,
        tfa: Option<String>,
    ) -> Result<StoredCredentials>;

    async fn load_authenticated_session(
        &self,
        credentials_file: Option<&Path>,
    ) -> Result<(StoredCredentials, Arc<dyn DriveClient>)>;

    async fn refresh_credentials_if_needed(
        &self,
        client: &dyn DriveClient,
        creds: &mut StoredCredentials,
        force: bool,
    ) -> Result<bool>;

    fn spawn_token_refresh_loop(
        &self,
        client: Arc<dyn DriveClient>,
        creds: Arc<RwLock<StoredCredentials>>,
        credentials_file: Option<PathBuf>,
    ) -> tokio::task::JoinHandle<()>;

    fn make_token_refresher(
        &self,
        client: Arc<dyn DriveClient>,
        creds: Arc<RwLock<StoredCredentials>>,
        credentials_file: Option<PathBuf>,
    ) -> Arc<dyn TokenRefresher>;

    async fn logout(&self) -> Result<()>;
}

pub trait CredentialsFileService: Send + Sync {
    fn decrypt_credentials_file(&self, cred_path: &Path) -> Result<(String, String)>;

    fn create_credentials_file(
        &self,
        output: &Path,
        email: &str,
        password: &str,
        secret: &str,
    ) -> Result<()> {
        self.create_credentials_file_with_options(output, email, password, secret, false)
    }

    fn create_credentials_file_with_options(
        &self,
        output: &Path,
        email: &str,
        password: &str,
        secret: &str,
        omit_secret: bool,
    ) -> Result<()> {
        self.create_credentials_file_with_totp(output, email, password, secret, omit_secret, None)
    }

    fn create_credentials_file_with_totp(
        &self,
        output: &Path,
        email: &str,
        password: &str,
        secret: &str,
        omit_secret: bool,
        totp_secret: Option<&str>,
    ) -> Result<()>;

    fn load_totp_secret(&self, _cred_path: &Path) -> Result<Option<String>> {
        Ok(None)
    }
}
