# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in `internxt-drive-headless`, please **do not** open a public issue. Instead, report it privately using **GitHub Security Advisories** (`Security` → `Advisories` → `Report a vulnerability`).

Please include:
- A description of the vulnerability and affected component(s)
- Steps to reproduce or a minimal proof of concept
- Any suggested mitigation or fix

## Security Model & Credential Handling

### Local Session File (`credentials.json`)
- Active session tokens and decrypted mnemonic are stored at `~/.local/share/internxt-drive-headless/credentials.json`.
- Files are written atomically (temporary file created with mode `0600` in the same directory, fsynced, then renamed into place).
- On Unix systems, loading a credential file with group/other permissions (`mode & 0o077 != 0`) emits a warning recommending `chmod 600`.

### `--credentials-file` Security Notes
`--credentials-file` supports three JSON formats:
1. **Format A (`{ "cred_enc": "...", "secret": "..." }`)**: Backward-compatible format. Because the decryption secret is stored alongside the ciphertext in the same file, this is **obfuscation rather than strong encryption at rest** — confidentiality relies on filesystem permissions (`0600`).
2. **Format B (`{ "cred_enc": "..." }`, created via `create-credentials-file --omit-secret`)**: Separates ciphertext from the decryption secret. Supply the secret independently via `--credentials-secret-file <PATH>`, `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET_FILE`, or `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET`.
3. **Format C (`{ "email": "...", "password": "..." }`)**: Plaintext JSON intended **exclusively** for secret-management systems that handle encryption and ephemeral delivery at runtime, such as `systemd-creds encrypt` (`LoadCredentialEncrypted=`) or Docker/Podman Secrets.

### MCP HTTP Transport
- When running `internxt-drive-headless mcp --transport http`, Bearer token authentication (`--auth-token` / `MCP_AUTH_TOKEN`) is **required** unless explicitly disabled with `--no-auth`.
- Always bind to `127.0.0.1` unless placing the server behind a TLS-terminating reverse proxy with strong authentication.
- Write tools (`--enable-writing`) and destructive Trash tools (`--allow-destructive`) are disabled by default.

### Public Protocol Constants
- `DEFAULT_DESKTOP_HEADER` and `DEFAULT_APP_CRYPTO_SECRET` in `crates/drive-api/src/app_config.rs` are public client protocol constants shipped in the open-source `@internxt/cli` package, not private secrets. Both can be overridden via `config.toml` or environment variables.
