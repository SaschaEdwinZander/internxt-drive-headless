# ADR 0002: Modular Services and Anti-God-Class Guardrails

- **Status:** Accepted
- **Date:** 2026-12-24

## Context

In the past, oversized files and god classes in this repository were actively dismantled so that each service and adapter stayed understandable and reviewable. Without explicit size guardrails and written module boundaries, contributors and coding agents naturally follow the shape of the largest existing files and keep appending new use cases to them (for example, adding multi-step transfer operations directly onto `DriveServiceImpl` or mixing protocol, validation, reading, and metadata mapping inside one adapter file).

## Decision

1. **One cohesive responsibility per module/file.**
   Keep each `.rs` file focused on a single concern or cohesive operation group.
2. **Production code size limits:**
   - **New `.rs` files:** at most **450 production lines** (lines before the top-level `#[cfg(test)]` module).
   - **Functions:** target **<= 80 lines** and cognitive complexity **<= 25** (advisory thresholds in [`clippy.toml`](../../clippy.toml); pedantic/nursery lints are allow-by-default and checked on demand with `cargo clippy --lib --bins --locked -- -W clippy::too_many_lines -W clippy::cognitive_complexity`).
3. **Decompose instead of appending:**
   - When adding a new operation or use case to an existing service or adapter that is already near or above 450 production lines, extract a focused submodule rather than appending to the existing file (for example, `drive_service/move_ops.rs` and `drive_service/copy_ops.rs` instead of growing `drive_service_impl.rs`).
   - Split adapter crates along natural seams: protocol/HTTP wiring, path & security validation, metadata/ETag mapping, read path, and write/staging path.
   - Declare submodules cleanly from `mod.rs` / `lib.rs` (avoid `#[path = "..."]` module hacks).
4. **Deterministic ratchet for legacy files:**
   - Existing files on `main` that exceed 450 production lines are explicitly listed in `scripts/check-module-size.sh` with their current production line count as a ceiling.
   - Ceilings may only **shrink** as legacy files are refactored — never raise an existing ceiling or add new entries to bypass the limit.
   - `scripts/check-module-size.sh` runs in CI (`.github/workflows/ci.yml`) on every pull request.

## Consequences

- Large legacy files (`fuse_file_ops.rs`, `client/mod.rs`, `fs_write_staging.rs`, `mcp_tool_handlers.rs`, `drive_service_impl.rs`, `fuse_directory_ops.rs`, `bridge_upload.rs`, `sqlite_metadata_repository.rs`) cannot grow further silently.
- New adapters and service extensions stay small, focused, and easier to review and test.
- Mechanical size violations fail deterministically in CI rather than relying on manual memory during review.
