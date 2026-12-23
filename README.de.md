# internxt-drive-headless

*In anderen Sprachen lesen: [English](./README.md) | **Deutsch***

[![CI](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/ci.yml/badge.svg)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/SaschaEdwinZander/internxt-drive-headless)](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-blue.svg)](LICENSE)

[![Repo CVEs](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-fs-all.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)
[![Container CVEs](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-image-all.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)
<br>
[![Repo CVEs (fixable)](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-fs-fixable.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)
[![Container CVEs (fixable)](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/SaschaEdwinZander/internxt-drive-headless/badges/trivy-image-fixable.json)](https://github.com/SaschaEdwinZander/internxt-drive-headless/actions/workflows/security.yml)

Headless Rust-Client für Internxt Drive – mit nativem Linux-FUSE-Mount, Hintergrund-Daemon-Modus, vollständiger CLI für Drive, Workspaces, Backups und Papierkorb sowie integriertem MCP-Server (Model Context Protocol).

> **Hinweis (Disclaimer):** `internxt-drive-headless` ist ein unabhängiges, inoffizielles Open-Source-Projekt und steht in keiner Verbindung zu Internxt und wird von Internxt weder unterstützt noch offiziell bereitgestellt. „Internxt“ und „Internxt Drive“ sind Marken ihrer jeweiligen Eigentümer.

---

## Motivation / Scope & Non-Goals

`internxt-drive-headless` ist gezielt für **Headless-Linux-Umgebungen** entwickelt: Server, NAS-Systeme, Container, automatisierte Langzeit-Backups (`rsync`, `restic`, `borg`) sowie KI-Assistenten-Anbindung über MCP.

**Bewusste Non-Goals:**
- Keine grafische Desktop-Oberfläche und kein Tray-Icon
- Kein Windows- oder macOS-Support (ausschließlich Linux-FUSE)
- Keine bidirektionale Desktop-Sync-Engine (Dateizugriffe erfolgen On-Demand über FUSE oder explizit per CLI/MCP)

> **Projektstatus:** Dies ist ein unabhängiges Freizeitprojekt auf Best-Effort-Basis – Antworten auf Issues und PRs können dauern, und es gibt kein Support-SLA. Das Projekt nutzt die inoffizielle Internxt-Client-API, die sich jederzeit ändern kann. Siehe [SECURITY.md](./SECURITY.md) für Sicherheitsdetails und [SPEC.md](./SPEC.md) für die Protokollspezifikation.

---

## Features

- **Nativer Linux-FUSE-Mount (`mount`)** – bindet Internxt Drive direkt ins lokale Dateisystem ein (Pure-Rust `fuser`, kein `libfuse-dev` zum Kompilieren nötig).
- **Vordergrund- oder Daemon-Modus (`-d` / `--daemon`)** – sauber entkoppelter Hintergrundprozess (`setsid`) mit Readiness-Prüfung, Log- und PID-Datei.
- **Automatisches Token-Refresh & Periodischer Sync** – erneuert Sitzungstokens rechtzeitig und synchronisiert Metadaten im Hintergrund in eine lokale SQLite-Datenbank.
- **Verschlüsselte Zero-Knowledge-Übertragung** – Ende-zu-Ende-Verschlüsselung/Entschlüsselung kompatibel zu Internxt (`AES-256-CTR`, `AES-256-GCM`, Legacy-OpenSSL-KDFs, BIP39-Mnemonic, Shard-Hashes).
- **Flexibler `--credentials-file`-Modus** – unbeaufsichtigter Login/Re-Login mit eingebettetem Secret (Format A), getrenntem Secret (Format B) oder Klartext-JSON für `systemd-creds` / Docker Secrets (Format C), inklusive atomarem Schreiben mit `0600`.
- **Integrierter MCP-Server (`mcp`)** – standardmäßig Read-only, unterstützt lokales `stdio` und authentifiziertes `http` für KI-Assistenten.
- **Vollständige CLI** – `ls`, `get`, `put`, `mkdir`, `rm`, `sync`, `status`, `workspaces`, `backups`, `trash`.
- **Virtuelle Mount-Ordner** – unter dem Mountpoint stehen neben den persönlichen Drive-Ordnern automatisch `Workspaces/`, `Backups/` (Read-only) und `.Trash/` zur Verfügung.

---

## Voraussetzungen

- **Linux** mit aktivem FUSE (`fusermount3` bzw. `fuse3`-Paket zur Laufzeit für `mount`)
- **Zum Bauen:**
  - Rust-Toolchain **1.94+** (`cargo`, `rustc` mit Rust Edition 2024)
  - C-Compiler (`gcc` / `cc`, für native Abhängigkeiten wie `sqlite3`)
  - Optional: `strip` und `sha256sum` (werden von `assemble.sh` genutzt, falls vorhanden)

---

## Installation & Build

### Option 1: Native `.deb`- / `.rpm`- / Arch-Pakete (GitHub Releases)

Das `.deb`-, `.rpm`- oder `.pkg.tar.zst`-Paket (inkl. `.sha256`-Prüfsumme) von den [GitHub Releases](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases) herunterladen. Die enthaltene `x86_64`-Binary wird in `rockylinux:9` (`glibc 2.34`) gebaut (kompatibel zu Debian 12/13, Ubuntu 22.04+, Rocky/RHEL 9+, Fedora, Arch/Manjaro/EndeavourOS) und deklariert `fuse3` als feste Paketabhängigkeit.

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

Bei der Paketinstallation wird automatisch Folgendes eingerichtet:
- Installation der Binary unter `/usr/bin/internxt-drive-headless`
- Anlage des dedizierten System-Users `internxt` (Home `/var/lib/internxt-drive-headless`) sowie des Standard-Mountpoints `/mnt/internxt`
- Installation der Systemd-Units (`/usr/lib/systemd/system/internxt-drive-headless-mount.service` und `internxt-drive-headless-mcp.service`, bis zur Konfiguration deaktiviert)
- Anlage der Konfigurationsdateien `/etc/internxt-drive-headless/mount.env` und `/etc/internxt-drive-headless/mcp.env` (`0640`, `root:internxt`, bleiben bei Upgrades erhalten)
- Sicherstellen von `user_allow_other` in `/etc/fuse.conf`

### Option 2: AppImage (Distributionsneutral, GitHub Releases)

`internxt-drive-headless-<VERSION>-x86_64.AppImage` inkl. `.sha256`-Prüfsumme von den [GitHub Releases](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases) herunterladen:

```bash
sha256sum -c internxt-drive-headless-*-x86_64.AppImage.sha256
chmod +x internxt-drive-headless-*-x86_64.AppImage
./internxt-drive-headless-*-x86_64.AppImage -V
```

- **Moderne FUSE3-Runtime**: Gebaut mit der AppImage-`type2-runtime` (statisches `libfuse3`), sodass kein veraltetes `libfuse2` auf Ubuntu 24.04+, Fedora oder Rocky Linux 9 nötig ist. In Umgebungen ohne FUSE lässt sich das AppImage mit `--appimage-extract-and-run` starten (Hinweis: Der Unterbefehl `mount` benötigt zur Laufzeit weiterhin `fuse3` / `fusermount3` auf dem Host).
- **Portabler Modus (`.AppImage.home` / `.AppImage.config`)**: Legt man neben dem AppImage ein leeres Verzeichnis `<Dateiname>.AppImage.home` (bzw. `.AppImage.config`) an, biegt die AppImage-Runtime `$HOME` (bzw. `$XDG_CONFIG_HOME`) in dieses Verzeichnis um — praktisch für getrennte Profile oder USB-Sticks.
- **Delta-Updates (`AppImageUpdate`)**: Jedes Release enthält eine `.AppImage.zsync`-Datei und eingebettete `gh-releases-zsync`-Update-Metadaten für sparsame In-Place-Updates über `appimageupdatetool`, AppImageUpdate oder Gear Lever:
  ```bash
  appimageupdatetool internxt-drive-headless-*-x86_64.AppImage
  ```

> **Hinweis zum Thema Sandbox:** Ein AppImage ist von sich aus **keine** Sicherheits-Sandbox — es läuft mit deinen normalen Benutzerrechten genau wie die rohe Binary (`.AppImage.home` dient nur der Portabilität). Wenn du echte Prozess-/Dateisystem-Isolation für CLI- oder MCP-Aufrufe möchtest, kombiniere das AppImage mit **Firejail** oder **Bubblewrap (`bwrap`)**:
>
> ```bash
> # Beispiel mit Firejail (isoliertes Home-Verzeichnis, eingeschränkte Rechte)
> mkdir -p ~/internxt-sandbox
> firejail --appimage --private="$HOME/internxt-sandbox" --caps.drop=all --nonewprivs \
>   ./internxt-drive-headless-*-x86_64.AppImage list
>
> # Beispiel mit Bubblewrap (Read-Only-System, eigenes Home & /tmp, ohne FUSE in der Sandbox)
> mkdir -p ~/internxt-sandbox
> bwrap --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind-try /lib64 /lib64 --ro-bind /etc /etc \
>   --proc /proc --dev /dev --tmpfs /tmp \
>   --bind "$HOME/internxt-sandbox" "$HOME" \
>   --ro-bind "$PWD/internxt-drive-headless-0.4.0-x86_64.AppImage" /app/internxt.AppImage \
>   --unshare-pid --die-with-parent \
>   /app/internxt.AppImage --appimage-extract-and-run list
> ```
>
> **Hinweis zu FUSE-`mount`:** Um einen FUSE-Mount auf dem Host sichtbar zu machen, werden `/dev/fuse`, `fusermount3` und der Host-Mount-Namespace benötigt — genau das schotten strikte Sandboxen ab. Für isolierten FUSE-Mount-Betrieb empfehlen sich daher das [Container-Image](#option-4-container-image-ghcr) (mit `rshared`-Bind-Mount) oder die `.deb`/`.rpm`-System-Services unter dem dedizierten System-User `internxt`.

### Option 3: Vorgefertigte Linux-Binary (GitHub Releases)

`internxt-drive-headless-linux-x86_64` und `internxt-drive-headless-linux-x86_64.sha256` von den [GitHub Releases](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases) herunterladen:

```bash
sha256sum -c internxt-drive-headless-linux-x86_64.sha256
install -m 0755 internxt-drive-headless-linux-x86_64 ~/.local/bin/internxt-drive-headless
internxt-drive-headless -V
```

### Option 4: Container-Image (GHCR)

```bash
docker pull ghcr.io/saschaedwinzander/internxt-drive-headless:latest
```

### Option 5: Aus dem Quellcode bauen & Pakete lokal erzeugen

Das mitgelieferte Skript [`assemble.sh`](./assemble.sh) baut eine optimierte Release-Binary unter `./dist/internxt-drive-headless` inkl. SHA256-Prüfsumme:

```bash
# Release-Binary bauen -> ./dist/internxt-drive-headless
./assemble.sh

# Vor dem Release-Build alle Unit- & Integrationstests ausführen
./assemble.sh --test

# Nach dem Build direkt nach ~/.local/bin installieren
./assemble.sh --test --install
```

Weitere Optionen von `./assemble.sh`:

| Option | Beschreibung |
|---|---|
| `--test` | Führt vor dem Release-Build `cargo test --locked` aus |
| `--install` | Kopiert die Binary nach `~/.local/bin` (bzw. `--install-dir`) |
| `--out <DIR>` | Benutzerdefiniertes Ausgabeverzeichnis (Standard: `./dist`) |
| `--install-dir <DIR>` | Zielverzeichnis für `--install` (Standard: `~/.local/bin`) |
| `--no-strip` | Entfernt Debug-Symbole nicht mit `strip` |

Alternativ direkt über Cargo:

```bash
cargo build --release --locked
```

Zum lokalen Erzeugen von `.deb`-, `.rpm`-, Arch-Linux- (`.pkg.tar.zst`) und `.AppImage`-Paketen (nutzt den `rockylinux:9`-Builder-Stage sowie `nfpm` / `appimagetool` lokal oder per `podman`/`docker`):

```bash
# Binary im Container bauen + alle Paketformate (.deb, .rpm, .pkg.tar.zst, .AppImage + .zsync)
./packaging/build-packages.sh --build-in-container

# Oder nur bestimmte Formate aus einer vorhandenen Binary bauen
./packaging/build-packages.sh --formats archlinux,appimage
```

---

## Authentifizierung

### 1. Interaktiver Login (Standard)

```bash
# E-Mail & Passwort (fragt optional nach 2FA-Code)
internxt-drive-headless login --email user@example.com

# Oder interaktive Abfrage (unterstützt auch internxt://login-success?... SSO-Deep-Links)
internxt-drive-headless login

# Direkt mit Browser-SSO-Deep-Link (für OPAQUE/SSO-Konten):
# https://drive.internxt.com/login?universalLink=true
internxt-drive-headless login --sso-url "internxt://login-success?..."
```

Die aktive Sitzung wird lokal atomar unter `~/.local/share/internxt-drive-headless/credentials.json` (Dateirechte `0600`) gespeichert. Abmelden entfernt diese Datei wieder:

```bash
internxt-drive-headless logout
```

---

### 2. Unbeaufsichtigter Credentials-File-Modus (`--credentials-file`)

Für Headless-Server, Skripte, Container oder Systemd-Units kann das globale Flag `--credentials-file <PATH>` genutzt werden. Ist noch keine gültige Sitzung vorhanden (oder ist das gespeicherte Token abgelaufen bzw. ungültig), loggt sich `internxt-drive-headless` automatisch über die angegebene Datei ein.

> **Sicherheitseinordnung:** Bei **Format A** (`cred_enc` + eingebettetes `secret` in derselben Datei) liegt der Schlüssel direkt neben dem Ciphertext. Dies ist daher **Obfuskation und keine echte Ruhend-Verschlüsselung** – der eigentliche Schutz entsteht durch strikte Dateirechte (`0600`). Für echte Geheimnistrennung auf Produktivsystemen empfiehlt sich **Format B** (separates Secret-File/Env) oder **Format C** mit `systemd-creds encrypt` bzw. Docker Secrets.

#### Unterstützte JSON-Formate

1. **Format A (Abwärtskompatibel, eingebettetes Secret):**
   ```json
   {
     "cred_enc": "<Base64(AES(Base64(AES(\"username:password\", secret)), secret))>",
     "secret": "<Base64(plain_secret)>"
   }
   ```
   Unterstützt sowohl modernes OpenSSL (`-pbkdf2`, PBKDF2-HMAC-SHA256, 10.000 Iterationen) als auch älteres OpenSSL (`-md md5`, `EVP_BytesToKey`). Doppelpunkte im Passwort bleiben erhalten (`split_once(':')`).

2. **Format B (Getrenntes Secret – empfohlen bei Datei-/Secret-Trennung):**
   ```json
   {
     "cred_enc": "<Base64(AES(Base64(AES(\"username:password\", secret)), secret))>"
   }
   ```
   Fehlt `secret` (oder ist `null`), wird das Klartext-Secret in dieser Reihenfolge aufgelöst:
   1. CLI-Flag `--credentials-secret-file <PATH>` (UTF-8-Dateiinhalt, getrimmt)
   2. Umgebungsvariable `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET_FILE` (Pfad zur Secret-Datei)
   3. Umgebungsvariable `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET` (Klartext-Secret)

3. **Format C (Klartext-JSON – für `systemd-creds encrypt` / Docker Secrets):**
   ```json
   {
     "email": "user@example.com",
     "password": "dein-passwort"
   }
   ```
   Ausschließlich gedacht für Secret-Manager, die die Datei verschlüsselt ablegen und erst zur Laufzeit ephemer einblenden (z. B. `LoadCredentialEncrypted=` oder `/run/secrets/...`).

#### Datei erzeugen

```bash
# Format A (Standard, eingebettetes Secret, Mode 0600)
internxt-drive-headless create-credentials-file ~/.config/internxt-drive-headless/creds.json

# Format B (ohne eingebettetes Secret; Secret zur Laufzeit separat übergeben)
internxt-drive-headless create-credentials-file --omit-secret ~/.config/internxt-drive-headless/creds.json
```

Oder per `openssl` im Terminal (Format A):

```bash
SECRET="mein-geheimes-passphrase"
CRED_ENC=$(printf '%s' 'user@example.com:MeinPasswort' \
  | openssl enc -aes-256-cbc -pbkdf2 -salt -pass pass:"$SECRET" -base64 -A \
  | openssl enc -aes-256-cbc -pbkdf2 -salt -pass pass:"$SECRET" -base64 -A)
SECRET_B64=$(printf '%s' "$SECRET" | base64 -w0)

printf '{\n  "cred_enc": "%s",\n  "secret": "%s"\n}\n' "$CRED_ENC" "$SECRET_B64" \
  > ~/.config/internxt-drive-headless/creds.json
chmod 600 ~/.config/internxt-drive-headless/creds.json
```

#### Beispiele für sichere Trennung

**Beispiel 1: Format B mit separater Secret-Datei**
```bash
printf '%s' 'mein-geheimes-passphrase' > /run/secrets/internxt.secret
chmod 600 /run/secrets/internxt.secret

internxt-drive-headless \
  --credentials-file ~/.config/internxt-drive-headless/creds.json \
  --credentials-secret-file /run/secrets/internxt.secret \
  mount --daemon ~/Internxt
```

**Beispiel 2: Format C mit `systemd-creds encrypt`**
```bash
# Klartext-Format-C-JSON mit Host-/TPM-Schlüssel verschlüsseln
printf '{"email":"user@example.com","password":"MeinPasswort"}\n' \
  | sudo systemd-creds encrypt --name=internxt-creds - /etc/credstore.encrypted/internxt-creds.cred

# In der systemd-Unit unter [Service]:
# LoadCredentialEncrypted=internxt-creds:/etc/credstore.encrypted/internxt-creds.cred
# ExecStart=/usr/local/bin/internxt-drive-headless --credentials-file %d/internxt-creds mount /mnt/internxt
```

#### Nutzung mit `--credentials-file`

```bash
# Daemon-Mount mit automatischem Login
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json mount --daemon ~/Internxt

# Jeder andere Befehl funktioniert ebenfalls direkt damit
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json status
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json ls /

# Expliziter Login (falls ein Konto 2FA benötigt)
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json login --tfa 123456
```

> **Hinweis:** Konten mit reinem OPAQUE-/Browser-SSO können kein passwortbasiertes `--credentials-file` für den Erstlogin verwenden; dort ist `login --sso-url` erforderlich.

---

## FUSE-Mount & Daemon-Modus

### Vordergrund vs. Daemon

- **Ohne `--daemon`**: Der FUSE-Mount läuft **permanent im Vordergrund** (hält das Dateisystem aktiv, führt regelmäßige Syncs und Token-Refreshes aus) und endet erst bei `Ctrl+C` (`SIGINT`), `SIGTERM` oder manuellem Unmount.
- **Mit `-d` / `--daemon`**: `internxt-drive-headless` startet einen vollständig entkoppelten Hintergrundprozess (`setsid`), wartet bis das FUSE-Dateisystem bereit ist, gibt PID, Log- und PID-Datei aus und kehrt sofort zum Prompt zurück.

```bash
# Im Vordergrund mounten
internxt-drive-headless mount ~/Internxt

# Als Hintergrund-Daemon mounten
internxt-drive-headless mount -d ~/Internxt

# Mit benutzerdefinierten Log-/PID-Pfaden und Credentials-File
internxt-drive-headless --credentials-file ~/.config/internxt-drive-headless/creds.json mount \
  --daemon \
  --log-file ~/.local/share/internxt-drive-headless/mount.log \
  --pid-file ~/.local/share/internxt-drive-headless/mount.pid \
  ~/Internxt
```

### Mount-Optionen

| Flag | Beschreibung |
|---|---|
| `-d`, `--daemon` | Startet den FUSE-Mount als Hintergrund-Daemon |
| `--log-file <PATH>` | Logdatei im Daemon-Modus (Standard: `~/.local/share/internxt-drive-headless/mount.log`) |
| `--pid-file <PATH>` | PID-Datei im Daemon-Modus (Standard: `~/.local/share/internxt-drive-headless/mount.pid`) |
| `--workspace <ID\|NAME>` | Mountet nur einen bestimmten Workspace statt des gesamten Drives |
| `--allow-other` | Erlaubt Zugriff durch andere Systembenutzer (erfordert `user_allow_other` in `/etc/fuse.conf`) |
| `--auto-unmount` | Automatisches Unmounten bei Prozessende aktivieren |
| `--no-backups` | Blendet das virtuelle Verzeichnis `Backups/` aus |
| `--staging-dir <PATH>` | Überschreibt das lokale Upload-Staging-Verzeichnis (Standard: `~/.cache/internxt-drive-headless/tmp`) |
| `--staging-max-bytes <BYTES>` | Obergrenze für gleichzeitiges Upload-Staging in Bytes mit automatischem Backpressure (`0` = unbegrenzt) |
| `--upload-concurrency <N>` | Maximale parallele Datei-Uploads (Standard: `3`; `1` für konservative Langzeit-Backups) |
| `--upload-max-retries <N>` | Maximale Wiederholungen bei transienten API-/Bridge-Fehlern (`408`/`429`/`5xx`/Timeouts, Standard: `5`) |
| `--upload-retry-backoff-ms <MS>` | Initiales exponentielles Retry-Backoff in Millisekunden (Standard: `1000`) |
| `--upload-timeout-secs <SECS>` | Timeout je Upload-/Download-Anfrage in Sekunden (Standard: `600`) |
| `--sync-on-close[=BOOL]` | Uploads beim FUSE-`flush`/`close` synchron abschließen (Standard: `true`; `--sync-on-close=false` verschiebt den Commit auf `release`) |
| `--ignore-metadata-errors` | Ignoriert nicht unterstützte/fehlgeschlagene Metadaten-Operationen (`xattr`, `chmod`, `chown`, `mtime`) statt Fehler zurückzugeben |
| `--fuse-debug-io` | Protokolliert den FUSE-I/O-Lebenszyklus (`open`, `create`, `flush`, `release`, `rename`, `unlink`) auf `info`-Level |

### Empfehlung für große & langlaufende Backups (`rsync`)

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

Für die Fehlersuche bei I/O-Fehlern loggt `internxt-drive-headless` alle auf `EIO` abgebildeten Fehler bereits bei Standard-`RUST_LOG=info` strukturiert (inkl. Operation, Pfad/Inode, Scope, UUID, Session-ID und Ursache). Mit `--fuse-debug-io` (oder `RUST_LOG=info,internxt_drive_headless::fuse::io=debug`) wird zusätzlich der komplette Dateilebenszyklus sichtbar.

### Unmounten

```bash
# Sauber per fusermount3 aushängen
fusermount3 -u ~/Internxt

# Oder Daemon über die PID-Datei beenden (hängt automatisch aus und entfernt die PID-Datei)
kill "$(cat ~/.local/share/internxt-drive-headless/mount.pid)"
```

---

## MCP-Server

`internxt-drive-headless mcp` stellt Internxt Drive über das Model Context Protocol für KI-Assistenten bereit. Der Server startet standardmäßig **Read-only** (`--enable-writing` aktiviert Schreib-Tools; `--allow-destructive` erlaubt zusätzlich endgültiges Löschen aus dem Papierkorb).

### Lokale Nutzung (`stdio`)

Konfigurations-Snippet für Claude Desktop, Cursor oder IDE-MCP-Clients:

```json
{
  "mcpServers": {
    "internxt-drive": {
      "command": "/usr/local/bin/internxt-drive-headless",
      "args": [
        "--credentials-file",
        "/home/meinuser/.config/internxt-drive-headless/creds.json",
        "mcp",
        "--transport",
        "stdio"
      ]
    }
  }
}
```

### Server- & Docker-Nutzung (`http`)

Für Remote- oder Container-Betrieb `--transport http` mit Bearer-Token und lokaler Bindung auf `127.0.0.1` verwenden (bei Netzwerkzugriff hinter einen TLS-Reverse-Proxy setzen):

```bash
internxt-drive-headless \
  --credentials-file ~/.config/internxt-drive-headless/creds.json \
  mcp \
  --transport http \
  --bind 127.0.0.1:8080 \
  --auth-token "starkes-zufaelliges-token-hier"
```

Mit Docker / Podman Compose (Profil `mcp`) `MCP_AUTH_TOKEN` in `.env` setzen und starten:

```bash
podman compose --profile mcp up -d internxt-drive-mcp
```

`docker-compose.yml` startet `internxt-drive-mcp` standardmäßig mit `MCP_TRANSPORT=http`, bindet nur an `127.0.0.1:${MCP_PORT:-8080}`, entfernt alle Linux-Capabilities (`cap_drop: [ALL]`) und aktiviert `no-new-privileges:true`.

---

## CLI-Befehle (Kurzabgleich ohne Mount)

Alle nicht-`mount`-Befehle arbeiten als Kurzläufer: Sie führen bei Bedarf einen Abgleich durch, erledigen die Aktion und beenden sich anschließend.

```bash
# Kontostatus & Speicherverbrauch anzeigen
internxt-drive-headless status

# Metadaten mit lokalem SQLite-Index synchronisieren
internxt-drive-headless sync
internxt-drive-headless sync --backups

# Verzeichnisinhalt auflisten (--no-sync nutzt nur den lokalen Cache)
internxt-drive-headless ls /
internxt-drive-headless ls /Dokumente --no-sync

# Datei herunterladen / hochladen
internxt-drive-headless get /Dokumente/bericht.pdf ./bericht.pdf
internxt-drive-headless put ./notizen.txt /Dokumente/notizen.txt

# Ordner anlegen / Element in den Papierkorb verschieben
internxt-drive-headless mkdir /Dokumente/Neu
internxt-drive-headless rm /Dokumente/alt.txt

# Workspaces verwalten
internxt-drive-headless workspaces list
internxt-drive-headless workspaces sync <WORKSPACE_ID>

# Backups einsehen und wiederherstellen
internxt-drive-headless backups list
internxt-drive-headless backups ls <DEVICE> /
internxt-drive-headless backups restore <DEVICE> /Pfad ./ziel

# Papierkorb verwalten
internxt-drive-headless trash list
internxt-drive-headless trash delete <file|folder> <UUID>
internxt-drive-headless trash empty
```

---

## Pfade, Konfiguration & Umgebungsvariablen

`internxt-drive-headless` nutzt standardmäßige XDG-Verzeichnisse (Namespace `com.internxt.internxt-drive-headless`):

| Zweck | Standardpfad |
|---|---|
| Konfiguration | `~/.config/internxt-drive-headless/config.toml` |
| Gespeicherte Session | `~/.local/share/internxt-drive-headless/credentials.json` |
| Lokaler Metadaten-Index | `~/.local/share/internxt-drive-headless/drive.db` |
| Daemon-Log & PID (Standard) | `~/.local/share/internxt-drive-headless/mount.log`, `mount.pid` |
| Block-Lesecache | `~/.cache/internxt-drive-headless/blocks` |
| Temporäre Upload-Staging-Dateien | `~/.cache/internxt-drive-headless/tmp` |

### `config.toml`-Beispiel (Standardwerte)

Beim ersten Start wird automatisch eine Standard-`config.toml` angelegt:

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
upload_staging_max_bytes = 0      # 0 = unbegrenzt
upload_max_retries = 5
upload_retry_backoff_ms = 1000
upload_timeout_secs = 600
sync_on_close = true
ignore_metadata_errors = false
fuse_debug_io = false
```

### Umgebungsvariablen

- `RUST_LOG` (Standard: `info`, z. B. `RUST_LOG=debug` oder `RUST_LOG=info,internxt_drive_headless::fuse::io=debug`)
- `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET_FILE`, `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET` (externes Secret für Format-B-Credentials-Dateien)
- `NEW_DRIVE_URL`, `BRIDGE_URL`, `INTERNXT_DESKTOP_HEADER_KEY`, `APP_CRYPTO_SECRET` / `CRYPTO_KEY`, `NEW_CRYPTO_KEY`
- `MCP_TRANSPORT`, `MCP_BIND`, `MCP_AUTH_TOKEN`, `MCP_NO_AUTH`, `MCP_ALLOWED_HOSTS`, `MCP_ENABLE_WRITING`, `MCP_ALLOW_DESTRUCTIVE`, `MCP_MAX_READ_BYTES`, `MCP_NO_SYNC`, `WORKSPACE`

---

## Systemd-Service (Dauerbetrieb im Hintergrund)

Für den Dauerbetrieb über `systemd` (sowohl für den FUSE-Mount als auch für den HTTP-MCP-Server) liegen unter [`systemd/`](./systemd) fertige Unit-Dateien für manuelle Installationen bereit; bei Installation per `.deb`/`.rpm` werden feste System-Units automatisch eingerichtet:

- [`systemd/internxt-drive-headless-mount.service`](./systemd/internxt-drive-headless-mount.service) – Mount-User-Service (`systemctl --user`, empfohlen bei manueller Installation)
- [`systemd/internxt-drive-headless-mount@.service`](./systemd/internxt-drive-headless-mount@.service) – Mount-System-Template-Unit (`systemctl enable --now internxt-drive-headless-mount@<user>.service`)
- [`systemd/mount.env.example`](./systemd/mount.env.example) – Optionale Mount-Umgebungskonfiguration (`MOUNTPOINT`, `GLOBAL_ARGS`, `MOUNT_ARGS`, `RUST_LOG`)
- [`systemd/internxt-drive-headless-mcp.service`](./systemd/internxt-drive-headless-mcp.service) – HTTP-MCP-Server-User-Service (`systemctl --user`)
- [`systemd/internxt-drive-headless-mcp@.service`](./systemd/internxt-drive-headless-mcp@.service) – HTTP-MCP-Server-System-Template-Unit (`systemctl enable --now internxt-drive-headless-mcp@<user>.service`)
- [`systemd/mcp.env.example`](./systemd/mcp.env.example) – MCP-Umgebungskonfiguration (`MCP_AUTH_TOKEN`, `MCP_BIND`, `MCP_ALLOWED_HOSTS`, `MCP_ENABLE_WRITING`, `MCP_ALLOW_DESTRUCTIVE`, `MCP_MAX_READ_BYTES`, `MCP_NO_SYNC`, `WORKSPACE`, `GLOBAL_ARGS`, `MCP_ARGS`, `RUST_LOG`)

> **Hinweis zu `--daemon` vs. `systemd`:** Die Units nutzen bewusst `Type=simple` **ohne** `--daemon`, weil `systemd` den Vordergrundprozess direkt verwaltet, bei Fehlern neu startet (`Restart=on-failure`) und die Logs automatisch im Journal (`journalctl`) ablegt.

### Paketierte System-Services (`.deb` / `.rpm` mit `User=internxt`)

Bei der Installation über `.deb` oder `.rpm` werden zwei feste System-Units unter `/usr/lib/systemd/system/` installiert, die unter dem dedizierten System-User `internxt` (`HOME=/var/lib/internxt-drive-headless`) laufen:
- `internxt-drive-headless-mount.service` (Konfiguration über `/etc/internxt-drive-headless/mount.env`, Standard-Mountpoint `/mnt/internxt`)
- `internxt-drive-headless-mcp.service` (Konfiguration über `/etc/internxt-drive-headless/mcp.env`, Standard-Bind `127.0.0.1:8080`)

```bash
# 1. Zugangsdaten für den User internxt anlegen (oder creds.json unter /etc/internxt-drive-headless/ mit 0640 root:internxt ablegen)
sudo -u internxt HOME=/var/lib/internxt-drive-headless internxt-drive-headless login

# 2. mount.env und/oder mcp.env anpassen (für MCP unbedingt MCP_AUTH_TOKEN setzen)
sudo "$EDITOR" /etc/internxt-drive-headless/mount.env
sudo "$EDITOR" /etc/internxt-drive-headless/mcp.env

# 3. Gewünschte(n) Dienst(e) aktivieren und starten
sudo systemctl enable --now internxt-drive-headless-mount.service
sudo systemctl enable --now internxt-drive-headless-mcp.service

# Status und Logs prüfen
sudo systemctl status internxt-drive-headless-mount.service internxt-drive-headless-mcp.service
sudo journalctl -u internxt-drive-headless-mount.service -u internxt-drive-headless-mcp.service -f
```

### User-Services einrichten (manuelle / Source-Installation)

```bash
# 1. Binary nach ~/.local/bin installieren
./assemble.sh --install

# 2. Unit-Dateien und Umgebungskonfigurationen installieren
mkdir -p ~/.config/systemd/user ~/.config/internxt-drive-headless ~/Internxt
cp systemd/internxt-drive-headless-mount.service systemd/internxt-drive-headless-mcp.service ~/.config/systemd/user/
cp systemd/mount.env.example ~/.config/internxt-drive-headless/mount.env
cp systemd/mcp.env.example ~/.config/internxt-drive-headless/mcp.env
chmod 0600 ~/.config/internxt-drive-headless/mcp.env
# Bei Nutzung des MCP-Service MCP_AUTH_TOKEN in ~/.config/internxt-drive-headless/mcp.env setzen

# 3. Dienste aktivieren und starten
systemctl --user daemon-reload
systemctl --user enable --now internxt-drive-headless-mount.service
systemctl --user enable --now internxt-drive-headless-mcp.service

# Optional für Headless-Server: Dienste auch ohne aktive Benutzer-Anmeldung laufen lassen
sudo loginctl enable-linger "$USER"

# Status und Logs prüfen
systemctl --user status internxt-drive-headless-mount.service internxt-drive-headless-mcp.service
journalctl --user -u internxt-drive-headless-mount.service -u internxt-drive-headless-mcp.service -f
```

### Systemweite Template-Services (manuelle Installation ohne Linger)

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

Die Compose-Konfiguration ist in Laufzeit und Build aufgeteilt:

- [`docker-compose.yml`](./docker-compose.yml) – Laufzeit für FUSE-Mount (`internxt-drive-headless`) und optionalen HTTP-MCP-Server (`internxt-drive-mcp`, Profil `mcp`)
- [`docker-compose.build.yml`](./docker-compose.build.yml) – lokaler Image-Build aus dem [`Dockerfile`](./Dockerfile)
- [`.env.example`](./.env.example) / [`.env.build.example`](./.env.build.example) – Vorlagen für `.env`

### Variante A: Image aus GHCR ziehen

```bash
cp .env.example .env
# INTERNXT_CREDS_FILE und INTERNXT_MOUNTPOINT in .env anpassen
docker compose up -d
# Optional: zusätzlich den HTTP-MCP-Server starten (erfordert MCP_AUTH_TOKEN in .env)
docker compose --profile mcp up -d
```

### Variante B: Image lokal bauen und starten

```bash
cp .env.build.example .env
podman compose -f docker-compose.yml -f docker-compose.build.yml up -d --build
```

---

## Troubleshooting

1. **`--allow-other` scheitert mit `fusermount3: option allow_other only allowed if 'user_allow_other' is set in /etc/fuse.conf`**
   In `/etc/fuse.conf` auf dem Host `user_allow_other` einkommentieren bzw. ergänzen (Root-Rechte erforderlich).

2. **`Transport endpoint is not connected` am Mountpoint**
   Tritt auf, wenn der FUSE-Prozess unerwartet beendet wurde, ohne sauber auszuhängen. Vor dem erneuten Mounten den verwaisten Mount lösen:
   ```bash
   fusermount3 -uz ~/Internxt
   ```

3. **Cloudflare-WAF-Blockade oder OPAQUE-/SSO-Konto beim Passwort-Login**
   Konten mit OPAQUE/SSO (oder durch Cloudflare WAF geblockter Passwort-Login) können nicht über `--credentials-file` oder E-Mail/Passwort eingeloggt werden. Im Browser unter `https://drive.internxt.com/login?universalLink=true` anmelden und die Callback-URL übergeben:
   ```bash
   internxt-drive-headless login --sso-url "internxt://login-success?..."
   ```

---

## Entwicklung & Tests

Siehe [CONTRIBUTING.md](./CONTRIBUTING.md), [SPEC.md](./SPEC.md) und [SECURITY.md](./SECURITY.md).

> **Transparenzhinweis (KI-gestützte Entwicklung):** Architektur, Spezifikation und Review sind menschlich gesteuert; ein großer Teil der Rust-Implementierung wurde agentisch erzeugt und über automatisierte Tests, striktes `clippy` sowie Praxisbetrieb verifiziert.

```bash
# Formatierungsprüfung
cargo fmt --all -- --check

# Strikte Clippy-Prüfung ohne Warnungen
cargo clippy --all-targets --locked -- -D warnings

# Alle Unit- und Mock-Integrationstests ausführen
cargo test --locked

# Komplett-Test + Release-Build via assemble.sh
./assemble.sh --test
```

---

## Danksagung / Credits

Diese eigenständige Rust-Implementierung orientiert sich am Protokoll und Client-Verhalten des offiziellen Open-Source-Referenzprojekts [`internxt/drive-desktop-linux`](https://github.com/internxt/drive-desktop-linux). Vielen Dank an das Internxt-Team für die Veröffentlichung als Open Source.

---

## Lizenz

Lizenziert unter der **GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)**. Siehe [LICENSE](./LICENSE).

