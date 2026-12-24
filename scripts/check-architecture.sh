#!/usr/bin/env bash
set -euo pipefail

# Enforces hexagonal crate boundaries (docs/adr/0001-hexagonal-architecture.md)
# and aligned version requirements for shared direct production dependencies.

cargo metadata --no-deps --format-version 1 | python3 -c '
import json
import sys

ALLOWED_WORKSPACE_DEPS = {
    "drive-api": set(),
    "drive-impl": {"drive-api"},
    "drive-http-impl": {"drive-api"},
    "drive-sqlite-impl": {"drive-api"},
    "drive-storage-impl": {"drive-api"},
    "drive-fuse-impl": {"drive-api"},
    "drive-mcp-impl": {"drive-api"},
    "drive-webdav-impl": {"drive-api"},
    "internxt-drive-headless": None,  # composition root may depend on all workspace crates
}

SHARED_CRATES = {
    "base64",
    "sha2",
    "tokio",
    "axum",
    "reqwest",
    "serde",
    "chrono",
    "tempfile",
    "fuser",
}

metadata = json.load(sys.stdin)
packages = metadata["packages"]
workspace_names = {pkg["name"] for pkg in packages}
errors = []
shared_reqs = {}

for pkg in sorted(packages, key=lambda p: p["name"]):
    name = pkg["name"]
    if name not in ALLOWED_WORKSPACE_DEPS:
        errors.append(
            f"Unknown workspace crate {name!r}; add it to ALLOWED_WORKSPACE_DEPS in scripts/check-architecture.sh"
        )
        continue

    allowed = ALLOWED_WORKSPACE_DEPS[name]
    for dep in pkg["dependencies"]:
        if dep.get("kind") is not None:
            continue
        dep_name = dep["name"]
        if dep_name in workspace_names and allowed is not None and dep_name not in allowed:
            allowed_desc = sorted(allowed) or "none"
            errors.append(
                f"Disallowed production dependency: {name} -> {dep_name} "
                f"(allowed: {allowed_desc}; see docs/adr/0001-hexagonal-architecture.md)"
            )
        if dep_name in SHARED_CRATES:
            shared_reqs.setdefault(dep_name, {}).setdefault(dep["req"], []).append(name)

for crate, reqs in sorted(shared_reqs.items()):
    if len(reqs) > 1:
        details = ", ".join(f"{req} ({sorted(owners)})" for req, owners in sorted(reqs.items()))
        errors.append(f"Misaligned production version requirements for {crate}: {details}")

if errors:
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    sys.exit(1)
'
