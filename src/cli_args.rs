use clap::{Parser, Subcommand};
use std::path::PathBuf;

pub const APP_VERSION: &str = env!("INTERNXT_DRIVE_HEADLESS_VERSION");

#[derive(Parser)]
#[command(
    name = "internxt-drive-headless",
    version = APP_VERSION,
    about = "Headless Rust Internxt Drive client with native FUSE mount, WebDAV, and MCP servers"
)]
pub struct Cli {
    /// Optional credentials JSON file (encrypted Format A/B or plaintext Format C) for automatic login
    #[arg(long, global = true, value_name = "PATH")]
    pub credentials_file: Option<PathBuf>,

    /// Optional file containing the decryption secret for Format B credentials files (trimmed UTF-8)
    #[arg(long, global = true, value_name = "PATH")]
    pub credentials_secret_file: Option<PathBuf>,

    /// Optional file containing a Base32 TOTP secret or otpauth:// URI for unattended 2FA login
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        env = "INTERNXT_DRIVE_HEADLESS_TOTP_SECRET_FILE"
    )]
    pub totp_secret_file: Option<PathBuf>,

    /// Isolated named profile under XDG config/data/cache `profiles/<NAME>` for multi-account setups
    #[arg(
        long,
        global = true,
        value_name = "NAME",
        env = "INTERNXT_DRIVE_HEADLESS_PROFILE",
        conflicts_with = "data_dir"
    )]
    pub profile: Option<String>,

    /// Explicit root directory for config, credentials, SQLite index, and cache (multi-account isolation)
    #[arg(
        long,
        global = true,
        value_name = "PATH",
        env = "INTERNXT_DRIVE_HEADLESS_DATA_DIR",
        conflicts_with = "profile"
    )]
    pub data_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Serve the indexed Drive over WebDAV without mounting FUSE
    #[cfg(feature = "webdav")]
    Webdav(crate::commands::webdav_command::WebdavArgs),
    /// Authenticate with Internxt (email/password + 2FA, --sso-url, or --credentials-file)
    Login {
        #[arg(long)]
        email: Option<String>,
        #[arg(long)]
        sso_url: Option<String>,
        #[arg(long)]
        tfa: Option<String>,
    },
    /// Create an encrypted JSON credentials file ({ "cred_enc": ..., "secret": ... } or Format B with --omit-secret)
    CreateCredentialsFile {
        /// Output JSON file path
        output: PathBuf,
        /// Internxt account email (prompts if omitted)
        #[arg(long)]
        email: Option<String>,
        /// Secret passphrase for double AES-256-CBC encryption (prompts if omitted)
        #[arg(long)]
        secret: Option<String>,
        /// Omit the 'secret' field from the output JSON (Format B; supply secret separately via --credentials-secret-file or env)
        #[arg(long, default_value_t = false)]
        omit_secret: bool,
        /// Optional Base32 TOTP secret or otpauth:// URI to store for unattended 2FA logins
        #[arg(long, value_name = "BASE32_OR_OTPAUTH")]
        totp_secret: Option<String>,
    },
    /// Logout and remove local credentials
    Logout,
    /// Show current session, account, and storage usage
    Status,
    /// Synchronize remote metadata into local SQLite index
    Sync {
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        backups: bool,
    },
    /// List files and folders at a remote path
    Ls {
        #[arg(default_value = "/")]
        path: String,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        no_sync: bool,
    },
    /// Download and decrypt a file from Internxt Drive
    Get {
        remote_path: String,
        local_path: Option<PathBuf>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        no_sync: bool,
    },
    /// Encrypt and upload a local file to Internxt Drive
    Put {
        local_path: PathBuf,
        remote_path: String,
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Create a remote directory
    Mkdir {
        remote_path: String,
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Move a remote file or directory to Trash
    Rm {
        remote_path: String,
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Mount Internxt Drive via native Linux FUSE
    Mount {
        mountpoint: PathBuf,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        allow_other: bool,
        #[arg(long)]
        auto_unmount: bool,
        #[arg(long)]
        no_backups: bool,
        /// Run FUSE mount in the background as a detached daemon
        #[arg(long, short = 'd')]
        daemon: bool,
        /// Log file path when running with --daemon (default: ~/.local/share/internxt-drive-headless/mount.log)
        #[arg(long)]
        log_file: Option<PathBuf>,
        /// PID file path when running with --daemon (default: ~/.local/share/internxt-drive-headless/mount.pid)
        #[arg(long)]
        pid_file: Option<PathBuf>,
        /// Override local write-staging directory (must have enough space for active uploads)
        #[arg(long, value_name = "PATH")]
        staging_dir: Option<PathBuf>,
        /// Maximum total bytes in write-staging before applying backpressure (0 = unlimited)
        #[arg(long, value_name = "BYTES")]
        staging_max_bytes: Option<u64>,
        /// Maximum concurrent background file uploads (use 1 for conservative long-running backups)
        #[arg(long, value_name = "N")]
        upload_concurrency: Option<usize>,
        /// Maximum retry attempts for transient Drive API / Bridge upload & download failures
        #[arg(long, value_name = "N")]
        upload_max_retries: Option<u32>,
        /// Initial exponential retry backoff in milliseconds
        #[arg(long, value_name = "MS")]
        upload_retry_backoff_ms: Option<u64>,
        /// Per-request upload/download timeout in seconds
        #[arg(long, value_name = "SECS")]
        upload_timeout_secs: Option<u64>,
        /// Commit uploads synchronously on FUSE flush/close (default: true; use --sync-on-close=false to defer to release)
        #[arg(
            long,
            value_name = "BOOL",
            require_equals = true,
            num_args = 0..=1,
            default_missing_value = "true"
        )]
        sync_on_close: Option<bool>,
        /// Ignore unsupported or failing metadata operations (xattr/chmod/chown/mtime) instead of returning errors
        #[arg(long)]
        ignore_metadata_errors: bool,
        /// Emit FUSE I/O lifecycle logs (open/create/flush/release/rename/unlink) at info level
        #[arg(long)]
        fuse_debug_io: bool,
    },
    /// Manage Workspaces
    Workspaces {
        #[command(subcommand)]
        action: WorkspaceCommands,
    },
    /// Inspect and restore Backups
    Backups {
        #[command(subcommand)]
        action: BackupCommands,
    },
    /// Inspect and empty Trash
    Trash {
        #[command(subcommand)]
        action: TrashCommands,
    },
    /// Start an MCP (Model Context Protocol) server for AI assistants
    Mcp {
        /// Transport protocol ('stdio' or 'http')
        #[arg(long, value_enum, env = "MCP_TRANSPORT", default_value_t = McpTransportArg::Stdio)]
        transport: McpTransportArg,
        /// Listen address when --transport=http
        #[arg(long, env = "MCP_BIND", default_value = "127.0.0.1:8080")]
        bind: String,
        /// Bearer token for HTTP authentication (required for --transport=http unless --no-auth)
        #[arg(long, env = "MCP_AUTH_TOKEN")]
        auth_token: Option<String>,
        /// Disable HTTP Bearer authentication
        #[arg(long, env = "MCP_NO_AUTH", default_value_t = false)]
        no_auth: bool,
        /// Allowed HTTP Host headers (comma-separated, or '*' to disable host header check)
        #[arg(long, env = "MCP_ALLOWED_HOSTS", value_delimiter = ',')]
        allowed_hosts: Vec<String>,
        /// Enable write tools (drive_write_file, drive_mkdir, drive_rm); read-only by default
        #[arg(long, env = "MCP_ENABLE_WRITING", default_value_t = false)]
        enable_writing: bool,
        /// Also allow irreversible Trash deletion tools (requires --enable-writing)
        #[arg(long, env = "MCP_ALLOW_DESTRUCTIVE", default_value_t = false)]
        allow_destructive: bool,
        /// Maximum bytes returned per drive_read_file call
        #[arg(long, env = "MCP_MAX_READ_BYTES", default_value_t = 1_048_576)]
        max_read_bytes: usize,
        /// Default Workspace ID for Drive tools
        #[arg(long, env = "WORKSPACE")]
        workspace: Option<String>,
        /// Skip syncing metadata before read/search tools by default
        #[arg(long, env = "MCP_NO_SYNC", default_value_t = false)]
        no_sync: bool,
    },
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpTransportArg {
    Stdio,
    Http,
}

#[derive(Subcommand)]
pub enum WorkspaceCommands {
    /// List available Workspaces
    List,
    /// Sync metadata for a Workspace
    Sync { workspace_id: String },
}

#[derive(Subcommand)]
pub enum BackupCommands {
    /// List backup devices
    List,
    /// List files inside a backup device tree
    Ls {
        device: String,
        #[arg(default_value = "/")]
        path: String,
        #[arg(long)]
        no_sync: bool,
    },
    /// Restore a file or folder from a backup device to a local path
    Restore {
        device: String,
        remote_path: String,
        local_path: PathBuf,
        #[arg(long)]
        no_sync: bool,
    },
}

#[derive(Subcommand)]
pub enum TrashCommands {
    /// List trashed items
    List {
        #[arg(long)]
        no_sync: bool,
    },
    /// Permanently delete a specific item from Trash ('file' or 'folder')
    Delete { item_type: String, uuid: String },
    /// Permanently empty all items in Trash
    Empty,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::sync::Mutex;

    static CLI_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn parses_all_subcommands_and_flags() {
        let cli = Cli::try_parse_from([
            "internxt-drive-headless",
            "--credentials-file",
            "/tmp/creds.json",
            "--credentials-secret-file",
            "/tmp/creds.secret",
            "login",
            "--email",
            "u@example.com",
            "--tfa",
            "123456",
        ])
        .unwrap();
        assert_eq!(cli.credentials_file, Some(PathBuf::from("/tmp/creds.json")));
        assert_eq!(
            cli.credentials_secret_file,
            Some(PathBuf::from("/tmp/creds.secret"))
        );
        assert!(matches!(cli.command, Commands::Login { .. }));

        assert!(matches!(
            Cli::try_parse_from([
                "internxt-drive-headless",
                "create-credentials-file",
                "/tmp/c.json",
                "--email",
                "a@b",
                "--secret",
                "s",
                "--omit-secret",
            ])
            .unwrap()
            .command,
            Commands::CreateCredentialsFile {
                omit_secret: true,
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "logout"])
                .unwrap()
                .command,
            Commands::Logout
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "status"])
                .unwrap()
                .command,
            Commands::Status
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "sync", "--backups"])
                .unwrap()
                .command,
            Commands::Sync { backups: true, .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "ls", "/Docs", "--no-sync"])
                .unwrap()
                .command,
            Commands::Ls { no_sync: true, .. }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "internxt-drive-headless",
                "get",
                "/a.txt",
                "/tmp/a.txt",
                "--no-sync"
            ])
            .unwrap()
            .command,
            Commands::Get { no_sync: true, .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "put", "/tmp/a.txt", "/a.txt"])
                .unwrap()
                .command,
            Commands::Put { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "mkdir", "/Docs"])
                .unwrap()
                .command,
            Commands::Mkdir { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "rm", "/a.txt"])
                .unwrap()
                .command,
            Commands::Rm { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "internxt-drive-headless",
                "mount",
                "/mnt/drive",
                "--allow-other",
                "--auto-unmount",
                "--no-backups",
                "--daemon",
                "--log-file",
                "/tmp/m.log",
                "--pid-file",
                "/tmp/m.pid",
            ])
            .unwrap()
            .command,
            Commands::Mount {
                daemon: true,
                no_backups: true,
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "workspaces", "list"])
                .unwrap()
                .command,
            Commands::Workspaces {
                action: WorkspaceCommands::List
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "workspaces", "sync", "ws-1"])
                .unwrap()
                .command,
            Commands::Workspaces {
                action: WorkspaceCommands::Sync { .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "backups", "list"])
                .unwrap()
                .command,
            Commands::Backups {
                action: BackupCommands::List
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "backups", "ls", "Laptop", "/"])
                .unwrap()
                .command,
            Commands::Backups {
                action: BackupCommands::Ls { .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "internxt-drive-headless",
                "backups",
                "restore",
                "Laptop",
                "/a",
                "/tmp/a"
            ])
            .unwrap()
            .command,
            Commands::Backups {
                action: BackupCommands::Restore { .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "trash", "list", "--no-sync"])
                .unwrap()
                .command,
            Commands::Trash {
                action: TrashCommands::List { no_sync: true }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "internxt-drive-headless",
                "trash",
                "delete",
                "file",
                "uuid-1"
            ])
            .unwrap()
            .command,
            Commands::Trash {
                action: TrashCommands::Delete { .. }
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["internxt-drive-headless", "trash", "empty"])
                .unwrap()
                .command,
            Commands::Trash {
                action: TrashCommands::Empty
            }
        ));
    }

    #[test]
    fn parses_mcp_defaults_and_environment_overrides() {
        let _guard = CLI_ENV_LOCK.lock().unwrap();
        let def = Cli::try_parse_from(["internxt-drive-headless", "mcp"]).unwrap();
        match def.command {
            Commands::Mcp {
                transport,
                bind,
                enable_writing,
                allow_destructive,
                max_read_bytes,
                no_auth,
                ..
            } => {
                assert_eq!(transport, McpTransportArg::Stdio);
                assert_eq!(bind, "127.0.0.1:8080");
                assert!(!enable_writing);
                assert!(!allow_destructive);
                assert!(!no_auth);
                assert_eq!(max_read_bytes, 1_048_576);
            }
            _ => panic!("expected Mcp"),
        }

        unsafe {
            std::env::set_var("MCP_TRANSPORT", "http");
            std::env::set_var("MCP_BIND", "0.0.0.0:9090");
            std::env::set_var("MCP_ENABLE_WRITING", "true");
            std::env::set_var("MCP_ALLOW_DESTRUCTIVE", "true");
            std::env::set_var("MCP_ALLOWED_HOSTS", "localhost,drive.local");
            std::env::set_var("MCP_AUTH_TOKEN", "secret-tok");
        }
        let ov = Cli::try_parse_from(["internxt-drive-headless", "mcp"]).unwrap();
        unsafe {
            std::env::remove_var("MCP_TRANSPORT");
            std::env::remove_var("MCP_BIND");
            std::env::remove_var("MCP_ENABLE_WRITING");
            std::env::remove_var("MCP_ALLOW_DESTRUCTIVE");
            std::env::remove_var("MCP_ALLOWED_HOSTS");
            std::env::remove_var("MCP_AUTH_TOKEN");
        }
        match ov.command {
            Commands::Mcp {
                transport,
                bind,
                auth_token,
                allowed_hosts,
                enable_writing,
                allow_destructive,
                ..
            } => {
                assert_eq!(transport, McpTransportArg::Http);
                assert_eq!(bind, "0.0.0.0:9090");
                assert_eq!(auth_token.as_deref(), Some("secret-tok"));
                assert_eq!(allowed_hosts, vec!["localhost", "drive.local"]);
                assert!(enable_writing);
                assert!(allow_destructive);
            }
            _ => panic!("expected Mcp"),
        }
    }

    #[test]
    fn help_output_includes_mcp_subcommand_and_options() {
        use clap::CommandFactory;
        let mut cmd = Cli::command();
        let top_help = cmd.render_help().to_string();
        assert!(top_help.contains("MCP server"));
        assert!(top_help.contains("mcp"));

        let mcp_sub = cmd
            .find_subcommand_mut("mcp")
            .expect("mcp subcommand missing");
        let mcp_help = mcp_sub.render_help().to_string();
        assert!(mcp_help.contains("--transport"));
        assert!(mcp_help.contains("--enable-writing"));
        assert!(mcp_help.contains("MCP_TRANSPORT"));

        assert!(!APP_VERSION.is_empty());
        let ver = Cli::command().render_version();
        assert_eq!(ver.trim(), format!("internxt-drive-headless {APP_VERSION}"));
    }

    #[test]
    fn parses_new_mount_stability_flags() {
        let cli = Cli::try_parse_from([
            "internxt-drive-headless",
            "mount",
            "--staging-dir",
            "/var/tmp/drive-staging",
            "--staging-max-bytes",
            "10737418240",
            "--upload-concurrency",
            "1",
            "--upload-max-retries",
            "8",
            "--upload-retry-backoff-ms",
            "2000",
            "--upload-timeout-secs",
            "900",
            "--sync-on-close",
            "--ignore-metadata-errors",
            "--fuse-debug-io",
            "/mnt/drive",
        ])
        .unwrap();
        match cli.command {
            Commands::Mount {
                mountpoint,
                staging_dir,
                staging_max_bytes,
                upload_concurrency,
                upload_max_retries,
                upload_retry_backoff_ms,
                upload_timeout_secs,
                sync_on_close,
                ignore_metadata_errors,
                fuse_debug_io,
                ..
            } => {
                assert_eq!(mountpoint, PathBuf::from("/mnt/drive"));
                assert_eq!(staging_dir, Some(PathBuf::from("/var/tmp/drive-staging")));
                assert_eq!(staging_max_bytes, Some(10_737_418_240));
                assert_eq!(upload_concurrency, Some(1));
                assert_eq!(upload_max_retries, Some(8));
                assert_eq!(upload_retry_backoff_ms, Some(2000));
                assert_eq!(upload_timeout_secs, Some(900));
                assert_eq!(sync_on_close, Some(true));
                assert!(ignore_metadata_errors);
                assert!(fuse_debug_io);
            }
            _ => panic!("expected Mount"),
        }

        let cli_false = Cli::try_parse_from([
            "internxt-drive-headless",
            "mount",
            "--sync-on-close=false",
            "/mnt/drive",
        ])
        .unwrap();
        match cli_false.command {
            Commands::Mount {
                mountpoint,
                sync_on_close,
                ..
            } => {
                assert_eq!(mountpoint, PathBuf::from("/mnt/drive"));
                assert_eq!(sync_on_close, Some(false));
            }
            _ => panic!("expected Mount"),
        }

        let cli_default =
            Cli::try_parse_from(["internxt-drive-headless", "mount", "/mnt/drive"]).unwrap();
        match cli_default.command {
            Commands::Mount {
                mountpoint,
                sync_on_close,
                ignore_metadata_errors,
                fuse_debug_io,
                ..
            } => {
                assert_eq!(mountpoint, PathBuf::from("/mnt/drive"));
                assert_eq!(sync_on_close, None);
                assert!(!ignore_metadata_errors);
                assert!(!fuse_debug_io);
            }
            _ => panic!("expected Mount"),
        }
    }

    #[test]
    fn parses_profile_data_dir_and_totp_flags() {
        let cli = Cli::try_parse_from([
            "internxt-drive-headless",
            "--profile",
            "work",
            "--totp-secret-file",
            "/etc/internxt/totp.secret",
            "status",
        ])
        .unwrap();
        assert_eq!(cli.profile.as_deref(), Some("work"));
        assert_eq!(cli.data_dir, None);
        assert_eq!(
            cli.totp_secret_file,
            Some(PathBuf::from("/etc/internxt/totp.secret"))
        );

        let cli_dir = Cli::try_parse_from([
            "internxt-drive-headless",
            "--data-dir",
            "/srv/acct-a",
            "create-credentials-file",
            "/srv/acct-a/creds.json",
            "--totp-secret",
            "GEZDGNBVGY3TQOJQ",
        ])
        .unwrap();
        assert_eq!(cli_dir.profile, None);
        assert_eq!(cli_dir.data_dir, Some(PathBuf::from("/srv/acct-a")));
        match cli_dir.command {
            Commands::CreateCredentialsFile { totp_secret, .. } => {
                assert_eq!(totp_secret.as_deref(), Some("GEZDGNBVGY3TQOJQ"));
            }
            _ => panic!("expected CreateCredentialsFile"),
        }

        assert!(
            Cli::try_parse_from([
                "internxt-drive-headless",
                "--profile",
                "work",
                "--data-dir",
                "/srv/acct-a",
                "status",
            ])
            .is_err()
        );
    }
}
