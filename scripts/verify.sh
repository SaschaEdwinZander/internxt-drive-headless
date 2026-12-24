#!/usr/bin/env bash
set -euo pipefail

cargo fmt --all -- --check
./scripts/check-module-size.sh
./scripts/check-architecture.sh
cargo clippy --all-targets --locked -- -D warnings
cargo check --no-default-features --locked
cargo test --locked
