# Contributing to `internxt-drive-headless`

Thank you for your interest in contributing! This project is maintained on a best-effort basis.

## Architecture & Protocol Reference

Before making protocol or architectural changes, please read the technical specification in [SPEC.md](./SPEC.md), which documents the Internxt API protocol, encryption formats, and workspace crate boundaries.

## Development Setup

- **Rust MSRV:** 1.94+ (Edition 2024)
- **System dependencies:** Linux with a C compiler (`gcc`/`cc`) for bundled `sqlite3`, plus `fuse3` / `fusermount3` at runtime for FUSE mounts.

## Verification Checklist

Before submitting changes, ensure all checks pass:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
./assemble.sh --test
```

Optionally, install the included local pre-commit hooks (`.pre-commit-config.yaml`) to run formatting, Clippy, ShellCheck, and YAML/TOML checks automatically before each commit:

```bash
pre-commit install
```

## Guidelines

- **Small, focused, self-understood PRs:** Please keep pull requests small, focused, and limited to changes you have personally reviewed, tested, and fully understand. For larger changes or new features, please open an issue first to discuss the approach before investing time in an implementation.
- Include unit tests (and wiremock integration tests where applicable) for behavioral changes.
- Keep documentation in [README.md](./README.md) (English) and [README.de.md](./README.de.md) (German) in sync when adding or changing user-facing features.
- Never commit real credentials, tokens, or personal data.

## License

By contributing to `internxt-drive-headless`, you agree that your contributions will be licensed under the **GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)**.
