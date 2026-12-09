use crate::app_error::Result;
use crate::stored_credentials::{EncryptedCredentialsFile, StoredCredentials};
use std::path::Path;

pub trait CredentialsStore: Send + Sync {
    fn load(&self) -> Result<StoredCredentials>;
    fn save(&self, creds: &StoredCredentials) -> Result<()>;
    fn clear(&self) -> Result<()>;
}

pub trait CredentialsFileStore: Send + Sync {
    fn save_encrypted_credentials_file(
        &self,
        path: &Path,
        doc: &EncryptedCredentialsFile,
    ) -> Result<()>;
    fn load_encrypted_credentials_file(&self, path: &Path) -> Result<EncryptedCredentialsFile>;
}
