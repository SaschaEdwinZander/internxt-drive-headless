# Changelog

> [!NOTE]
> This file is archived and no longer manually maintained since `v0.5.0`.
> Release notes are now generated automatically via [`git-cliff`](https://git-cliff.org/) (configured in [`cliff.toml`](cliff.toml)) and published on the [GitHub Releases](https://github.com/SaschaEdwinZander/internxt-drive-headless/releases) page.

All notable changes to this project up to `0.4.0` were documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.0] - 2026-12-09

### Changed (Breaking)
- Renamed the project, Cargo package, CLI binary, and MCP server identity from `drive-headless` to `internxt-drive-headless`.
- Updated XDG directories from `drive-headless` to `internxt-drive-headless`.
- Renamed environment variables from `DRIVE_HEADLESS_*` to `INTERNXT_DRIVE_HEADLESS_*`.
- Renamed systemd service units to `internxt-drive-headless-mount.service` and `internxt-drive-headless-mount@.service`.
- Renamed FUSE I/O tracing target from `drive_headless::fuse::io` to `internxt_drive_headless::fuse::io`.
- Refactored Rust module and file names across all workspace crates to unambiguous, descriptive Clean Code names.

### Added
- Public open-source release under `AGPL-3.0-or-later` with explicit MSRV (`rust-version = "1.85"`).
- Hardened `--credentials-file` support: backward-compatible Format A, separated-secret Format B (`--omit-secret`, `--credentials-secret-file`, `INTERNXT_DRIVE_HEADLESS_CREDENTIALS_SECRET*`), and plaintext Format C for `systemd-creds` / Docker Secrets.
- Atomic `0600` credential file writes (`temp` + `fsync` + `rename`) and Unix permission warnings on load.
- Hardened Docker Compose MCP service (`MCP_TRANSPORT=http`, `127.0.0.1` binding, `cap_drop: [ALL]`, `no-new-privileges:true`).
- GitHub Actions CI (`ci.yml` with `fmt`, `clippy`, `test`, `cargo-audit`, and Docker build check), automated binary & GHCR container release workflow (`release.yml`), and Dependabot configuration.
- Full bilingual documentation (`README.md` in English, `README.de.md` in German) plus `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `SPEC.md`, and GitHub issue/PR templates.

## [0.3.0] - 2026-11-28

### Added
- Hardened FUSE mount with staging directory & quota backpressure, retry backoff, upload timeouts, `sync-on-close`, metadata error tolerance, and structured FUSE I/O diagnostics (`--fuse-debug-io`).
- Systemd user and system template service units.
- Split runtime and build Docker Compose files with environment templates.

## [0.2.3] - 2026-11-24

### Fixed
- Handled null fields in sync DTOs and truncated JSON parse error previews.

## [0.2.2] - 2026-11-23

### Fixed
- Defaulted initial sync `updatedAt` to the Unix epoch ISO 8601 timestamp.

## [0.2.1] - 2026-11-22

### Added
- Injected release tag version into CLI `-V` and container builds.
- Documented MCP server in CLI help and allowed subcommand `--help` in containers.
