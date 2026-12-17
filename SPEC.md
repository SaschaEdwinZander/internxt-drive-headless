# `internxt-drive-headless` – Protocol & Architecture Specification

This specification documents the Internxt Desktop protocol (verified against the official Internxt Desktop Linux client [`internxt/drive-desktop-linux`](https://github.com/internxt/drive-desktop-linux), `@internxt/sdk@1.17.4`, `@internxt/inxt-js@3.3.1`, `@internxt/lib@1.5.2`, and `@internxt/cli@1.6.11`) as well as the architecture of the native Rust client `internxt-drive-headless`.

---

## 1. Endpoints & Required Headers

Default configuration (overridable via config file or environment variables):

| Variable | Default Value | Description |
|---|---|---|
| `NEW_DRIVE_URL` | `https://gateway.internxt.com/drive` | Drive server REST API |
| `BRIDGE_URL` | `https://gateway.internxt.com/network` | Internxt Network / Bridge API |
| `INTERNXT_DESKTOP_HEADER_KEY` | *(configurable; default from `@internxt/cli`)* | Value for `x-internxt-desktop-header` |
| `APP_CRYPTO_SECRET` | *(configurable; default from `@internxt/cli`)* | Legacy OpenSSL secret for `/auth/login` (`sKey`) & `passwordHash` |
| `CLIENT_NAME` | `drive-desktop-linux` | Value for `internxt-client` header |
| `CLIENT_VERSION` | Package version (e.g. `2.7.1`) | Value for `internxt-version` header |

### HTTP Headers for Drive Server API

```text
content-type: application/json; charset=utf-8
internxt-client: drive-desktop-linux
internxt-version: <version>
x-internxt-desktop-header: <INTERNXT_DESKTOP_HEADER_KEY>
Authorization: Bearer <newToken>          # for authenticated requests
x-internxt-workspace: <tokenHeader>       # optional for workspace requests
```

### HTTP Headers & Auth for Bridge API (`BRIDGE_URL`)

- **Basic Auth**:
  - `username` = `user.bridgeUser` (or `workspace.credentials.networkUser`)
  - `password` = `hex(sha256(user.userId))` (or `hex(sha256(workspace.credentials.networkPass))`)
- Same client headers (`internxt-client`, `internxt-version`, `x-internxt-desktop-header`).

---

## 2. Authentication & Token Refresh

### 2.1 Method A: Email/Password (+ 2FA) in Terminal

1. **Security Details**: `POST {NEW_DRIVE_URL}/auth/login` with `{ "email": "<email>" }`
   - Response: `{ hasKeys, sKey, tfa, hasKyberKeys, hasEccKeys, useOpaqueLogin? }`
2. **Derive Password Hash** (standard desktop flow):
   - `sKey` is hex-encoded OpenSSL-salted AES-256-CBC: `"Salted__" || salt[8] || ciphertext`.
   - Key derivation from `(APP_CRYPTO_SECRET, salt)` via 3-round MD5 (`EVP_BytesToKey` without iteration count):
     - `d0 = md5(secret || salt)`
     - `d1 = md5(d0 || secret || salt)`
     - `d2 = md5(d1 || secret || salt)`
     - `key = d0 || d1` (32 bytes), `iv = d2` (16 bytes).
   - Decrypts `sKey` -> `salt_hex` (UTF-8).
   - `hash = hex(PBKDF2-HMAC-SHA1(password, bytes_from_hex(salt_hex), 10000, 32))`.
   - `encrypted_password_hash` = OpenSSL-salted AES-256-CBC encryption of `hash` (UTF-8) with `(APP_CRYPTO_SECRET, random_salt_8)` as a hex string.
3. **Login Access**: `POST {NEW_DRIVE_URL}/auth/login/access`
   - Body: `{ "email": "<email>", "password": "<encrypted_password_hash>", "tfa": "<optional_6_digits>" }`
   - Response: `{ user, token, newToken, userTeam }`.
   - `user.mnemonic` is decrypted via OpenSSL-salted AES-256-CBC using the user's **plaintext password** -> BIP39 mnemonic (24 words). Validated via `bip39`.

### 2.2 Method B: Browser SSO Deep Link Import

For accounts using SSO/OPAQUE login or when authenticating on a machine with a browser:
- User opens `https://drive.internxt.com/login?universalLink=true` and copies the callback URL:
  `internxt://login-success?mnemonic=<base64>&newToken=<base64>&privateKey=<base64>`
- `mnemonic`, `newToken`, and `privateKey` are UTF-8 Base64-decoded, and the mnemonic is validated against BIP39.
- Then call `GET {NEW_DRIVE_URL}/users/refresh` with `Authorization: Bearer <newToken>` to obtain the full `UserResponseDto` (`userId`, `bridgeUser`, `bucket`, `backupsBucket`, `rootFolderId`, `uuid`) plus a refreshed `newToken`.

### 2.3 Automatic Token Refresh

- Decode the JWT payload (`exp`, optional `iat`).
- Refresh threshold matching `@internxt/lib`:
  - If `iat` is present: `threshold = (exp - iat) / 2`
  - Otherwise: `threshold = 6 * 3600` seconds.
  - Refresh time: `exp - threshold`.
- Call `GET {NEW_DRIVE_URL}/users/refresh` -> persistently updates `newToken` and user metadata.

---

## 3. Cryptography (Files & Keys)

### 3.1 File Encryption (`03-aes` / `AES-256-CTR`)

- `index`: 32 random bytes (64 hex characters).
- `iv`: `index[0..16]` (first 16 bytes).
- `key`: deterministic derivation via `SHA-512`:
  1. `seed = bip39_to_seed(mnemonic, "")` (64 bytes).
  2. `bucket_key = sha512(seed || hex_decode(bucket_id))` (64 bytes).
  3. `file_key = sha512(bucket_key[0..32] || index)[0..32]` (32 bytes for AES-256).
- **Seekable Decryption (`decrypt_at_offset`)**:
  - Block size = 16 bytes.
  - For byte offset `pos`:
    - `partial = pos % 16`
    - `block_num = pos / 16`
    - `offset_iv = (u128::from_be_bytes(iv) + block_num as u128).to_be_bytes()`
    - Initialize `AES-256-CTR(key, offset_iv)`, discard `partial` zero bytes, then decrypt ciphertext.

### 3.2 Shard Hash

- `HashStream` over the **encrypted** byte stream:
  `shard_hash = hex(ripemd160(sha256(ciphertext)))`.

### 3.3 Private-Key / Legacy Decryption (`@internxt/lib`)

- `PBKDF2-HMAC-SHA512(password, salt[64], 2145, 32)` + `AES-256-GCM(key, iv[16], tag[16], ciphertext)` over `base64(salt[64] || iv[16] || tag[16] || ciphertext)`.

---

## 4. Bridge Data Path (`BRIDGE_URL`)

### 4.1 Download

1. `GET {BRIDGE_URL}/buckets/{bucketId}/files/{fileId}/info` with header `x-api-version: 2` and Bridge Basic Auth.
   - Returns `{ bucket, index, size, version, shards: [{ index, size, hash, url }] }`.
   - If `version == 1` (legacy without `shards` in `/info`): fallback `GET {BRIDGE_URL}/buckets/{bucketId}/files/{fileId}?limit=3&skip=...` returns `Mirror[]` with `url`.
2. Sort shards by `index` (`!parity`).
3. For byte-range requests (single shard): `GET <shard.url>` with `Range: bytes=<start>-<end>` -> `decrypt_at_offset`.

### 4.2 Upload

- For `fileSize == 0`: **no** Bridge upload; `POST /files` without `fileId`.
- For `0 < fileSize <= 100 MiB`: single-part (`parts = 1`):
  1. Generate `index` (32 random bytes) and `key`/`iv`.
  2. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/start?multiparts=1` with `{ "uploads": [{ "index": 0, "size": fileSize }] }`.
     - Response: `{ "uploads": [{ "index": 0, "uuid": "...", "url": "..." }] }`.
  3. Encrypt plaintext with `AES-256-CTR(key, iv)`, compute `ripemd160(sha256(ciphertext))`, upload via `PUT <url>` (`Content-Type: application/octet-stream`, `Content-Length: fileSize`).
  4. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/finish` with `{ "index": "<hex64>", "shards": [{ "hash": "<hex40>", "uuid": "<uuid>" }] }`.
     - Response: `{ "id": "<fileId>", ... }`.
- For `fileSize > 100 MiB`: multipart (`part_size = 15 MiB`, `parts = ceil(fileSize / part_size)`):
  1. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/start?multiparts={parts}` -> `{ uploads: [{ uuid, urls: [...], UploadId }] }`.
  2. Upload ciphertext in 15 MiB chunks in parallel via `PUT <urls[i]>`, collecting each `ETag` header while computing the overall `ripemd160(sha256(ciphertext))`.
  3. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/finish` with `{ "index": "<hex64>", "shards": [{ "hash": "<hex40>", "uuid": "<uuid>", "UploadId": "...", "parts": [{ "PartNumber": 1, "ETag": "..." }, ...] }] }`.

---

## 5. Drive Server Metadata & Sync API (`NEW_DRIVE_URL`)

- **Rate Limiting**: Retry HTTP `429` honoring `Retry-After` up to 5 times with backoff.
- **Sync**:
  - `GET /folders/sync?limit=500&updatedAt=...&cursor=...` -> `{ folders: FolderSyncDto[], nextCursor }`
  - `GET /files/sync?limit=500&updatedAt=...&cursor=...` -> `{ files: FileSyncDto[], nextCursor }`
  - Checkpoint: `max(updatedAt)` from local SQLite minus a 6-hour safety window.
- **File & Folder Mutations**:
  - `GET /files/limits` -> `maxUploadFileSize`
  - `POST /files` (`CreateFileDto`: `bucket`, `fileId?`, `encryptVersion: "03-aes"`, `folderUuid`, `size`, `plainName`, `type`, `modificationTime?`)
  - `PUT /files/{uuid}` (`{ fileId, size }`) – replace content
  - `PATCH /files/{uuid}` (`{ destinationFolder }`) – move
  - `PUT /files/{uuid}/meta` (`{ plainName, type }`) – rename
  - `DELETE /files/{bucketId}/{fileId}` – delete old content from bucket
  - `POST /folders` (`{ parentFolderUuid, plainName }`)
  - `PATCH /folders/{uuid}` (`{ destinationFolder }`)
  - `PUT /folders/{uuid}/meta` (`{ plainName }`)
- **Trash**:
  - `POST /storage/trash/add` (`{ items: [{ type: "file"|"folder", uuid }] }`)
  - `GET /storage/trash/paginated`
  - `DELETE /storage/trash` / `DELETE /storage/trash/all`
- **Workspaces**:
  - `GET /workspaces`
  - `GET /workspaces/{workspaceId}/credentials` -> `{ bucket, tokenHeader, credentials: { networkUser, networkPass } }`
  - `GET /workspaces/{workspaceId}/folders/sync`, `GET /workspaces/{workspaceId}/files/sync`
- **Backups**:
  - `GET /backup/deviceAsFolder`, `GET /backup/v2/devices`
