use drive_api::app_error::Result;
use drive_api::credentials_store::CredentialsFileStore;
use drive_api::service::CredentialsFileService;
use drive_api::stored_credentials::EncryptedCredentialsFile;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub struct CredentialsFileServiceImpl {
    store: Arc<dyn CredentialsFileStore>,
    secret_file: Option<PathBuf>,
}

impl CredentialsFileServiceImpl {
    pub fn new(store: Arc<dyn CredentialsFileStore>) -> Self {
        Self {
            store,
            secret_file: None,
        }
    }

    pub fn with_secret_file(
        store: Arc<dyn CredentialsFileStore>,
        secret_file: Option<PathBuf>,
    ) -> Self {
        Self { store, secret_file }
    }
}

impl CredentialsFileService for CredentialsFileServiceImpl {
    fn decrypt_credentials_file(&self, cred_path: &Path) -> Result<(String, String)> {
        let doc = self.store.load_encrypted_credentials_file(cred_path)?;
        doc.decrypt_credentials_with_secret_file(self.secret_file.as_deref())
    }

    fn create_credentials_file_with_totp(
        &self,
        output: &Path,
        email: &str,
        password: &str,
        secret: &str,
        omit_secret: bool,
        totp_secret: Option<&str>,
    ) -> Result<()> {
        let doc =
            EncryptedCredentialsFile::create_with_options(email, password, secret, omit_secret)?
                .with_totp_secret(totp_secret.map(str::to_string))?;
        self.store.save_encrypted_credentials_file(output, &doc)
    }

    fn load_totp_secret(&self, cred_path: &Path) -> Result<Option<String>> {
        let doc = self.store.load_encrypted_credentials_file(cred_path)?;
        Ok(doc.totp_secret().map(str::to_string))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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
                .ok_or_else(|| drive_api::app_error::AppError::NotFound("missing".into()))
        }
    }

    #[test]
    fn creates_and_decrypts_credentials_file() {
        let store = Arc::new(MemCredFileStore::default());
        let svc = CredentialsFileServiceImpl::new(store);
        let p = Path::new("/tmp/fake.json");
        svc.create_credentials_file(p, "a@b.c", "pw!", "sec")
            .unwrap();
        let (email, pass) = svc.decrypt_credentials_file(p).unwrap();
        assert_eq!(email, "a@b.c");
        assert_eq!(pass, "pw!");
    }
}
