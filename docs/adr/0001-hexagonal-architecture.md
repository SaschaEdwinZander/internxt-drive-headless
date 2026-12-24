# ADR 0001: Hexagonal Architecture (Ports & Adapters)

- **Status:** Accepted
- **Date:** 2026-12-24

## Context

`internxt-drive-headless` exposes the same Internxt Drive backend through multiple entrypoints (CLI, Linux FUSE mount, MCP server, and future optional adapters such as WebDAV) while talking to multiple infrastructure concerns (Drive REST API, Storage Bridge, SQLite metadata index, local credentials/cache/staging).

Without an explicit boundary description, new adapters or cross-cutting logic tend to leak into the composition root (`src/`) or introduce direct dependencies between adapters and concrete implementations.

## Decision

This repository uses a **workspace-crate variant of Hexagonal Architecture (Ports & Adapters)**, enforced at compile time via Cargo crate boundaries:

- **Domain & Ports (`crates/drive-api`):**
  - Domain models (`domain_model`), API DTOs (`api_dto`), crypto primitives (`crypto`), error types (`app_error`), path helpers (`drive_path`), JWT helpers (`jwt_token`), and config (`app_config`).
  - **Inbound (driving) service traits** under `service/`: `AuthService`, `CredentialsFileService`, `DriveService`, `SyncService`, `MountService`, `WorkspaceService`, `BackupService`, `TrashService`.
  - **Outbound (driven) port traits** at crate root: `DriveClient`, `StorageBridge`, `MetadataRepository`, `CredentialsStore`, `CredentialsFileStore`, `BlockCache`, `WriteStaging`.
  - Has **no** dependency on concrete I/O, HTTP, database, or adapter crates.
- **Application Core (`crates/drive-impl`):**
  - Implements inbound service traits against `drive-api` outbound ports.
  - Production dependencies are restricted to `drive-api` (plus utility crates such as `async-trait`, `tokio`, `chrono`, `tracing`, `tempfile`). Never depends on driven or driving adapter crates outside `[dev-dependencies]`.
- **Driven Adapters — Outbound (`crates/drive-http-impl`, `crates/drive-sqlite-impl`, `crates/drive-storage-impl`):**
  - Implement `drive-api` outbound port traits only.
  - Never depend on `drive-impl` or driving adapter crates outside `[dev-dependencies]`.
- **Driving Adapters — Inbound (`crates/drive-fuse-impl`, `crates/drive-mcp-impl`, `crates/drive-webdav-impl`):**
  - Translate external protocols (FUSE, MCP `stdio`/`http`, WebDAV — optional Cargo feature, enabled by default) into calls on `drive-api` ports.
  - Never depend on `drive-impl` or driven adapter crates outside `[dev-dependencies]`.
- **Composition Root (`src/`):**
  - Holds CLI parsing (`cli_args.rs`), subcommand dispatch (`commands/`), daemon lifecycle (`daemon_process.rs`), and dependency wiring (`app_wiring.rs`).
  - Must **not** contain business logic, implementations of `drive-api` service traits, or service decorators; those belong in `crates/drive-impl`.

## Dependency Direction

```mermaid
flowchart LR
    CR["src/ (Composition Root)"]
    FUSE["drive-fuse-impl (Driving)"]
    MCP["drive-mcp-impl (Driving)"]
    WEBDAV["drive-webdav-impl (Driving)"]
    IMPL["drive-impl (Application Core)"]
    API["drive-api (Domain & Ports)"]
    HTTP["drive-http-impl (Driven)"]
    SQLITE["drive-sqlite-impl (Driven)"]
    STORAGE["drive-storage-impl (Driven)"]

    CR --> FUSE
    CR --> MCP
    CR --> WEBDAV
    CR --> IMPL
    CR --> HTTP
    CR --> SQLITE
    CR --> STORAGE
    CR --> API

    FUSE --> API
    MCP --> API
    WEBDAV --> API
    IMPL --> API
    HTTP --> API
    SQLITE --> API
    STORAGE --> API
```

### Allowed vs. Forbidden Dependencies (Production `[dependencies]`)

| Crate / Layer | Allowed Workspace Deps | Forbidden Workspace Deps |
|---|---|---|
| `drive-api` | *(none)* | All other workspace crates |
| `drive-impl` | `drive-api` | All driven and driving adapter crates |
| Driven adapters (`drive-http-impl`, `drive-sqlite-impl`, `drive-storage-impl`) | `drive-api` | `drive-impl`, other adapters |
| Driving adapters (`drive-fuse-impl`, `drive-mcp-impl`, `drive-webdav-impl`, future adapters) | `drive-api` | `drive-impl`, driven adapters, other driving adapters |
| `src/` (composition root) | All workspace crates (for wiring only) | Must not implement domain/service traits or decorators |

*Note:* `[dev-dependencies]` may pull in sibling adapters to build end-to-end integration tests with `wiremock` or in-memory SQLite.

## Consequences

- Adding a new driving adapter (e.g., WebDAV) requires only a new crate depending on `drive-api` plus minimal wiring in `src/` (optionally gated behind a Cargo feature flag).
- Core business logic stays testable with lightweight mocks or in-memory adapters.
- Reviewers check `Cargo.toml` dependency edges and `src/` additions against the table above.
