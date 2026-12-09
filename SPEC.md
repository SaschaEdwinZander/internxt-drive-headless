# `internxt-drive-headless` – Protokoll- & Architektur-Spezifikation

Diese Spezifikation dokumentiert das Internxt-Desktop-Protokoll (verifiziert gegen den offiziellen Internxt Desktop Linux Client [`internxt/drive-desktop-linux`](https://github.com/internxt/drive-desktop-linux), `@internxt/sdk@1.17.4`, `@internxt/inxt-js@3.3.1`, `@internxt/lib@1.5.2` und `@internxt/cli@1.6.11`) sowie die Architektur des nativen Rust-Clients `internxt-drive-headless`.

---

## 1. Endpunkte & Pflicht-Header

Standard-Konfiguration (über Konfigurationsdatei oder Umgebungsvariablen überschreibbar):

| Variable | Standardwert | Beschreibung |
|---|---|---|
| `NEW_DRIVE_URL` | `https://gateway.internxt.com/drive` | Drive-Server REST API |
| `BRIDGE_URL` | `https://gateway.internxt.com/network` | Internxt Network / Bridge API |
| `INTERNXT_DESKTOP_HEADER_KEY` | *(konfigurierbar; Default aus `@internxt/cli`)* | Wert für `x-internxt-desktop-header` |
| `APP_CRYPTO_SECRET` | *(konfigurierbar; Default aus `@internxt/cli`)* | Legacy OpenSSL-Secret für `/auth/login` (`sKey`) & `passwordHash` |
| `CLIENT_NAME` | `drive-desktop-linux` | Wert für Header `internxt-client` |
| `CLIENT_VERSION` | Paketversion (z. B. `2.7.1`) | Wert für Header `internxt-version` |

### HTTP-Header für Drive-Server API

```text
content-type: application/json; charset=utf-8
internxt-client: drive-desktop-linux
internxt-version: <version>
x-internxt-desktop-header: <INTERNXT_DESKTOP_HEADER_KEY>
Authorization: Bearer <newToken>          # bei authentifizierten Requests
x-internxt-workspace: <tokenHeader>       # optional bei Workspace-Requests
```

### HTTP-Header & Auth für Bridge API (`BRIDGE_URL`)

- **Basic Auth**:
  - `username` = `user.bridgeUser` (bzw. `workspace.credentials.networkUser`)
  - `password` = `hex(sha256(user.userId))` (bzw. `hex(sha256(workspace.credentials.networkPass))`)
- Dieselben Client-Header (`internxt-client`, `internxt-version`, `x-internxt-desktop-header`).

---

## 2. Authentifizierung & Token-Refresh

### 2.1 Methode A: E-Mail/Passwort (+ 2FA) im Terminal

1. **Security Details**: `POST {NEW_DRIVE_URL}/auth/login` mit `{ "email": "<email>" }`
   - Antwort: `{ hasKeys, sKey, tfa, hasKyberKeys, hasEccKeys, useOpaqueLogin? }`
2. **Passwort-Hash ableiten** (Standard-Desktop-Flow):
   - `sKey` ist Hex-kodiertes OpenSSL-Salted-AES-256-CBC: `"Salted__" || salt[8] || ciphertext`.
   - Schlüsselableitung aus `(APP_CRYPTO_SECRET, salt)` via 3-Runden-MD5 (`EVP_BytesToKey` ohne Iteration-Count):
     - `d0 = md5(secret || salt)`
     - `d1 = md5(d0 || secret || salt)`
     - `d2 = md5(d1 || secret || salt)`
     - `key = d0 || d1` (32 Byte), `iv = d2` (16 Byte).
   - Entschlüsselt `sKey` -> `salt_hex` (UTF-8).
   - `hash = hex(PBKDF2-HMAC-SHA1(password, bytes_from_hex(salt_hex), 10000, 32))`.
   - `encrypted_password_hash` = OpenSSL-Salted-AES-256-CBC-Verschlüsselung von `hash` (UTF-8) mit `(APP_CRYPTO_SECRET, random_salt_8)` als Hex-String.
3. **Login Access**: `POST {NEW_DRIVE_URL}/auth/login/access`
   - Body: `{ "email": "<email>", "password": "<encrypted_password_hash>", "tfa": "<optional_6_digits>" }`
   - Antwort: `{ user, token, newToken, userTeam }`.
   - `user.mnemonic` wird per OpenSSL-Salted-AES-256-CBC mit dem **Klartext-Passwort** des Nutzers entschlüsselt -> BIP39-Mnemonic (24 Wörter). Validierung via `bip39`.

### 2.2 Methode B: Browser-SSO-Deeplink-Import

Für Konten mit SSO/Opaque-Login oder Login auf einem Gerät mit Browser:
- Nutzer öffnet `https://drive.internxt.com/login?universalLink=true` und kopiert die Callback-URL:
  `internxt://login-success?mnemonic=<base64>&newToken=<base64>&privateKey=<base64>`
- `mnemonic`, `newToken`, `privateKey` werden UTF-8 Base64-dekodiert und der Mnemonic gegen BIP39 validiert.
- Anschließend `GET {NEW_DRIVE_URL}/users/refresh` mit `Authorization: Bearer <newToken>` aufrufen, um vollständiges `UserResponseDto` (`userId`, `bridgeUser`, `bucket`, `backupsBucket`, `rootFolderId`, `uuid`) + erneuertes `newToken` zu erhalten.

### 2.3 Automatischer Token-Refresh

- JWT-Payload dekodieren (`exp`, optional `iat`).
- Refresh-Schwelle analog `@internxt/lib`:
  - Wenn `iat` vorhanden: `threshold = (exp - iat) / 2`
  - Sonst: `threshold = 6 * 3600` Sekunden.
  - Refresh-Zeitpunkt: `exp - threshold`.
- Aufruf: `GET {NEW_DRIVE_URL}/users/refresh` -> aktualisiert `newToken` und User-Metadaten persistent.

---

## 3. Kryptographie (Dateien & Schlüssel)

### 3.1 Dateiverschlüsselung (`03-aes` / `AES-256-CTR`)

- `index`: 32 zufällige Bytes (64 Hex-Zeichen).
- `iv`: `index[0..16]` (erste 16 Bytes).
- `key`: deterministische Ableitung via `SHA-512`:
  1. `seed = bip39_to_seed(mnemonic, "")` (64 Bytes).
  2. `bucket_key = sha512(seed || hex_decode(bucket_id))` (64 Bytes).
  3. `file_key = sha512(bucket_key[0..32] || index)[0..32]` (32 Bytes für AES-256).
- **Seekable Entschlüsselung (`decrypt_at_offset`)**:
  - Blockgröße = 16 Byte.
  - Für Byte-Offset `pos`:
    - `partial = pos % 16`
    - `block_num = pos / 16`
    - `offset_iv = (u128::from_be_bytes(iv) + block_num as u128).to_be_bytes()`
    - `AES-256-CTR(key, offset_iv)` initialisieren, `partial` Null-Bytes verwerfen, danach Ciphertext entschlüsseln.

### 3.2 Shard-Hash

- `HashStream` über den **verschlüsselten** Byte-Stream:
  `shard_hash = hex(ripemd160(sha256(ciphertext)))`.

### 3.3 Private-Key-/Legacy-Entschlüsselung (`@internxt/lib`)

- `PBKDF2-HMAC-SHA512(password, salt[64], 2145, 32)` + `AES-256-GCM(key, iv[16], tag[16], ciphertext)` über `base64(salt[64] || iv[16] || tag[16] || ciphertext)`.

---

## 4. Bridge-Datenpfad (`BRIDGE_URL`)

### 4.1 Download

1. `GET {BRIDGE_URL}/buckets/{bucketId}/files/{fileId}/info` mit Header `x-api-version: 2` und Bridge-Basic-Auth.
   - Liefert `{ bucket, index, size, version, shards: [{ index, size, hash, url }] }`.
   - Falls `version == 1` (Legacy ohne `shards` in `/info`): Fallback `GET {BRIDGE_URL}/buckets/{bucketId}/files/{fileId}?limit=3&skip=...` liefert `Mirror[]` mit `url`.
2. Shards nach `index` sortieren (`!parity`).
3. Für Byte-Range-Requests (Single-Shard): `GET <shard.url>` mit `Range: bytes=<start>-<end>` -> `decrypt_at_offset`.

### 4.2 Upload

- Für `fileSize == 0`: **kein** Bridge-Upload; `POST /files` ohne `fileId`.
- Für `0 < fileSize <= 100 MiB`: Single-Part (`parts = 1`):
  1. `index` (32 random bytes) und `key`/`iv` generieren.
  2. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/start?multiparts=1` mit `{ "uploads": [{ "index": 0, "size": fileSize }] }`.
     - Antwort: `{ "uploads": [{ "index": 0, "uuid": "...", "url": "..." }] }`.
  3. Plaintext mit `AES-256-CTR(key, iv)` verschlüsseln, `ripemd160(sha256(ciphertext))` berechnen, per `PUT <url>` (`Content-Type: application/octet-stream`, `Content-Length: fileSize`) hochladen.
  4. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/finish` mit `{ "index": "<hex64>", "shards": [{ "hash": "<hex40>", "uuid": "<uuid>" }] }`.
     - Antwort: `{ "id": "<fileId>", ... }`.
- Für `fileSize > 100 MiB`: Multipart (`part_size = 15 MiB`, `parts = ceil(fileSize / part_size)`):
  1. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/start?multiparts={parts}` -> `{ uploads: [{ uuid, urls: [...], UploadId }] }`.
  2. Ciphertext in 15-MiB-Blöcken parallel per `PUT <urls[i]>` hochladen, jeweils `ETag`-Header sammeln, parallel Gesamt-`ripemd160(sha256(ciphertext))` berechnen.
  3. `POST {BRIDGE_URL}/v2/buckets/{bucketId}/files/finish` mit `{ "index": "<hex64>", "shards": [{ "hash": "<hex40>", "uuid": "<uuid>", "UploadId": "...", "parts": [{ "PartNumber": 1, "ETag": "..." }, ...] }] }`.

---

## 5. Drive-Server Metadaten- & Sync-API (`NEW_DRIVE_URL`)

- **Rate-Limiting**: HTTP `429` mit `Retry-After`-Header bis zu 5× mit Backoff wiederholen.
- **Sync**:
  - `GET /folders/sync?limit=500&updatedAt=...&cursor=...` -> `{ folders: FolderSyncDto[], nextCursor }`
  - `GET /files/sync?limit=500&updatedAt=...&cursor=...` -> `{ files: FileSyncDto[], nextCursor }`
  - Checkpoint: `max(updatedAt)` aus lokalem SQLite abzüglich 6 Stunden Sicherheitsfenster.
- **Datei- & Ordner-Mutationen**:
  - `GET /files/limits` -> `maxUploadFileSize`
  - `POST /files` (`CreateFileDto`: `bucket`, `fileId?`, `encryptVersion: "03-aes"`, `folderUuid`, `size`, `plainName`, `type`, `modificationTime?`)
  - `PUT /files/{uuid}` (`{ fileId, size }`) – Inhalt ersetzen
  - `PATCH /files/{uuid}` (`{ destinationFolder }`) – Verschieben
  - `PUT /files/{uuid}/meta` (`{ plainName, type }`) – Umbenennen
  - `DELETE /files/{bucketId}/{fileId}` – alten Inhalt aus Bucket löschen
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
