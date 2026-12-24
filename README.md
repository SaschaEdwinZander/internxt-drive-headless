# internxt-drive-headless

[![CI](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/ci.yml/badge.svg)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/SaschaEdwinZander/internxt-drive-headless)](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-blue.svg)](LICENSE)

[![Repo CVEs](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-fs-all.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)
[![Container CVEs](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-image-all.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)
<br>
[![Repo CVEs (fixable)](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-fs-fixable.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)
[![Container CVEs (fixable)](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-image-fixable.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)

Headless Rust client for Internxt Drive — featuring a native Linux FUSE mount, detached background daemon mode, full CLI for Drive, Workspaces, Backups, and Trash, and built-in WebDAV and MCP (Model Context Protocol) servers.

> **Disclaimer:** `internxt-drive-headless` is an independent, unofficial open-source project. It is not affiliated with, endorsed by, or officially supported by Internxt. "Internxt" and "Internxt Drive" are trademarks of their respective owners.

---

## Why / Scope & Non-Goals

`internxt-drive-headless` is built specifically for **headless Linux environments**: servers, NAS appliances, containers, automated long-running backups (`rsync`, `restic`, `borg`), and AI assistant integrations via MCP.

**Non-Goals:**
- No graphical desktop UI or tray icon
- No Windows or macOS support (Linux FUSE only)
- No bidirectional desktop sync engine (files are accessed on demand via FUSE or WebDAV, or transferred explicitly via CLI/MCP)

> **Project status:** This is an independent hobby project maintained in spare time on a best-effort basis — responses to issues and PRs may take time, and there is no support SLA. It interacts with Internxt's unofficial client API, which may change upstream at any time. See [SECURITY.md](./SECURITY.md) for security details and [SPEC.md](./SPEC.md) for protocol documentation.

---

## Features

- **Native Linux FUSE Mount (`mount`)** – mounts Internxt Drive directly into the local filesystem (pure-Rust `fuser`, no `libfuse-dev` required at compile time).
- **Foreground or Daemon Mode (`-d` / `--daemon`)** – cleanly detached background process (`setsid`) with readiness check, log file, and PID file.
- **Automatic Token Refresh & Periodic Sync** – refreshes session tokens before expiry and keeps a local SQLite metadata index in sync.
- **Zero-Knowledge Encryption** – end-to-end encryption/decryption compatible with Internxt (`AES-256-CTR`, `AES-256-GCM`, legacy OpenSSL KDFs, BIP39 mnemonic, shard hashes).
- **Flexible `--credentials-file` Mode** – unattended login/re-login supporting embedded-secret JSON (Format A), separated-secret JSON (Format B), and plaintext JSON for `systemd-creds` / Docker Secrets (Format C), with atomic `0600` credential writes.
- **[WebDAV Server](#webdav-server) (`webdav`)** – serves your Drive or one workspace without a FUSE mount, read-only by default.
- **Built-in MCP Server (`mcp`)** – read-only by default, supporting local `stdio` and authenticated `http` transports for AI assistants.
- **Complete CLI** – `ls`, `get`, `put`, `mkdir`, `rm`, `sync`, `status`, `workspaces`, `backups`, `trash`.
- **Virtual Mount Directories** – exposes `Workspaces/`, `Backups/` (read-only), and `.Trash/` alongside your personal Drive root.

---

## Prerequisites

- **Linux** (only `mount` requires FUSE support and `fusermount3` at runtime)
- **For building from source:**
  - Rust toolchain **1.94+** (`cargo`, `rustc`, Rust Edition 2024)
  - C compiler (`gcc` / `cc`, for bundled `sqlite3`)
  - Optional: `strip` and `sha256sum` (used by `assemble.sh` if installed)

---

## Installation & Build

### Option 1: Native `.deb` / `.rpm` / Arch Packages (GitHub Releases)

Download the `.deb`, `.rpm`, or `.pkg.tar.zst` package (and its `.sha256` checksum) from the [GitHub Releases](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases) page. The packaged `x86_64` binary is built on `rockylinux:9` (`glibc 2.34`) for broad distribution compatibility (Debian 12/13, Ubuntu 22.04+, Rocky/RHEL 9+, Fedora, Arch/Manjaro/EndeavourOS) and declares `fuse3` as a package dependency.

**Debian / Ubuntu (`.deb`):**
```bash
sha256sum -c internxt-drive-headless_*.deb.sha256
sudo apt install ./internxt-drive-headless_*.deb
internxt-drive-headless -V
```

**Rocky Linux / RHEL / Fedora (`.rpm`):**
```bash
sha256sum -c internxt-drive-headless-*.rpm.sha256
sudo dnf install ./internxt-drive-headless-*.rpm
internxt-drive-headless -V
```

**Arch Linux / Manjaro / EndeavourOS (`.pkg.tar.zst`):**
```bash
sha256sum -c internxt-drive-headless-*.pkg.tar.zst.sha256
sudo pacman -U ./internxt-drive-headless-*.pkg.tar.zst
internxt-drive-headless -V
```

Package installation automatically:
- installs `/usr/bin/internxt-drive-headless`
- creates the dedicated `internxt` system user (home `/var/lib/internxt-drive-headless`) and default mountpoint `/mnt/internxt`
- installs systemd service units (`/usr/lib/systemd/system/internxt-drive-headless-mount.service`, `internxt-drive-headless-mcp.service`, and `internxt-drive-headless-webdav.service`, left disabled until configured)
- installs configuration files `/etc/internxt-drive-headless/mount.env`, `/etc/internxt-drive-headless/mcp.env`, and `/etc/internxt-drive-headless/webdav.env` (`0640`, `root:internxt`, preserved on upgrades)
- ensures `user_allow_other` is enabled in `/etc/fuse.conf`

### Option 2: AppImage (Distro-Neutral, GitHub Releases)

Download `internxt-drive-headless-<VERSION>-x86_64.AppImage` and its `.sha256` checksum from the [GitHub Releases](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases) page:

```bash
sha256sum -c internxt-drive-headless-*-x86_64.AppImage.sha256
chmod +x internxt-drive-headless-*-x86_64.AppImage
./internxt-drive-headless-*-x86_64.AppImage -V
```

- **Modern FUSE3 runtime**: Built with the AppImage `type2-runtime` (static `libfuse3`), so no legacy `libfuse2` is required on Ubuntu 24.04+, Fedora, or Rocky Linux 9. In environments without FUSE, run with `--appimage-extract-and-run` (note: the `mount` subcommand itself still requires host `fuse3` / `fusermount3`).
- **Portable state (`.AppImage.home` / `.AppImage.config`)**: Creating an empty directory named `<filename>.AppImage.home` (or `.AppImage.config`) next to the AppImage instructs the AppImage runtime to redirect `$HOME` (or `$XDG_CONFIG_HOME`) into that directory — useful for self-contained profiles or removable media.
- **Delta updates (`AppImageUpdate`)**: Every release includes a `.AppImage.zsync` file and embedded `gh-releases-zsync` update metadata, enabling binary delta updates via `appimageupdatetool`, AppImageUpdate, or Gear Lever:
  ```bash
  appimageupdatetool internxt-drive-headless-*-x86_64.AppImage
  ```

> **Note on Sandboxing:** An AppImage is **not** a security sandbox by itself — it executes with your normal user permissions just like the raw binary (`.AppImage.home` only changes `$HOME` for portability). If you want real process/filesystem isolation for CLI or MCP usage, combine it with **Firejail** or **Bubblewrap (`bwrap`)**:
>
> ```bash
> # Example with Firejail (isolated home directory, restricted privileges)
> mkdir -p ~/internxt-sandbox
> firejail --appimage --private="$HOME/internxt-sandbox" --caps.drop=all --nonewprivs \
>   ./internxt-drive-headless-*-x86_64.AppImage list
>
> # Example with Bubblewrap (read-only system, private home & /tmp, no FUSE needed inside sandbox)
> mkdir -p ~/internxt-sandbox
> bwrap --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind-try /lib64 /lib64 --ro-bind /etc /etc \
>   --proc /proc --dev /dev --tmpfs /tmp \
>   --bind "$HOME/internxt-sandbox" "$HOME" \
>   --ro-bind "$PWD/internxt-drive-headless-0.4.0-x86_64.AppImage" /app/internxt.AppImage \
>   --unshare-pid --die-with-parent \
>   /app/internxt.AppImage --appimage-extract-and-run list
> ```
>
> **FUSE `mount` caveat:** Exposing a FUSE mount to the host requires `/dev/fuse`, `fusermount3`, and the host mount namespace, which strict sandboxes intentionally isolate. For isolated FUSE mount operation, prefer the [Container Image](#option-4-container-image-ghcr) (with `rshared` bind mount) or the `.deb`/`.rpm` system services running under the dedicated `internxt` user.

### Option 3: Prebuilt Linux Binary (GitHub Releases)

Download `internxt-drive-headless-linux-x86_64` and `internxt-drive-headless-linux-x86_64.sha256` from the [GitHub Releases](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases) page:

```bash
sha256sum -c internxt-drive-headless-linux-x86_64.sha256
install -m 0755 internxt-drive-headless-linux-x86_64 ~/.local/bin/internxt-drive-headless
internxt-drive-headless -V
```

### Option 4: Container Image (GHCR)

```bash
docker pull ghcr.io/saschaedwinzander/internxt-drive-headless:latest
```

### Option 5: Build from Source & Local Packages

The included [`assemble.sh`](./assemble.sh) script builds an optimized release binary at `./dist/internxt-drive-headless` along with its SHA256 checksum:

```bash
# Build release binary -> ./dist/internxt-drive-headless
./assemble.sh

# Run all unit & integration tests before building
./assemble.sh --test

# Build and install directly into ~/.local/bin
./assemble.sh --test --install
```

Additional `./assemble.sh` options:

| Option | Description |
|---|---|
| `--test` | Runs `cargo test --locked` before the release build |
| `--install` | Copies the binary to `~/.local/bin` (or `--install-dir`) |
| `--out <DIR>` | Custom output directory (default: `./dist`) |
| `--install-dir <DIR>` | Target directory for `--install` (default: `~/.local/bin`) |
| `--no-strip` | Skip stripping debug symbols |

Alternatively, build directly with Cargo:

```bash
cargo build --release --locked
```

To build `.deb`, `.rpm`, Arch Linux (`.pkg.tar.zst`), and `.AppImage` packages locally (using the `rockylinux:9` builder stage and `nfpm` / `appimagetool` via local binaries or `podman`/`docker`):

```bash
# Build binary in container + all package formats (.deb, .rpm, .pkg.tar.zst, .AppImage + .zsync)
./packaging/build-packages.sh --build-in-container

# Or build only specific formats from an existing binary
./packaging/build-packages.sh --formats archlinux,appimage
```

---

## Authentication

### 1. Interactive Login (Default)

```bash
# Email & password (prompts for 2FA code if enabled)
internxt-drive-headless login --email user@example.com

# Interactive prompt (also accepts internxt://login-success?... SSO deep links)
internxt-drive-headless login

# Direct browser SSO deep link (required for OPAQUE/SSO accounts):
# https://drive.internxt.com/login?universalLink=true
internxt-drive-headless login --sso-url "internxt://login-success?..."
```

The active session is stored atomically at `~/.local/share/internxt-drive-headless/credentials.json` with mode `0600`. Logging out removes this file:

```bash
internxt-drive-headless logout
```

---

### 2. Unattended Credentials File Mode (`--credentials-file`)

For headless servers, scripts, containers, or systemd units, pass the global `--credentials-file <PATH>` flag. When no valid session exists (or when a stored token expires), `internxt-drive-headless` authenticates automatically using the file.

> **Security classification:** In **Format A** (`cred_enc` + embedded `secret` in the same JSON file), the encryption key sits next to the ciphertext. Treat Format A as **obfuscation**, not encryption at rest — its actual protection comes from strict `0600` filesystem permissions. For real secret separation on production hosts, use **Format B** (separate secret file/env) or **Format C** with `systemd-creds encrypt` / Docker Secrets.

#### Supported JSON Formats

1. **Format A (Backward-compatible, embedded secret):**
   ```json
   {
     "cred_enc": "<Base64(AES(Base64(AES(\"username:password\", secret)), secret))>",
     "secret": "<Base64(plain_secret)>"
   }
   ```
   Supports both modern OpenSSL (`-pbkdf2`, PBKDF2-HMAC-SHA256, 10,000 iterations) and legacy OpenSSL (`-md md5`, `EVP_BytesToKey`). Colons inside passwords are preserved (`split_once(':')`).

2. **Format B (Separated secret — recommended for file + secret split):**
   ```json
   {
     "cred_enc": "<Base64(AES(Base64(AES(\"username:password\", secret)), secret))>"
   }
   ```
   When `secret` is omitted (or `null`), the plaintext decryption secret is resolved in this order:
   1. CLI flag `--credentials-secret-file <PATH>` (UTF-8 file content, trimmed)
   2. Environment variable `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET_FILE` (path to secret file)
   3. Environment variable `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET` (plaintext secret)

3. **Format C (Plaintext JSON — for `systemd-creds encrypt` / Docker Secrets):**
   ```json
   {
     "email": "user@example.com",
     "password": "your-password"
   }
   ```
   Intended **only** when stored encrypted by an external secret manager and injected ephemerally at runtime (e.g., `LoadCredentialEncrypted=` or `/run/secrets/...`).

#### Creating a Credentials File

```bash
# Format A (default, embedded secret, mode 0600)
internxt-drive-headless create-credentials-file ~/.config/internxt-drive-headless/creds.json

# Format B (omit secret from JSON; provide secret separately at runtime)
internxt-drive-headless create-credentials-file --omit-secret ~/.config/internxt-drive-headless/creds.json
```

Or via `openssl` in the terminal (Format A):

```bash
SECRET="my-secret-passphrase"
CRED_ENC=$(printf '%s' 'user@example.com:MyPassword' \
  | openssl enc -aes-256-cbc -pbkdf2 -salt -pass pass:"$SECRET" -base64 -A \
  | openssl enc -aes-256-cbc -pbkdf2 -salt -pass pass:"$SECRET" -base64 -A)
SECRET_B64=$(printf '%s' "$SECRET" | base64 -w0)

printf '{\n  "cred_enc": "%s",\n  "secret": "%s"\n}\n' "$CRED_ENC" "$SECRET_B64" \
  > ~/.config/internxt-drive-headless/creds.json
chmod 600 ~/.config/internxt-drive-headless/creds.json
```

#### Secure Separation Examples

**Example 1: Format B with separate secret file**
```bash
printf '%s' 'my-secret-passphrase' > /run/secrets/internxt.secret
chmod 600 /run/secrets/internxt.secret

internxt-drive-headless \
  --credentials-file ~/.config/internxt-drive-headless/creds.json \
  --credentials-secret-file /run/secrets/internxt.secret \
  mount --daemon ~/Internxt
```

**Example 2: Format C with `systemd-creds encrypt`**
```bash
# Encrypt plaintext Format C JSON to host TPM/host-key bound credential
printf '{"email":"user@example.com","password":"MyPassword"}\n' \
  | sudo systemd-creds encrypt --name=internxt-creds - /etc/credstore.encrypted/internxt-creds.cred

# In your systemd unit [Service] section:
# LoadCredentialEncrypted=internxt-creds:/etc/credstore.encrypted/internxt-creds.cred
# ExecStart=/usr/local/bin/internxt-drive-headless --credentials-file %d/internxt-creds mount /mnt/internxt
```

#### Usage with `--credentials-file`

```bash
# Daemon mount with automatic login
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json mount --daemon ~/Internxt

# Any other command works directly as well
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json status
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json ls /

# Explicit login (if the account requires 2FA)
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json login --tfa 123456

# Unattended 2FA via RFC 6238 TOTP (Base32 secret or otpauth:// URI)
internxt-drive-headless create-credentials-file --totp-secret BASE32_SECRET ~/.config/internxt-drive-headless/creds.json
# Or supply a separate secret file / env var (takes precedence over embedded 'totp_secret'):
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json \
  --totp-secret-file /etc/internxt-drive-headless/totp.secret status
```

TOTP resolution order when 2FA is required: `--tfa` -> `--totp-secret-file` -> `INTERNXT_DRIVE_HEADLESS_TOTP_SECRET_FILE` -> `INTERNXT_DRIVE_HEADLESS_TOTP_SECRET` -> `totp_secret` in the credentials JSON file (Formats A, B, and C).

#### Multi-Account Isolation (`--profile` / `--data-dir`)

To run multiple independent Internxt accounts on the same host (including separate `credentials.json`, `drive.db`, `config.toml`, caches, and locks), use one of the global flags:

```bash
# Named profile under XDG config/data/cache `profiles/<NAME>` (env: INTERNXT_DRIVE_HEADLESS_PROFILE)
internxt-drive-headless --profile work status

# Explicit state directory (env: INTERNXT_DRIVE_HEADLESS_DATA_DIR; cache stored in <PATH>/cache)
internxt-drive-headless --data-dir /srv/internxt/work status
```

> **Note:** Accounts using pure OPAQUE/browser SSO cannot use password-based `--credentials-file` for initial login; use `login --sso-url` instead.

---

## FUSE Mount & Daemon Mode

### Foreground vs. Daemon

- **Without `--daemon`**: The FUSE mount runs **in the foreground** (keeping the filesystem active, running periodic syncs and token refreshes) until `Ctrl+C` (`SIGINT`), `SIGTERM`, or manual unmount.
- **With `-d` / `--daemon`**: Spawns a detached background process (`setsid`), waits until the FUSE filesystem is ready, prints PID, log, and PID file paths, and returns immediately.

```bash
# Foreground mount
internxt-drive-headless mount ~/Internxt

# Background daemon mount
internxt-drive-headless mount -d ~/Internxt

# Custom log/PID paths with credentials file
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json mount \
  --daemon \
  --log-file ~/.local/share/internxt-drive-headless/mount.log \
  --pid-file ~/.local/share/internxt-drive-headless/mount.pid \
  ~/Internxt
```

### Mount Options

| Flag | Description |
|---|---|
| `-d`, `--daemon` | Run FUSE mount as a background daemon |
| `--log-file <PATH>` | Log file in daemon mode (default: `~/.local/share/internxt-drive-headless/mount.log`) |
| `--pid-file <PATH>` | PID file in daemon mode (default: `~/.local/share/internxt-drive-headless/mount.pid`) |
| `--workspace <ID\|NAME>` | Mount only a specific Workspace instead of the full Drive |
| `--allow-other` | Allow access by other system users (requires `user_allow_other` in `/etc/fuse.conf`) |
| `--auto-unmount` | Automatically unmount when the process exits |
| `--no-backups` | Hide the virtual `Backups/` directory |
| `--staging-dir <PATH>` | Override local upload staging directory (default: `~/.cache/internxt-drive-headless/tmp`) |
| `--staging-max-bytes <BYTES>` | Max concurrent upload staging bytes with automatic backpressure (`0` = unlimited) |
| `--upload-concurrency <N>` | Max concurrent file uploads (default: `3`; `1` for conservative long-running backups) |
| `--upload-max-retries <N>` | Max retries for transient API/Bridge errors (`408`/`429`/`5xx`/timeouts, default: `5`) |
| `--upload-retry-backoff-ms <MS>` | Initial exponential retry backoff in milliseconds (default: `1000`) |
| `--upload-timeout-secs <SECS>` | Per-request upload/download timeout in seconds (default: `600`) |
| `--sync-on-close[=BOOL]` | Commit uploads synchronously on FUSE `flush`/`close` (default: `true`; `--sync-on-close=false` defers to `release`) |
| `--ignore-metadata-errors` | Ignore unsupported/failing metadata operations (`xattr`, `chmod`, `chown`, `mtime`) instead of returning errors |
| `--fuse-debug-io` | Log FUSE I/O lifecycle (`open`, `create`, `flush`, `release`, `rename`, `unlink`) at `info` level |

### Recommendation for Large & Long-Running Backups (`rsync`)

```bash
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json mount \
  --staging-dir /var/tmp/internxt-drive-headless-staging \
  --staging-max-bytes 10737418240 \
  --upload-concurrency 1 \
  --upload-max-retries 8 \
  --upload-timeout-secs 600 \
  --sync-on-close=true \
  --ignore-metadata-errors \
  ~/Internxt
```

All errors mapped to `EIO` are logged structurally at default `RUST_LOG=info` (including operation, path/inode, scope, UUID, session ID, and root cause). Add `--fuse-debug-io` (or `RUST_LOG=info,internxt_drive_headless::fuse::io=debug`) for full file-lifecycle tracing.

### Unmounting

```bash
# Clean unmount via fusermount3
fusermount3 -u ~/Internxt

# Or stop the daemon via its PID file (unmounts automatically and removes the PID file)
kill "$(cat ~/.local/share/internxt-drive-headless/mount.pid)"
```

---

## WebDAV Server

After [signing in](#authentication), run `internxt-drive-headless webdav` to serve your personal Drive at `http://127.0.0.1:3005/`. By default, **any local user can read your files**. To require HTTP Basic authentication, choose a separate WebDAV password, store it in a file readable only by you (`0600`), and start the server with:

```bash
internxt-drive-headless webdav --username drive \
  --password-file ~/.config/internxt-drive-headless/webdav-password
```

Connect your WebDAV client to the URL above or list the root directory from another terminal (curl prompts for the WebDAV password):

```bash
curl --user drive -X PROPFIND -H 'Depth: 1' http://127.0.0.1:3005/
```

- `--workspace <ID|NAME>` serves one workspace instead of your personal Drive.
- `--enable-writing` (`WEBDAV_ENABLE_WRITING=true`) allows uploads, overwrites and other changes. Deleting an item moves it to Trash.
- `--bind` (`WEBDAV_BIND`) sets the listening address and port. Outside loopback, supply both `--username` (`WEBDAV_USERNAME`) and a password. `--password-file` (`WEBDAV_PASSWORD_FILE`) takes precedence over `WEBDAV_PASSWORD`.

**Remote access:** Basic authentication does not encrypt traffic. Use a TLS reverse proxy and prevent direct access to the HTTP listener. Use `--no-auth` (`WEBDAV_NO_AUTH=true`) only if a trusted proxy authenticates clients, and omit all WebDAV credentials in that case.

---

## MCP Server

`internxt-drive-headless mcp` exposes your Internxt Drive to AI assistants via the Model Context Protocol. It is **read-only by default** (`--enable-writing` enables write tools; `--allow-destructive` additionally enables permanent Trash deletion).

### Local Usage (`stdio`)

Add to your Claude Desktop, Cursor, or IDE MCP configuration:

```json
{
  "mcpServers": {
    "internxt-drive": {
      "command": "/usr/local/bin/internxt-drive-headless",
      "args": [
        "--credentials-file",
        "/home/youruser/.config/internxt-drive-headless/creds.json",
        "mcp",
        "--transport",
        "stdio"
      ]
    }
  }
}
```

### Server & Docker Usage (`http`)

For remote or containerized setups, use `--transport http` with Bearer token authentication and bind to `127.0.0.1` (place behind a TLS reverse proxy if accessed over a network):

```bash
internxt-drive-headless \
  --credentials-file ~/.config/internxt-drive-headless/creds.json \
  mcp \
  --transport http \
  --bind 127.0.0.1:8080 \
  --auth-token "replace-with-strong-random-token"
```

With Docker / Podman Compose (profile `mcp`), set `MCP_AUTH_TOKEN` in `.env` and start:

```bash
podman compose --profile mcp up -d internxt-drive-mcp
```

By default, `docker-compose.yml` runs `internxt-drive-mcp` with `MCP_TRANSPORT=http`, binds only to `127.0.0.1:${MCP_PORT:-8080}`, drops all Linux capabilities (`cap_drop: [ALL]`), and enables `no-new-privileges:true`.

---

## CLI Quick Reference

Unlike `mount`, `webdav` and `mcp`, the commands below sync metadata as needed, execute the action and exit.

```bash
# Account status & storage usage
internxt-drive-headless status

# Sync metadata into local SQLite index
internxt-drive-headless sync
internxt-drive-headless sync --backups

# List directory contents (--no-sync uses local cache only)
internxt-drive-headless ls /
internxt-drive-headless ls /Documents --no-sync

# Download / upload a file
internxt-drive-headless get /Documents/report.pdf ./report.pdf
internxt-drive-headless put ./notes.txt /Documents/notes.txt

# Create a directory / move an item to Trash
internxt-drive-headless mkdir /Documents/New
internxt-drive-headless rm /Documents/old.txt

# Workspaces
internxt-drive-headless workspaces list
internxt-drive-headless workspaces sync <WORKSPACE_ID>

# Backups
internxt-drive-headless backups list
internxt-drive-headless backups ls <DEVICE> /
internxt-drive-headless backups restore <DEVICE> /path ./dest

# Trash
internxt-drive-headless trash list
internxt-drive-headless trash delete <file|folder> <UUID>
internxt-drive-headless trash empty
```

---

## Paths, Configuration & Environment Variables

`internxt-drive-headless` follows standard XDG directories (namespace `com.internxt.internxt-drive-headless`):

| Purpose | Default Path |
|---|---|
| Configuration | `~/.config/internxt-drive-headless/config.toml` |
| Stored session | `~/.local/share/internxt-drive-headless/credentials.json` |
| Local metadata index | `~/.local/share/internxt-drive-headless/drive.db` |
| Daemon log & PID (default) | `~/.local/share/internxt-drive-headless/mount.log`, `mount.pid` |
| Block read cache | `~/.cache/internxt-drive-headless/blocks` |
| Temporary upload staging | `~/.cache/internxt-drive-headless/tmp` |

### `config.toml` Example (Defaults)

A default `config.toml` is created automatically on first run:

```toml
drive_url = "https://gateway.internxt.com/drive"
bridge_url = "https://gateway.internxt.com/network"
client_name = "drive-desktop-linux"
client_version = "2.7.1"
block_size = 4194304              # 4 MiB
prefetch_blocks = 2
cache_max_bytes = 2147483648      # 2 GiB
sync_interval_secs = 60
upload_concurrency = 3
# upload_staging_dir = "/var/tmp/internxt-staging"
upload_staging_max_bytes = 0      # 0 = unlimited
upload_max_retries = 5
upload_retry_backoff_ms = 1000
upload_timeout_secs = 600
sync_on_close = true
ignore_metadata_errors = false
fuse_debug_io = false
```

### Environment Variables

- `RUST_LOG` (default: `info`, e.g., `RUST_LOG=debug` or `RUST_LOG=info,internxt_drive_headless::fuse::io=debug`)
- `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET_FILE`, `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET` (external secret for Format B credentials files)
- `NEW_DRIVE_URL`, `BRIDGE_URL`, `INTERNXT_DESKTOP_HEADER_KEY`, `APP_CRYPTO_SECRET` / `CRYPTO_KEY`, `NEW_CRYPTO_KEY`
- [WebDAV](#webdav-server): `WEBDAV_BIND`, `WEBDAV_USERNAME`, `WEBDAV_PASSWORD_FILE`, `WEBDAV_PASSWORD`, `WEBDAV_NO_AUTH`, `WEBDAV_ENABLE_WRITING`
- `MCP_TRANSPORT`, `MCP_BIND`, `MCP_AUTH_TOKEN`, `MCP_NO_AUTH`, `MCP_ALLOWED_HOSTS`, `MCP_ENABLE_WRITING`, `MCP_ALLOW_DESTRUCTIVE`, `MCP_MAX_READ_BYTES`, `MCP_NO_SYNC`, `WORKSPACE`

---

## Systemd Service

The [`systemd/`](./systemd) directory provides units for manual/source installations. The `.deb`/`.rpm` packages install system services for FUSE and MCP only.

- [`systemd/internxt-drive-headless-mount.service`](./systemd/internxt-drive-headless-mount.service) – Mount user service (`systemctl --user`, recommended for manual installs)
- [`systemd/internxt-drive-headless-mount@.service`](./systemd/internxt-drive-headless-mount@.service) – Mount system-wide template unit (`systemctl enable --now internxt-drive-headless-mount@<user>.service`)
- [`systemd/mount.env.example`](./systemd/mount.env.example) – Optional mount environment config (`MOUNTPOINT`, `GLOBAL_ARGS`, `MOUNT_ARGS`, `RUST_LOG`)
- [`systemd/internxt-drive-headless-webdav.service`](./systemd/internxt-drive-headless-webdav.service) – WebDAV user service (`systemctl --user`)
- [`systemd/webdav.env.example`](./systemd/webdav.env.example) – WebDAV user service settings (`webdav.env`)
- [`systemd/internxt-drive-headless-mcp.service`](./systemd/internxt-drive-headless-mcp.service) – HTTP MCP server user service (`systemctl --user`)
- [`systemd/internxt-drive-headless-mcp@.service`](./systemd/internxt-drive-headless-mcp@.service) – HTTP MCP server system-wide template unit (`systemctl enable --now internxt-drive-headless-mcp@<user>.service`)
- [`systemd/mcp.env.example`](./systemd/mcp.env.example) – MCP environment config (`MCP_AUTH_TOKEN`, `MCP_BIND`, `MCP_ALLOWED_HOSTS`, `MCP_ENABLE_WRITING`, `MCP_ALLOW_DESTRUCTIVE`, `MCP_MAX_READ_BYTES`, `MCP_NO_SYNC`, `WORKSPACE`, `GLOBAL_ARGS`, `MCP_ARGS`, `RUST_LOG`)

> **Note on `--daemon` vs. `systemd`:** The units intentionally use `Type=simple` **without** `--daemon` so systemd supervises the foreground process directly, restarts it on failure (`Restart=on-failure`), and captures logs in `journalctl`.

### Packaged System Services (`.deb` / `.rpm` with `User=internxt`)

When installed via `.deb` or `.rpm`, two fixed system units are installed under `/usr/lib/systemd/system/` running as the dedicated `internxt` system user (`HOME=/var/lib/internxt-drive-headless`):
- `internxt-drive-headless-mount.service` (configured via `/etc/internxt-drive-headless/mount.env`, default mountpoint `/mnt/internxt`)
- `internxt-drive-headless-mcp.service` (configured via `/etc/internxt-drive-headless/mcp.env`, default bind `127.0.0.1:8080`)

```bash
# 1. Create credentials for the internxt user (or place creds.json in /etc/internxt-drive-headless/ with 0640 root:internxt)
sudo -u internxt HOME=/var/lib/internxt-drive-headless internxt-drive-headless login

# 2. Configure mount.env and/or mcp.env (set MCP_AUTH_TOKEN in mcp.env before starting MCP)
sudo "$EDITOR" /etc/internxt-drive-headless/mount.env
sudo "$EDITOR" /etc/internxt-drive-headless/mcp.env

# 3. Enable and start the desired service(s)
sudo systemctl enable --now internxt-drive-headless-mount.service
sudo systemctl enable --now internxt-drive-headless-mcp.service

# Inspect status and logs
sudo systemctl status internxt-drive-headless-mount.service internxt-drive-headless-mcp.service
sudo journalctl -u internxt-drive-headless-mount.service -u internxt-drive-headless-mcp.service -f
```

### User Services Setup (Manual / Source Install)

```bash
# 1. Install binary to ~/.local/bin
./assemble.sh --install

# 2. Install unit files and environment configs
mkdir -p ~/.config/systemd/user ~/.config/internxt-drive-headless ~/Internxt
cp systemd/internxt-drive-headless-mount.service systemd/internxt-drive-headless-mcp.service ~/.config/systemd/user/
cp systemd/mount.env.example ~/.config/internxt-drive-headless/mount.env
cp systemd/mcp.env.example ~/.config/internxt-drive-headless/mcp.env
chmod 0600 ~/.config/internxt-drive-headless/mcp.env
# Set MCP_AUTH_TOKEN in ~/.config/internxt-drive-headless/mcp.env if enabling the MCP service

# 3. Enable and start
systemctl --user daemon-reload
systemctl --user enable --now internxt-drive-headless-mount.service
systemctl --user enable --now internxt-drive-headless-mcp.service

# Optional for headless servers: keep running without active login session
sudo loginctl enable-linger "$USER"

# Inspect status and logs
systemctl --user status internxt-drive-headless-mount.service internxt-drive-headless-mcp.service
journalctl --user -u internxt-drive-headless-mount.service -u internxt-drive-headless-mcp.service -f
```

### WebDAV User Service (Manual / Source Install)

Install the binary in `~/.local/bin` and sign in as the service user, or set `GLOBAL_ARGS` in `webdav.env` to use an Internxt credentials file. For Basic authentication, uncomment both WebDAV credential settings and enter the absolute path to your [WebDAV password file](#webdav-server).

```bash
install -Dm644 systemd/internxt-drive-headless-webdav.service ~/.config/systemd/user/internxt-drive-headless-webdav.service
install -Dm600 systemd/webdav.env.example ~/.config/internxt-drive-headless/webdav.env
"$EDITOR" ~/.config/internxt-drive-headless/webdav.env
systemctl --user daemon-reload
systemctl --user enable --now internxt-drive-headless-webdav.service
journalctl --user -u internxt-drive-headless-webdav.service -f
```

### System-Wide Template Services (Manual Install Without Linger)

```bash
sudo install -m 0755 ./dist/internxt-drive-headless /usr/local/bin/internxt-drive-headless
sudo cp systemd/internxt-drive-headless-mount@.service systemd/internxt-drive-headless-mcp@.service /etc/systemd/system/
sudo mkdir -p /etc/internxt-drive-headless
sudo cp systemd/mount.env.example "/etc/internxt-drive-headless/${USER}.env"
sudo cp systemd/mcp.env.example "/etc/internxt-drive-headless/mcp-${USER}.env"
sudo chmod 0600 "/etc/internxt-drive-headless/mcp-${USER}.env"
sudo systemctl daemon-reload
sudo systemctl enable --now "internxt-drive-headless-mount@${USER}.service"
sudo systemctl enable --now "internxt-drive-headless-mcp@${USER}.service"
```

---

## Container & Podman / Docker Compose

Compose files are split into runtime and local build:

- [`docker-compose.yml`](./docker-compose.yml) – FUSE mount (`internxt-drive-headless`), WebDAV (`internxt-drive-webdav`, profile `webdav`) and HTTP MCP (`internxt-drive-mcp`, profile `mcp`)
- [`docker-compose.build.yml`](./docker-compose.build.yml) – local image build from [`Dockerfile`](./Dockerfile)
- [`.env.example`](./.env.example) / [`.env.build.example`](./.env.build.example) – environment templates

### WebDAV Configuration

Copy the appropriate environment template below to `.env` and restrict it to mode `0600`. Set `INTERNXT_CREDS_FILE` to the Internxt credentials file. For WebDAV, configure these additional settings in `.env`:

| Variable | Description |
|---|---|
| `WEBDAV_PASSWORD` | **Required for WebDAV.** Choose a strong password separate from your Internxt password. |
| `WEBDAV_USERNAME` | Basic authentication username (default: `drive`). |
| `WEBDAV_PORT` | Host port on loopback (default: `3005`, URL `http://127.0.0.1:3005/`). |
| `WEBDAV_ENABLE_WRITING` | Defaults to `false`. Set to `true` to allow changes, including moves to Trash. |

The WebDAV container runs as UID `10001`. Grant that UID read access to the imported `INTERNXT_CREDS_FILE` without making it world-readable. **Upgrading an existing data volume?** Start the updated `internxt-drive-headless` mount service once to migrate it before starting WebDAV. Alternatively, stop all containers using the volume and recursively assign the volume and its contents to UID/GID `10001:10001`.

### Option A: Pull Prebuilt Image from GHCR

```bash
cp .env.example .env
chmod 0600 .env
# Edit .env first. Set INTERNXT_MOUNTPOINT if using FUSE. Choose one:
# FUSE only
docker compose up -d internxt-drive-headless
# WebDAV only (no FUSE device or mount required)
docker compose --profile webdav up -d internxt-drive-webdav
# Both
docker compose --profile webdav up -d internxt-drive-headless internxt-drive-webdav
# Optional: also start the HTTP MCP server (requires MCP_AUTH_TOKEN in .env)
docker compose --profile mcp up -d internxt-drive-mcp
```

### Option B: Build and Start Locally

```bash
cp .env.build.example .env
chmod 0600 .env
# Edit .env as above, then build and start the desired service(s):
podman compose -f docker-compose.yml -f docker-compose.build.yml up -d --build internxt-drive-headless
podman compose -f docker-compose.yml -f docker-compose.build.yml --profile webdav up -d --build internxt-drive-webdav
```

---

## Troubleshooting

1. **`--allow-other` fails with `fusermount3: option allow_other only allowed if 'user_allow_other' is set in /etc/fuse.conf`**
   Uncomment or add `user_allow_other` in `/etc/fuse.conf` on the host (requires root).

2. **`Transport endpoint is not connected` on the mountpoint**
   This happens if the FUSE process exited abnormally without unmounting cleanly. Detach the stale mount before remounting:
   ```bash
   fusermount3 -uz ~/Internxt
   ```

3. **Cloudflare WAF block or OPAQUE/SSO account errors during password login**
   Internxt accounts using OPAQUE/SSO (or requests challenged by Cloudflare WAF on password login) cannot authenticate via `--credentials-file` or email/password. Sign in in your browser at `https://drive.internxt.com/login?universalLink=true` and pass the callback URL to:
   ```bash
   internxt-drive-headless login --sso-url "internxt://login-success?..."
   ```

---

## Development & Tests

`cargo test --locked -p drive-webdav-impl` also exercises `rclone lsd`, `copy` and `sync` from an isolated local WebDAV server when rclone is installed. For a real Linux FUSE mount against a simulated Drive backend, run `cargo build --locked && python3 tests/adapter_smoke.py`. This requires `/dev/fuse` and `fusermount3`. It checks WebDAV restart, periodic sync takeover and account isolation without using your account.

See [CONTRIBUTING.md](./CONTRIBUTING.md), [SPEC.md](./SPEC.md), and [SECURITY.md](./SECURITY.md).

> **Transparency note (AI-assisted development):** Architecture, specification, and code review are human-directed; a large portion of the Rust implementation was generated with agentic coding tools and verified through automated tests, strict `clippy` checks, and real-world usage.

```bash
# Formatting check
cargo fmt --all -- --check

# Strict Clippy linting
cargo clippy --all-targets --locked -- -D warnings

# Unit & mock integration tests
cargo test --locked

# Full test + release build via assemble.sh
./assemble.sh --test
```

---

## Acknowledgements / Credits

This independent Rust implementation is oriented around the protocol and client behavior of the official open-source Internxt Linux desktop client, [`internxt/drive-desktop-linux`](https://github.com/internxt/drive-desktop-linux). Thanks to the Internxt team for publishing it as open source.

---

## License

Licensed under the **GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)**. See [LICENSE](./LICENSE) for the full text.

