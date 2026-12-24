# Coding Standards

Review checklist for pull requests and diff reviews in `internxt-drive-headless`. Mechanical checks (`cargo fmt`, `cargo clippy`, `scripts/check-module-size.sh`, `scripts/check-architecture.sh`, `cargo deny`, `shellcheck`) run automatically; this document covers the judgement calls reviewers enforce.

## 1. Hexagonal Architecture Variant

Follow [ADR 0001: Hexagonal Architecture](docs/adr/0001-hexagonal-architecture.md).

- Keep production `[dependencies]` aligned with the crate boundary table:
  - `drive-api` depends on no other workspace crate.
  - `drive-impl` depends only on `drive-api`.
  - Driven and driving adapters depend only on `drive-api` (sibling adapters belong in `[dev-dependencies]` only).
- Keep `src/` strictly a **composition root**: CLI parsing, dispatch, daemon lifecycle, and dependency wiring. Place business logic, `drive-api` service trait implementations, and service decorators in `crates/drive-impl`.
- Avoid adding `async-trait` or domain orchestration logic to the root binary crate when it belongs in `drive-impl`.

## 2. Modularity & Anti-God-Class Rules

Follow [ADR 0002: Modular Services and Anti-God-Class Guardrails](docs/adr/0002-modular-services-no-god-classes.md).

- Never append new multi-step use cases to an existing service or adapter file that is already near or above 450 production lines. Extract a focused submodule grouped by cohesive responsibility (e.g., transfer/copy/move ops, path validation, metadata mapping, read path, write/staging path).
- Do not raise ceilings in `scripts/check-module-size.sh` or add new legacy exceptions; lower ceilings when refactoring existing large files.
- Prefer standard Rust module declarations (`mod foo;` in `lib.rs`/`mod.rs`) over `#[path = "..."]` indirection.
- Keep test modules focused and split very large test suites into submodule files when readability drops.
- Target function length `<= 80` lines and cognitive complexity `<= 25` (`clippy.toml` holds these advisory thresholds for pedantic/nursery lints not enabled globally yet; check on demand with `cargo clippy --lib --bins --locked -- -W clippy::too_many_lines -W clippy::cognitive_complexity`).

## 3. Concurrency, Locking & Resource Discipline

- **Narrow lock scopes:** Hold process and scope locks only around local state transitions and metadata commits — never across long-running network I/O (uploads, downloads, or recursive directory transfers).
- **Bounded lock acquisition:** Centralize lock-acquisition helpers and enforce timeouts or cancellation instead of duplicating unbounded `loop { try_lock; sleep }` polls across crates.
- **Shared credential lifecycle:** Long-lived adapters must share `Arc<RwLock<StoredCredentials>>` with the token refresher rather than cloning static `StoredCredentials` snapshots.
- **Staging discipline:** Route file copies and buffered transfers through `WriteStaging` (respecting `StagingQuota`) instead of unbounded tempfiles in `/tmp`.

## 4. Dependency & Packaging Hygiene

- **Workspace dependency alignment:** Keep major versions aligned across `Cargo.toml` and `crates/*/Cargo.toml` (avoid introducing duplicate major versions of shared crates such as `base64`, `sha2`, `tokio`, or `axum`).
- **Adapter/service parity:** When adding a new user-facing adapter or service, keep all distribution surfaces in sync: `systemd/`, `packaging/` (`nfpm.yaml`, `systemd/`, `config/`, `scripts/`), `.env.example`, `docker-compose.yml`, `Dockerfile`, and smoke tests in `.github/workflows/ci.yml`.
- **Feature-gated adapters:** Verify optional adapters build both with default features and with `--no-default-features --locked`.
