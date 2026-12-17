#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

BIN_NAME="internxt-drive-headless"
NFPM_IMAGE="${NFPM_IMAGE:-ghcr.io/goreleaser/nfpm:latest}"
OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist}"
BINARY_PATH=""
BUILD_IN_CONTAINER=0
VERSION=""

usage() {
    cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Builds .deb and .rpm packages (plus .sha256 checksums) for '$BIN_NAME' via nfpm.

Options:
  --binary <PATH>        Path to prebuilt x86_64 binary (default: <OUT_DIR>/$BIN_NAME)
  --build-in-container   Build the binary using Dockerfile (--target builder, rockylinux:9)
                         and extract it to <OUT_DIR>/$BIN_NAME before packaging
  --version <VER>        Package version (fallback: INTERNXT_DRIVE_HEADLESS_VERSION -> git tag -> Cargo.toml)
  --out <DIR>            Output directory (default: ./dist)
  -h, --help             Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --binary)
            if [[ $# -lt 2 ]]; then
                echo "Error: --binary requires a path argument." >&2
                exit 1
            fi
            BINARY_PATH="$2"
            shift 2
            ;;
        --build-in-container)
            BUILD_IN_CONTAINER=1
            shift
            ;;
        --version)
            if [[ $# -lt 2 ]]; then
                echo "Error: --version requires a value." >&2
                exit 1
            fi
            VERSION="$2"
            shift 2
            ;;
        --out)
            if [[ $# -lt 2 ]]; then
                echo "Error: --out requires a directory argument." >&2
                exit 1
            fi
            OUT_DIR="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

detect_container_engine() {
    if [[ -n "${CONTAINER_ENGINE:-}" ]]; then
        if ! command -v "$CONTAINER_ENGINE" >/dev/null 2>&1; then
            echo "Error: CONTAINER_ENGINE='$CONTAINER_ENGINE' not found." >&2
            exit 1
        fi
        printf '%s\n' "$CONTAINER_ENGINE"
        return
    fi
    if command -v podman >/dev/null 2>&1; then
        printf '%s\n' "podman"
    elif command -v docker >/dev/null 2>&1; then
        printf '%s\n' "docker"
    else
        return 1
    fi
}

resolve_version() {
    local v=""
    if [[ -n "$VERSION" ]]; then
        v="$VERSION"
    elif [[ -n "${INTERNXT_DRIVE_HEADLESS_VERSION:-}" ]]; then
        v="$INTERNXT_DRIVE_HEADLESS_VERSION"
    elif [[ -n "${CI_COMMIT_TAG:-}" ]]; then
        v="$CI_COMMIT_TAG"
    elif [[ "${GITHUB_REF_TYPE:-}" == "tag" && -n "${GITHUB_REF_NAME:-}" ]]; then
        v="$GITHUB_REF_NAME"
    elif command -v git >/dev/null 2>&1 && TAG_EXACT="$(git -C "$REPO_ROOT" describe --tags --exact-match HEAD 2>/dev/null)"; then
        v="$TAG_EXACT"
    else
        v="$(awk '
            /^\[workspace\.package\]/ { in_ws=1; next }
            /^\[/ { in_ws=0 }
            in_ws && /^[[:space:]]*version[[:space:]]*=/ {
                gsub(/.*=[[:space:]]*"/, "")
                gsub(/".*/, "")
                print
                exit
            }
        ' "$REPO_ROOT/Cargo.toml")"
    fi
    v="${v#v}"
    if [[ -z "$v" ]]; then
        echo "Error: Could not determine package version. Pass --version <VER>." >&2
        exit 1
    fi
    printf '%s\n' "$v"
}

PACKAGE_VERSION="$(resolve_version)"
mkdir -p "$OUT_DIR"
ABS_OUT_DIR="$(cd "$OUT_DIR" && pwd)"

TMP_STAGE="$(mktemp -d)"
BUILDER_CID=""
cleanup() {
    if [[ -n "$BUILDER_CID" ]]; then
        "$ENGINE" rm -f "$BUILDER_CID" >/dev/null 2>&1 || true
    fi
    rm -rf "$TMP_STAGE"
}
trap cleanup EXIT

if [[ "$BUILD_IN_CONTAINER" -eq 1 ]]; then
    if ! ENGINE="$(detect_container_engine)"; then
        echo "Error: --build-in-container requires 'podman' or 'docker'." >&2
        exit 1
    fi
    BUILDER_IMAGE="internxt-drive-headless-builder:packaging"
    echo "==> Building binary in container ($ENGINE, rockylinux:9, version $PACKAGE_VERSION)..."
    "$ENGINE" build \
        --target builder \
        --build-arg "INTERNXT_DRIVE_HEADLESS_VERSION=$PACKAGE_VERSION" \
        -t "$BUILDER_IMAGE" \
        -f "$REPO_ROOT/Dockerfile" \
        "$REPO_ROOT"

    BINARY_PATH="$ABS_OUT_DIR/$BIN_NAME"
    BUILDER_CID="$("$ENGINE" create "$BUILDER_IMAGE")"
    "$ENGINE" cp "$BUILDER_CID:/build/target/release/$BIN_NAME" "$BINARY_PATH"
    "$ENGINE" rm -f "$BUILDER_CID" >/dev/null
    BUILDER_CID=""
    chmod 0755 "$BINARY_PATH"
    if command -v strip >/dev/null 2>&1; then
        strip "$BINARY_PATH" || true
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$ABS_OUT_DIR" && sha256sum "$BIN_NAME" > "${BIN_NAME}.sha256")
    fi
fi

if [[ -z "$BINARY_PATH" ]]; then
    BINARY_PATH="$ABS_OUT_DIR/$BIN_NAME"
fi

if [[ ! -f "$BINARY_PATH" ]]; then
    echo "Error: Binary not found at '$BINARY_PATH'." >&2
    echo "Pass --binary <PATH> or --build-in-container." >&2
    exit 1
fi

ABS_BINARY_PATH="$(cd "$(dirname "$BINARY_PATH")" && pwd)/$(basename "$BINARY_PATH")"

render_nfpm_config() {
    local bin_path="$1"
    local dst_cfg="$2"
    local line
    : > "$dst_cfg"
    while IFS= read -r line || [[ -n "$line" ]]; do
        line="${line//\$\{PACKAGE_VERSION\}/$PACKAGE_VERSION}"
        line="${line//\$\{BINARY_PATH\}/$bin_path}"
        printf '%s\n' "$line" >> "$dst_cfg"
    done < "$REPO_ROOT/packaging/nfpm.yaml"
}

run_nfpm() {
    local packager="$1"
    if command -v nfpm >/dev/null 2>&1; then
        render_nfpm_config "$ABS_BINARY_PATH" "$TMP_STAGE/nfpm.yaml"
        (
            cd "$REPO_ROOT"
            nfpm package \
                --config "$TMP_STAGE/nfpm.yaml" \
                --packager "$packager" \
                --target "$TMP_STAGE"
        )
    else
        if ! ENGINE="$(detect_container_engine)"; then
            echo "Error: Neither 'nfpm' nor 'podman'/'docker' found." >&2
            exit 1
        fi
        render_nfpm_config "/tmp/$BIN_NAME" "$TMP_STAGE/nfpm.yaml"
        local engine_args=(
            run --rm
            -w /work
            -v "$REPO_ROOT:/work:ro"
            -v "$ABS_BINARY_PATH:/tmp/$BIN_NAME:ro"
            -v "$TMP_STAGE:/out"
        )
        if [[ "$ENGINE" == "podman" ]]; then
            engine_args+=(--security-opt label=disable)
        else
            engine_args+=(--user "$(id -u):$(id -g)")
        fi
        "$ENGINE" "${engine_args[@]}" \
            "$NFPM_IMAGE" package \
            --config /out/nfpm.yaml \
            --packager "$packager" \
            --target /out
    fi
}

echo "==> Packaging $BIN_NAME version $PACKAGE_VERSION (.deb, .rpm)..."
run_nfpm deb
run_nfpm rpm

shopt -s nullglob
BUILT_PKGS=("$TMP_STAGE"/*.deb "$TMP_STAGE"/*.rpm)
if [[ ${#BUILT_PKGS[@]} -eq 0 ]]; then
    echo "Error: No packages were generated by nfpm." >&2
    exit 1
fi

for pkg in "${BUILT_PKGS[@]}"; do
    pkg_name="$(basename "$pkg")"
    mv -f "$pkg" "$ABS_OUT_DIR/$pkg_name"
    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$ABS_OUT_DIR" && sha256sum "$pkg_name" > "${pkg_name}.sha256")
    fi
    echo "==> Created: $ABS_OUT_DIR/$pkg_name"
done
