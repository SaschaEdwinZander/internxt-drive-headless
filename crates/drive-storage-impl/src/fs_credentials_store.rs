use drive_api::app_config::AppPaths;
use drive_api::app_error::{AppError, Result};
use drive_api::credentials_store::{CredentialsFileStore, CredentialsStore};
use drive_api::stored_credentials::{EncryptedCredentialsFile, StoredCredentials};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use tracing::warn;

fn write_file_atomic_0600(path: &Path, content: &[u8], shared: bool) -> Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            std::fs::create_dir_all(p)?;
            p
        }
        _ => Path::new("."),
    };

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("credentials");
    let pid = std::process::id();

    let (mut tmp_file, tmp_path) = loop {
        let rand_suffix: u64 = rand::random();
        let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{rand_suffix:016x}"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(f) => break (f, candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };

    let write_res = (|| -> std::io::Result<()> {
        tmp_file.write_all(content)?;
        tmp_file.sync_all()?;
        // Ensure exact 0600 even under restrictive or unusual umask/ACL settings
        tmp_file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        if shared {
            use std::os::unix::fs::{MetadataExt, fchown};
            fchown(&tmp_file, Some(parent.metadata()?.uid()), None)?;
        }
        Ok(())
    })();

    drop(tmp_file);

    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.into());
    }

    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.into());
    }

    Ok(())
}

#[cfg(unix)]
fn warn_if_insecure_permissions(path: &Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            warn!(
                path = %path.display(),
                mode = format!("{mode:04o}"),
                "Credentials file has overly permissive permissions; recommended: chmod 600 {}",
                path.display()
            );
        }
    }
}

#[derive(Clone)]
pub struct CredentialsStoreImpl {
    paths: AppPaths,
}

impl CredentialsStoreImpl {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }
}

impl CredentialsStore for CredentialsStoreImpl {
    fn load(&self) -> Result<StoredCredentials> {
        if !self.paths.credentials_file.exists() {
            return Err(AppError::NotAuthenticated);
        }
        #[cfg(unix)]
        warn_if_insecure_permissions(&self.paths.credentials_file);
        let raw = std::fs::read_to_string(&self.paths.credentials_file)?;
        serde_json::from_str(&raw)
            .map_err(|e| AppError::Auth(format!("Corrupt credentials file: {e}")))
    }

