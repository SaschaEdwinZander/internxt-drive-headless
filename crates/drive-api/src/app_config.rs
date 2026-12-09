use crate::app_error::{AppError, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_DRIVE_URL: &str = "https://gateway.internxt.com/drive";
pub const DEFAULT_BRIDGE_URL: &str = "https://gateway.internxt.com/network";
// Public client protocol constants shipped in the open-source `@internxt/cli` package
// (not private secrets); both remain overridable via `config.toml` or environment variables.
pub const DEFAULT_DESKTOP_HEADER: &str = "3b68706a367fd567b929396290b1de40768bb768";
pub const DEFAULT_APP_CRYPTO_SECRET: &str = "6KYQBP847D4ATSFA";
// Keep "drive-desktop-linux" for Internxt API / Cloudflare WAF header compatibility.
pub const DEFAULT_CLIENT_NAME: &str = "drive-desktop-linux";
pub const DEFAULT_CLIENT_VERSION: &str = "2.7.1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub drive_url: String,
    pub bridge_url: String,
    pub desktop_header: String,
    pub app_crypto_secret: String,
    pub new_crypto_key: Option<String>,
    pub client_name: String,
    pub client_version: String,
    pub block_size: usize,
    pub prefetch_blocks: usize,
    pub cache_max_bytes: u64,
    pub sync_interval_secs: u64,
    pub upload_concurrency: usize,
    pub upload_staging_dir: Option<PathBuf>,
    pub upload_staging_max_bytes: u64,
    pub upload_max_retries: u32,
    pub upload_retry_backoff_ms: u64,
    pub upload_timeout_secs: u64,
    pub sync_on_close: bool,
    pub ignore_metadata_errors: bool,
    pub fuse_debug_io: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            drive_url: DEFAULT_DRIVE_URL.to_string(),
            bridge_url: DEFAULT_BRIDGE_URL.to_string(),
            desktop_header: DEFAULT_DESKTOP_HEADER.to_string(),
            app_crypto_secret: DEFAULT_APP_CRYPTO_SECRET.to_string(),
            new_crypto_key: None,
            client_name: DEFAULT_CLIENT_NAME.to_string(),
            client_version: DEFAULT_CLIENT_VERSION.to_string(),
            block_size: 4 * 1024 * 1024,
            prefetch_blocks: 2,
            cache_max_bytes: 2 * 1024 * 1024 * 1024,
            sync_interval_secs: 60,
            upload_concurrency: 3,
            upload_staging_dir: None,
            upload_staging_max_bytes: 0,
            upload_max_retries: 5,
            upload_retry_backoff_ms: 1000,
            upload_timeout_secs: 600,
            sync_on_close: true,
            ignore_metadata_errors: false,
            fuse_debug_io: false,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub config_file: PathBuf,
    pub credentials_file: PathBuf,
    pub db_file: PathBuf,
    pub read_cache_dir: PathBuf,
    pub temp_write_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let proj = ProjectDirs::from("com", "internxt", "internxt-drive-headless")
            .ok_or_else(|| AppError::Config("Could not determine XDG directories".into()))?;
        let config_dir = proj.config_dir().to_path_buf();
        let data_dir = proj.data_dir().to_path_buf();
        let cache_dir = proj.cache_dir().to_path_buf();

        Ok(Self {
            config_file: config_dir.join("config.toml"),
            credentials_file: data_dir.join("credentials.json"),
            db_file: data_dir.join("drive.db"),
            read_cache_dir: cache_dir.join("blocks"),
            temp_write_dir: cache_dir.join("tmp"),
            config_dir,
            data_dir,
            cache_dir,
        })
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.config_dir)?;
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(&self.read_cache_dir)?;
        std::fs::create_dir_all(&self.temp_write_dir)?;
        Ok(())
    }
}

impl AppConfig {
    pub fn load(paths: &AppPaths) -> Result<Self> {
        let mut cfg = if paths.config_file.exists() {
            let raw = std::fs::read_to_string(&paths.config_file)?;
            toml::from_str::<AppConfig>(&raw)
                .map_err(|e| AppError::Config(format!("Invalid config.toml: {e}")))?
        } else {
            Self::default()
        };

        if let Ok(v) = std::env::var("NEW_DRIVE_URL")
            && !v.is_empty()
        {
            cfg.drive_url = v;
        }
        if let Ok(v) = std::env::var("BRIDGE_URL")
            && !v.is_empty()
        {
            cfg.bridge_url = v;
        }
        if let Ok(v) = std::env::var("INTERNXT_DESKTOP_HEADER_KEY")
            && !v.is_empty()
        {
            cfg.desktop_header = v;
        }
        if let Ok(v) = std::env::var("APP_CRYPTO_SECRET").or_else(|_| std::env::var("CRYPTO_KEY"))
            && !v.is_empty()
        {
            cfg.app_crypto_secret = v;
        }
        if let Ok(v) = std::env::var("NEW_CRYPTO_KEY")
            && !v.is_empty()
        {
            cfg.new_crypto_key = Some(v);
        }

        Ok(cfg)
    }

