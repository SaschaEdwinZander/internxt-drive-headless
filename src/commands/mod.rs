pub mod auth_command;
pub mod backups_command;
pub mod drive_command;
pub mod mcp_command;
pub mod mount_command;
pub mod trash_command;
#[cfg(feature = "webdav")]
pub mod webdav_command;
pub mod workspaces_command;

use crate::app_wiring::AppWiring;
use crate::cli_args::{Cli, Commands};
use crate::daemon_process::spawn_mount_daemon;
use drive_api::app_error::Result;
use std::io::{self, Write};

pub fn prompt_line(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

pub async fn dispatch(cli: Cli, wiring: &AppWiring) -> Result<()> {
    let credentials_file = cli.credentials_file;
    let credentials_secret_file = cli.credentials_secret_file;
    let totp_secret_file = cli.totp_secret_file.filter(|p| !p.as_os_str().is_empty());
    let profile = cli.profile.filter(|s| !s.is_empty());
    let data_dir = cli.data_dir.filter(|p| !p.as_os_str().is_empty());
    let owned_wiring;
    let wiring = if credentials_secret_file != wiring.credentials_secret_file
        || totp_secret_file != wiring.totp_secret_file
    {
        owned_wiring =
            wiring.with_auth_files(credentials_secret_file.clone(), totp_secret_file.clone())?;
        &owned_wiring
    } else {
        wiring
    };

    match cli.command {
        Commands::Login {
            email,
            sso_url,
            tfa,
        } => {
            auth_command::cmd_login(
                wiring.auth_service.as_ref(),
                wiring.credentials_file_service.as_ref(),
                email,
                sso_url,
                tfa,
                credentials_file.as_deref(),
                totp_secret_file.as_deref(),
            )
            .await
        }
        Commands::CreateCredentialsFile {
            output,
            email,
            secret,
            omit_secret,
            totp_secret,
        } => auth_command::cmd_create_credentials_file(
            wiring.credentials_file_service.as_ref(),
            &output,
            email,
            secret,
            omit_secret,
            totp_secret.as_deref(),
        ),
        Commands::Logout => auth_command::cmd_logout(wiring.auth_service.as_ref()).await,
        Commands::Status => drive_command::cmd_status(wiring, credentials_file.as_deref()).await,
        Commands::Sync { workspace, backups } => {
            drive_command::cmd_sync(
                wiring,
                workspace.as_deref(),
                backups,
                credentials_file.as_deref(),
            )
            .await
        }
        Commands::Ls {
            path,
            workspace,
            no_sync,
        } => {
            drive_command::cmd_ls(
                wiring,
                &path,
                workspace.as_deref(),
                no_sync,
                credentials_file.as_deref(),
            )
            .await
        }
        Commands::Get {
            remote_path,
            local_path,
            workspace,
            no_sync,
        } => {
            drive_command::cmd_get(
                wiring,
                &remote_path,
                local_path.as_deref(),
                workspace.as_deref(),
                no_sync,
                credentials_file.as_deref(),
            )
            .await
        }
        Commands::Put {
            local_path,
            remote_path,
            workspace,
        } => {
            drive_command::cmd_put(
                wiring,
                &local_path,
                &remote_path,
                workspace.as_deref(),
                credentials_file.as_deref(),
            )
            .await
        }
        Commands::Mkdir {
            remote_path,
            workspace,
        } => {
            drive_command::cmd_mkdir(
                wiring,
                &remote_path,
                workspace.as_deref(),
                credentials_file.as_deref(),
            )
            .await
        }
        Commands::Rm {
            remote_path,
            workspace,
        } => {
            drive_command::cmd_rm(
                wiring,
                &remote_path,
                workspace.as_deref(),
                credentials_file.as_deref(),
            )
            .await
        }
        Commands::Mount {
            mountpoint,
            workspace,
            allow_other,
            auto_unmount,
            no_backups,
            daemon,
            log_file,
            pid_file,
            staging_dir,
            staging_max_bytes,
            upload_concurrency,
            upload_max_retries,
            upload_retry_backoff_ms,
            upload_timeout_secs,
            sync_on_close,
            ignore_metadata_errors,
            fuse_debug_io,
        } => {
            let is_daemon_child =
                std::env::var_os("_INTERNXT_DRIVE_HEADLESS_DAEMON_CHILD").is_some();
            let effective_pid_file = if is_daemon_child {
                Some(pid_file.unwrap_or_else(|| wiring.paths.data_dir.join("mount.pid")))
            } else {
                pid_file
            };
            let opts = mount_command::MountOptions {
                mountpoint,
                workspace,
                allow_other,
                auto_unmount,
                no_backups,
                log_file,
                pid_file: effective_pid_file,
                credentials_file,
                credentials_secret_file,
                totp_secret_file,
                profile,
                data_dir,
                staging_dir,
                staging_max_bytes,
                upload_concurrency,
                upload_max_retries,
                upload_retry_backoff_ms,
                upload_timeout_secs,
                sync_on_close,
                ignore_metadata_errors,
                fuse_debug_io,
            };
            if daemon && !is_daemon_child {
                spawn_mount_daemon(&wiring.paths, &opts).await
            } else {
                mount_command::cmd_mount_with_readiness(wiring, &opts).await
            }
        }
        Commands::Workspaces { action } => {
            workspaces_command::cmd_workspaces(wiring, action, credentials_file.as_deref()).await
        }
        Commands::Backups { action } => {
            backups_command::cmd_backups(wiring, action, credentials_file.as_deref()).await
        }
        Commands::Trash { action } => {
            trash_command::cmd_trash(wiring, action, credentials_file.as_deref()).await
        }
        #[cfg(feature = "webdav")]
        Commands::Webdav(args) => {
            webdav_command::run(wiring, args, credentials_file.as_deref()).await
        }
        Commands::Mcp {
            transport,
            bind,
            auth_token,
            no_auth,
            allowed_hosts,
            enable_writing,
            allow_destructive,
            max_read_bytes,
            workspace,
            no_sync,
        } => {
            mcp_command::cmd_mcp(
                wiring,
                transport,
                bind,
                auth_token,
                no_auth,
                allowed_hosts,
                enable_writing,
                allow_destructive,
                max_read_bytes,
                workspace,
                no_sync,
                credentials_file.as_deref(),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_args::{BackupCommands, McpTransportArg, TrashCommands, WorkspaceCommands};
    use drive_api::app_config::{AppConfig, AppPaths};
    use drive_api::credentials_store::CredentialsStore;
    use drive_api::crypto::aes_ctr_cipher::CtrStreamCipher;
    use drive_api::crypto::file_key_derivation::{generate_file_key, shard_hash_bytes};
    use drive_api::crypto::openssl_legacy_cipher::openssl_salted_encrypt;
    use drive_api::stored_credentials::{StoredCredentials, UserProfile};
    use drive_storage_impl::CredentialsStoreImpl;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const BUCKET_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";

    fn b64url_no_pad(data: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((n >> 6) & 63) as usize] as char);
            }
            if chunk.len() > 2 {
                out.push(TABLE[(n & 63) as usize] as char);
            }
        }
        out
    }

    fn fake_jwt(exp: u64) -> String {
        let h = b64url_no_pad(br#"{"alg":"HS256","typ":"JWT"}"#);
        let p = b64url_no_pad(
            format!(r#"{{"iat":{},"exp":{exp}}}"#, exp.saturating_sub(3600)).as_bytes(),
        );
        format!("{h}.{p}.sig")
    }

    fn test_paths(dir: &std::path::Path) -> AppPaths {
        AppPaths {
            config_dir: dir.join("cfg"),
            data_dir: dir.join("data"),
            cache_dir: dir.join("cache"),
            config_file: dir.join("cfg/config.toml"),
            credentials_file: dir.join("cfg/credentials.json"),
            db_file: dir.join("data/metadata.db"),
            read_cache_dir: dir.join("cache/blocks"),
            temp_write_dir: dir.join("cache/staging"),
        }
    }

    #[tokio::test]
    async fn dispatches_all_cli_commands_against_mock_backend() {
        let server = MockServer::start().await;
        let tmp = TempDir::new().unwrap();
        let paths = test_paths(tmp.path());
        paths.ensure_dirs().unwrap();

        let exp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 7200;
        let token = fake_jwt(exp);
        let creds = StoredCredentials {
            new_token: token.clone(),
            mnemonic: MNEMONIC.into(),
            private_key: None,
            user: UserProfile {
                email: "cli@example.com".into(),
                user_id: "1".into(),
                uuid: "u-uuid-1".into(),
                bridge_user: "bu".into(),
                bucket: BUCKET_ID.into(),
                backups_bucket: Some(BUCKET_ID.into()),
                root_folder_id: "root-1".into(),
            },
        };
        CredentialsStoreImpl::new(paths.clone())
            .save(&creds)
            .unwrap();

        let enc_mnem = openssl_salted_encrypt(MNEMONIC, "pw123").unwrap();
        let s_key = openssl_salted_encrypt(
            "00112233445566778899aabbccddeeff",
            &AppConfig::default().app_crypto_secret,
        )
        .unwrap();

        // Auth mocks for credentials-file login + logout
        Mock::given(method("POST"))
            .and(path("/auth/login"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "hasKeys": true, "sKey": s_key, "tfa": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/auth/login/access"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "newToken": token,
                "user": {
                    "email": "cli@example.com", "userId": "1", "uuid": "u-uuid-1",
                    "bridgeUser": "bu", "bucket": BUCKET_ID, "backupsBucket": BUCKET_ID,
                    "rootFolderId": "root-1", "mnemonic": enc_mnem
                }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/auth/logout"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        // Status mocks
        Mock::given(method("GET"))
            .and(path("/users/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "drive": 100, "backup": 50, "mail": 0, "total": 150
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/limit"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "maxSpaceBytes": 10_737_418_240u64
            })))
            .mount(&server)
            .await;

        // Personal sync & v2 backup sync mocks
        Mock::given(method("GET"))
            .and(path("/folders/sync"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "folders": [{
                    "uuid": "sub-1", "type": "folder", "parentUuid": "root-1", "userId": 1,
                    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                    "plainName": "Docs", "status": "EXISTS"
                }, {
                    "uuid": "tr-dir", "type": "folder", "parentUuid": "root-1", "userId": 1,
                    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                    "plainName": "OldDir", "status": "TRASHED"
                }],
                "nextCursor": null
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/files/sync"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "files": [{
                    "uuid": "f-1", "fileId": "fid-1", "type": "txt", "size": 5,
                    "bucket": BUCKET_ID, "folderUuid": "root-1", "userId": 1,
                    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                    "plainName": "hello", "status": "EXISTS"
                }],
                "nextCursor": null
            })))
            .mount(&server)
            .await;

        // Put / Get / Mkdir / Rm mocks
        let put_url = format!("{}/s3/up", server.uri());
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{BUCKET_ID}/files/start")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploads": [{"uuid": "su-1", "url": put_url}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/s3/up"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/v2/buckets/{BUCKET_ID}/files/finish")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "fid-up"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/files"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "uuid": "f-up", "fileId": "fid-up", "type": "txt", "size": 4,
                "bucket": BUCKET_ID, "folderUuid": "root-1", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "up", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/folders"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "uuid": "new-dir", "type": "folder", "parentUuid": "root-1", "userId": 1,
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
                "plainName": "NewDir", "status": "EXISTS"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/storage/trash/add"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        // Encrypted download mock for Get + Backups restore
        let index_bytes = [0x55u8; 32];
        let iv: [u8; 16] = index_bytes[..16].try_into().unwrap();
        let key = generate_file_key(MNEMONIC, BUCKET_ID, &index_bytes).unwrap();
        let plain = b"hello".to_vec();
        let mut ct = plain.clone();
        CtrStreamCipher::new(&key, &iv).apply_in_place(&mut ct);
        let to_hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let hash = to_hex(&shard_hash_bytes(&ct));
        Mock::given(method("GET"))
            .and(path(format!("/buckets/{BUCKET_ID}/files/fid-1/info")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "bucket": BUCKET_ID, "index": to_hex(&index_bytes), "size": plain.len(), "version": 2,
                "shards": [{"index": 0, "size": ct.len(), "hash": hash, "url": format!("{}/s3/dl", server.uri())}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/s3/dl"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(ct))
            .mount(&server)
            .await;

        // Workspaces mocks
        Mock::given(method("GET"))
            .and(path("/workspaces"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "availableWorkspaces": [{
                    "workspace": {"id": "ws-1", "name": "Team", "rootFolderId": "ws-root", "setupCompleted": true},
                    "workspaceUser": {"id": "wu-1", "key": "k", "workspaceId": "ws-1", "rootFolderId": "ws-root", "deactivated": false}
                }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws-1/credentials"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "workspaceId": "ws-1",
                "bucket": BUCKET_ID,
                "workspaceUserId": "wu-1",
                "email": "cli@example.com",
                "credentials": { "networkPass": "wp", "networkUser": "wu" },
                "tokenHeader": "ws-tok"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws-1/folders/sync"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"folders": [], "nextCursor": null})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/workspaces/ws-1/files/sync"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"files": [], "nextCursor": null})),
            )
            .mount(&server)
            .await;

        // Backups mocks
        Mock::given(method("GET"))
            .and(path("/backup/deviceAsFolder"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"uuid": "dev-1", "plainName": "Laptop", "bucket": BUCKET_ID, "removed": false, "deleted": false}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/v2/content/dev-1/folders"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"folders": []})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/folders/v2/content/dev-1/files"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "files": [{
                    "uuid": "bf-1", "fileId": "fid-1", "type": "txt", "size": 5, "bucket": BUCKET_ID,
                    "folderUuid": "dev-1", "userId": 1, "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z", "plainName": "bk", "status": "EXISTS"
                }]
            })))
            .mount(&server)
            .await;

        // Trash delete & empty mocks
        Mock::given(method("DELETE"))
            .and(path("/storage/trash"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/storage/trash/all"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let cfg = AppConfig {
            drive_url: server.uri(),
            bridge_url: server.uri(),
            ..Default::default()
        };
        let wiring = AppWiring::new(paths.clone(), cfg).unwrap();

        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Status,
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Sync {
                    workspace: None,
                    backups: true,
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Ls {
                    path: "/".into(),
                    workspace: None,
                    no_sync: true,
                },
            },
            &wiring,
        )
        .await
        .unwrap();

        let local_up = tmp.path().join("up.txt");
        let local_dl = tmp.path().join("dl.txt");
        let local_restored = tmp.path().join("restored.txt");
        std::fs::write(&local_up, b"data").unwrap();

        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Put {
                    local_path: local_up,
                    remote_path: "/up.txt".into(),
                    workspace: None,
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Get {
                    remote_path: "/hello.txt".into(),
                    local_path: Some(local_dl.clone()),
                    workspace: None,
                    no_sync: true,
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&local_dl).unwrap(), b"hello");

        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Mkdir {
                    remote_path: "/NewDir".into(),
                    workspace: None,
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Rm {
                    remote_path: "/NewDir".into(),
                    workspace: None,
                },
            },
            &wiring,
        )
        .await
        .unwrap();

        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Workspaces {
                    action: WorkspaceCommands::List,
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Workspaces {
                    action: WorkspaceCommands::Sync {
                        workspace_id: "ws-1".into(),
                    },
                },
            },
            &wiring,
        )
        .await
        .unwrap();

        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Backups {
                    action: BackupCommands::List,
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Backups {
                    action: BackupCommands::Ls {
                        device: "Laptop".into(),
                        path: "/".into(),
                        no_sync: false,
                    },
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Backups {
                    action: BackupCommands::Restore {
                        device: "Laptop".into(),
                        remote_path: "/bk.txt".into(),
                        local_path: local_restored.clone(),
                        no_sync: true,
                    },
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&local_restored).unwrap(), b"hello");

        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Trash {
                    action: TrashCommands::List { no_sync: true },
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Trash {
                    action: TrashCommands::Delete {
                        item_type: "file".into(),
                        uuid: "f-1".into(),
                    },
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Trash {
                    action: TrashCommands::Delete {
                        item_type: "folder".into(),
                        uuid: "tr-dir".into(),
                    },
                },
            },
            &wiring,
        )
        .await
        .unwrap();
        assert!(
            dispatch(
                Cli {
                    credentials_file: None,
                    credentials_secret_file: None,
                    totp_secret_file: None,
                    profile: None,
                    data_dir: None,
                    command: Commands::Trash {
                        action: TrashCommands::Delete {
                            item_type: "bad".into(),
                            uuid: "x".into()
                        }
                    }
                },
                &wiring
            )
            .await
            .is_err()
        );
        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Trash {
                    action: TrashCommands::Empty,
                },
            },
            &wiring,
        )
        .await
        .unwrap();

        // MCP command validation path (http without auth fails fast with Config error)
        assert!(
            dispatch(
                Cli {
                    credentials_file: None,
                    credentials_secret_file: None,
                    totp_secret_file: None,
                    profile: None,
                    data_dir: None,
                    command: Commands::Mcp {
                        transport: McpTransportArg::Http,
                        bind: "127.0.0.1:0".into(),
                        auth_token: None,
                        no_auth: false,
                        allowed_hosts: vec![],
                        enable_writing: false,
                        allow_destructive: false,
                        max_read_bytes: 1024,
                        workspace: None,
                        no_sync: true,
                    },
                },
                &wiring
            )
            .await
            .is_err()
        );

        // Login with credentials-file (Format A & Format B with --credentials-secret-file) & Logout
        let cred_json = tmp.path().join("creds.json");
        wiring
            .credentials_file_service
            .create_credentials_file(&cred_json, "cli@example.com", "pw123", "sec")
            .unwrap();
        dispatch(
            Cli {
                credentials_file: Some(cred_json),
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Login {
                    email: None,
                    sso_url: None,
                    tfa: None,
                },
            },
            &wiring,
        )
        .await
        .unwrap();

        let cred_b_json = tmp.path().join("creds_b.json");
        let cred_b_secret = tmp.path().join("creds_b.secret");
        std::fs::write(&cred_b_secret, "sec-b\n").unwrap();
        wiring
            .credentials_file_service
            .create_credentials_file_with_options(
                &cred_b_json,
                "cli@example.com",
                "pw123",
                "sec-b",
                true,
            )
            .unwrap();
        dispatch(
            Cli {
                credentials_file: Some(cred_b_json),
                credentials_secret_file: Some(cred_b_secret),
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Login {
                    email: None,
                    sso_url: None,
                    tfa: None,
                },
            },
            &wiring,
        )
        .await
        .unwrap();

        dispatch(
            Cli {
                credentials_file: None,
                credentials_secret_file: None,
                totp_secret_file: None,
                profile: None,
                data_dir: None,
                command: Commands::Logout,
            },
            &wiring,
        )
        .await
        .unwrap();
        assert!(!paths.credentials_file.exists());
    }
}