    fn save(&self, creds: &StoredCredentials) -> Result<()> {
        self.paths.ensure_dirs()?;
        let json = serde_json::to_string_pretty(creds)
            .map_err(|e| AppError::Auth(format!("Failed to serialize credentials: {e}")))?;
        write_file_atomic_0600(
            &self.paths.credentials_file,
            json.as_bytes(),
            std::env::var("INTERNXT_SHARED_VOLUME").as_deref() == Ok("1"),
        )?;
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        if self.paths.credentials_file.exists() {
            std::fs::remove_file(&self.paths.credentials_file)?;
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct CredentialsFileStoreImpl;

impl CredentialsFileStoreImpl {
    pub fn new() -> Self {
        Self
    }
}

impl CredentialsFileStore for CredentialsFileStoreImpl {
    fn save_encrypted_credentials_file(
        &self,
        path: &Path,
        doc: &EncryptedCredentialsFile,
    ) -> Result<()> {
        let json = serde_json::to_string_pretty(doc).map_err(|e| {
            AppError::Auth(format!("Failed to serialize encrypted credentials: {e}"))
        })?;
        write_file_atomic_0600(path, json.as_bytes(), false)?;
        Ok(())
    }

    fn load_encrypted_credentials_file(&self, path: &Path) -> Result<EncryptedCredentialsFile> {
        #[cfg(unix)]
        warn_if_insecure_permissions(path);
        let raw = std::fs::read_to_string(path).map_err(|e| {
            AppError::Config(format!(
                "Failed reading credentials file '{}': {e}",
                path.display()
            ))
        })?;
        EncryptedCredentialsFile::parse_json(&raw).map_err(|e| match e {
            AppError::Config(msg) => AppError::Config(format!(
                "Invalid credentials file '{}': {msg}",
                path.display()
            )),
            AppError::Auth(msg) => AppError::Auth(format!(
                "Invalid credentials file '{}': {msg}",
                path.display()
            )),
            other => other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn roundtrips_created_credentials_file() {
        let doc =
            EncryptedCredentialsFile::create("bob@example.com", "pw:with:colons!", "SuperSecret99")
                .unwrap();
        let tmp = TempDir::new().unwrap();
        let store = CredentialsFileStoreImpl::new();
        let p = tmp.path().join("creds.json");
        store.save_encrypted_credentials_file(&p, &doc).unwrap();

        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let entries: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["creds.json"]);

        let loaded = store.load_encrypted_credentials_file(&p).unwrap();
        let (email, pass) = loaded.decrypt_credentials().unwrap();
        assert_eq!(email, "bob@example.com");
        assert_eq!(pass, "pw:with:colons!");

        // Atomic overwrite of existing file leaves no .tmp remnants and preserves 0600
        let doc2 =
            EncryptedCredentialsFile::create("alice@example.com", "new-pw", "NewSecret").unwrap();
        store.save_encrypted_credentials_file(&p, &doc2).unwrap();
        let mode2 = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode2, 0o600);
        let entries2: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries2, vec!["creds.json"]);
        let loaded2 = store.load_encrypted_credentials_file(&p).unwrap();
        let (email2, pass2) = loaded2.decrypt_credentials().unwrap();
        assert_eq!(email2, "alice@example.com");
        assert_eq!(pass2, "new-pw");

        assert!(
            store
                .load_encrypted_credentials_file(&tmp.path().join("missing.json"))
                .is_err()
        );
        let bad = tmp.path().join("bad.json");
        std::fs::write(&bad, "{not json").unwrap();
        assert!(store.load_encrypted_credentials_file(&bad).is_err());
    }

    #[test]
    fn roundtrips_stored_credentials_and_handles_missing_or_corrupt() {
        use drive_api::app_config::AppPaths;
        use drive_api::stored_credentials::UserProfile;

        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let paths = AppPaths {
            config_dir: root.join("cfg"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            config_file: root.join("cfg/config.toml"),
            credentials_file: root.join("data/credentials.json"),
            db_file: root.join("data/drive.db"),
            read_cache_dir: root.join("cache/blocks"),
            temp_write_dir: root.join("cache/tmp"),
        };

        let store = CredentialsStoreImpl::new(paths.clone());
        assert!(matches!(store.load(), Err(AppError::NotAuthenticated)));
        store.clear().unwrap();

        let creds = StoredCredentials {
            new_token: "tok".into(),
            mnemonic: "m".into(),
            private_key: Some("pk".into()),
            user: UserProfile {
                email: "a@b.c".into(),
                user_id: "1".into(),
                uuid: "u".into(),
                bridge_user: "bu".into(),
                bucket: "bk".into(),
                backups_bucket: None,
                root_folder_id: "rf".into(),
            },
        };
        store.save(&creds).unwrap();
        let mode = std::fs::metadata(&paths.credentials_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let data_entries: Vec<_> = std::fs::read_dir(&paths.data_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(data_entries, vec!["credentials.json"]);

        let loaded = store.load().unwrap();
        assert_eq!(loaded.new_token, "tok");
        assert_eq!(loaded.user.email, "a@b.c");

        // Atomic overwrite of stored credentials
        let mut updated = creds.clone();
        updated.new_token = "tok-2".into();
        store.save(&updated).unwrap();
        assert_eq!(store.load().unwrap().new_token, "tok-2");
        let mode_after = std::fs::metadata(&paths.credentials_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode_after, 0o600);
        let data_entries_after: Vec<_> = std::fs::read_dir(&paths.data_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(data_entries_after, vec!["credentials.json"]);

        // Permissive permissions should still load (warn only, do not hard-fail)
        std::fs::set_permissions(
            &paths.credentials_file,
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_eq!(store.load().unwrap().new_token, "tok-2");

        store.clear().unwrap();
        assert!(matches!(store.load(), Err(AppError::NotAuthenticated)));

        paths.ensure_dirs().unwrap();
        std::fs::write(&paths.credentials_file, "not-json").unwrap();
        assert!(store.load().is_err());
    }
}