    pub fn save_default_if_missing(&self, paths: &AppPaths) -> Result<()> {
        if !paths.config_file.exists() {
            paths.ensure_dirs()?;
            let toml_str = toml::to_string_pretty(self)
                .map_err(|e| AppError::Config(format!("Failed to serialize config: {e}")))?;
            std::fs::write(&paths.config_file, toml_str)?;
        }
        Ok(())
    }

    pub fn effective_staging_dir(&self, paths: &AppPaths) -> PathBuf {
        self.upload_staging_dir
            .clone()
            .unwrap_or_else(|| paths.temp_write_dir.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_app_paths(root: &std::path::Path) -> AppPaths {
        let config_dir = root.join("config");
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");
        AppPaths {
            config_file: config_dir.join("config.toml"),
            credentials_file: data_dir.join("credentials.json"),
            db_file: data_dir.join("drive.db"),
            read_cache_dir: cache_dir.join("blocks"),
            temp_write_dir: cache_dir.join("tmp"),
            config_dir,
            data_dir,
            cache_dir,
        }
    }

    #[test]
    fn resolves_paths_and_creates_directories() {
        let resolved = AppPaths::resolve().unwrap();
        assert!(resolved.config_file.ends_with("config.toml"));
        assert!(resolved.credentials_file.ends_with("credentials.json"));
        assert!(resolved.db_file.ends_with("drive.db"));

        let dir = tempfile::tempdir().unwrap();
        let paths = temp_app_paths(dir.path());
        paths.ensure_dirs().unwrap();
        assert!(paths.config_dir.is_dir());
        assert!(paths.data_dir.is_dir());
        assert!(paths.read_cache_dir.is_dir());
        assert!(paths.temp_write_dir.is_dir());
    }

    #[test]
    fn saves_and_loads_config_with_toml_and_env_overrides() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = temp_app_paths(dir.path());

        let defaults = AppConfig::default();
        defaults.save_default_if_missing(&paths).unwrap();
        assert!(paths.config_file.exists());
        // Calling a second time must not overwrite existing config
        std::fs::write(&paths.config_file, "block_size = 1024\n").unwrap();
        defaults.save_default_if_missing(&paths).unwrap();

        unsafe {
            std::env::set_var("NEW_DRIVE_URL", "https://drive.override.test");
            std::env::set_var("BRIDGE_URL", "https://bridge.override.test");
            std::env::set_var("INTERNXT_DESKTOP_HEADER_KEY", "hdr-override");
            std::env::set_var("APP_CRYPTO_SECRET", "sec-override");
            std::env::set_var("NEW_CRYPTO_KEY", "new-key-override");
        }
        let loaded = AppConfig::load(&paths).unwrap();
        unsafe {
            std::env::remove_var("NEW_DRIVE_URL");
            std::env::remove_var("BRIDGE_URL");
            std::env::remove_var("INTERNXT_DESKTOP_HEADER_KEY");
            std::env::remove_var("APP_CRYPTO_SECRET");
            std::env::remove_var("NEW_CRYPTO_KEY");
        }

        assert_eq!(loaded.block_size, 1024);
        assert_eq!(loaded.drive_url, "https://drive.override.test");
        assert_eq!(loaded.bridge_url, "https://bridge.override.test");
        assert_eq!(loaded.desktop_header, "hdr-override");
        assert_eq!(loaded.app_crypto_secret, "sec-override");
        assert_eq!(loaded.new_crypto_key.as_deref(), Some("new-key-override"));
    }

    #[test]
    fn rejects_invalid_config_toml() {
        let dir = tempfile::tempdir().unwrap();
        let paths = temp_app_paths(dir.path());
        paths.ensure_dirs().unwrap();
        std::fs::write(&paths.config_file, "block_size = \"not_a_number\"").unwrap();
        assert!(AppConfig::load(&paths).is_err());
    }
}
