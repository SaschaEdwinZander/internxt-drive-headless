#!/usr/bin/env bash
set -euo pipefail

# Enforces a production-line ceiling per Rust source file (lines before the
# first top-level `#[cfg(test)]` attribute) to prevent god classes.
# See docs/adr/0002-modular-services-no-god-classes.md.
#
# Ratchet rule: LEGACY_LIMITS may only shrink or lose entries as files are
# decomposed. Do not raise existing ceilings or add new files here.

DEFAULT_LIMIT=450

declare -A LEGACY_LIMITS=(
    ["crates/drive-fuse-impl/src/fuse_file_ops.rs"]=1298
    ["crates/drive-impl/src/drive_service_impl.rs"]=1033
    ["crates/drive-storage-impl/src/fs_write_staging.rs"]=708
    ["crates/drive-http-impl/src/client/mod.rs"]=669
    ["crates/drive-webdav-impl/src/tests.rs"]=641
    ["crates/drive-mcp-impl/src/mcp_tool_handlers.rs"]=617
    ["crates/drive-sqlite-impl/src/sqlite_metadata_repository.rs"]=524
    ["crates/drive-fuse-impl/src/fuse_directory_ops.rs"]=513
    ["crates/drive-http-impl/src/bridge/bridge_upload.rs"]=474
    ["crates/drive-fuse-impl/src/fuse_filesystem.rs"]=471
    ["crates/drive-webdav-impl/src/fs.rs"]=456
)

count_production_lines() {
    awk '
        /^#\[cfg\(test\)\]/ { exit }
        { count++ }
        END { print count + 0 }
    ' "$1"
}

status=0

while IFS= read -r -d '' file; do
    rel="${file#./}"
    lines="$(count_production_lines "$rel")"
    limit="${LEGACY_LIMITS[$rel]:-$DEFAULT_LIMIT}"

    if (( lines > limit )); then
        if [[ -v "LEGACY_LIMITS[$rel]" ]]; then
            echo "ERROR: $rel has $lines production lines (legacy ratchet ceiling: $limit)." >&2
            echo "       Decompose new functionality into a focused submodule instead of growing this file." >&2
        else
            echo "ERROR: $rel has $lines production lines (limit: $limit)." >&2
            echo "       Split this module by cohesive responsibility (see docs/adr/0002-modular-services-no-god-classes.md)." >&2
        fi
        status=1
    fi
done < <(find src crates -type f -name '*.rs' -print0 | sort -z)

exit "$status"
