#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

BIN_NAME="internxt-drive-headless"
OUT_DIR="${OUT_DIR:-$SCRIPT_DIR/dist}"
INSTALL_DIR="${INSTALL_DIR:-$HOME/.local/bin}"
RUN_TESTS=0
DO_INSTALL=0
DO_STRIP=1

usage() {
    cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Builds the release binary of '$BIN_NAME' and writes it to '$OUT_DIR'.

Options:
  --test            Run 'cargo test --locked' before building
  --install         Install the built binary into '$INSTALL_DIR'
  --out <DIR>       Output directory (default: ./dist)
  --install-dir <D> Target directory for --install (default: ~/.local/bin)
  --no-strip        Do not strip debug symbols with 'strip'
  -h, --help        Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --test)
            RUN_TESTS=1
            shift
            ;;
        --install)
            DO_INSTALL=1
            shift
            ;;
        --out)
            OUT_DIR="$2"
            shift 2
            ;;
        --install-dir)
            INSTALL_DIR="$2"
            shift 2
            ;;
        --no-strip)
            DO_STRIP=0
            shift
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

for cmd in cargo cc; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "Error: '$cmd' not found. Please install it first." >&2
        exit 1
    fi
done

if ! command -v fusermount3 >/dev/null 2>&1 && ! command -v fusermount >/dev/null 2>&1; then
    echo "Note: 'fusermount3' not found (fuse3 is required at runtime for 'mount')." >&2
fi

if [[ -z "${INTERNXT_DRIVE_HEADLESS_VERSION:-}" ]]; then
    if [[ -n "${CI_COMMIT_TAG:-}" ]]; then
        INTERNXT_DRIVE_HEADLESS_VERSION="${CI_COMMIT_TAG#v}"
    elif [[ "${GITHUB_REF_TYPE:-}" == "tag" && -n "${GITHUB_REF_NAME:-}" ]]; then
        INTERNXT_DRIVE_HEADLESS_VERSION="${GITHUB_REF_NAME#v}"
    elif command -v git >/dev/null 2>&1 && TAG_EXACT="$(git describe --tags --exact-match HEAD 2>/dev/null)"; then
        INTERNXT_DRIVE_HEADLESS_VERSION="${TAG_EXACT#v}"
    fi
fi
if [[ -n "${INTERNXT_DRIVE_HEADLESS_VERSION:-}" ]]; then
    export INTERNXT_DRIVE_HEADLESS_VERSION
    echo "==> Build version: $INTERNXT_DRIVE_HEADLESS_VERSION"
fi

if [[ "$RUN_TESTS" -eq 1 ]]; then
    echo "==> Running unit & integration tests..."
    cargo test --locked
fi

echo "==> Building release binary ($BIN_NAME)..."
cargo build --release --locked

SRC_BIN="$SCRIPT_DIR/target/release/$BIN_NAME"
if [[ ! -f "$SRC_BIN" ]]; then
    echo "Error: Built binary not found at $SRC_BIN" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"
DEST_BIN="$OUT_DIR/$BIN_NAME"
cp -f "$SRC_BIN" "$DEST_BIN"
chmod 755 "$DEST_BIN"

if [[ "$DO_STRIP" -eq 1 ]] && command -v strip >/dev/null 2>&1; then
    echo "==> Stripping symbols..."
    strip "$DEST_BIN"
fi

if command -v sha256sum >/dev/null 2>&1; then
    (cd "$OUT_DIR" && sha256sum "$BIN_NAME" > "${BIN_NAME}.sha256")
fi

SIZE_HUMAN="$(du -h "$DEST_BIN" | cut -f1)"
echo "==> Done: $DEST_BIN ($SIZE_HUMAN)"

if [[ "$DO_INSTALL" -eq 1 ]]; then
    mkdir -p "$INSTALL_DIR"
    cp -f "$DEST_BIN" "$INSTALL_DIR/$BIN_NAME"
    chmod 755 "$INSTALL_DIR/$BIN_NAME"
    echo "==> Installed to: $INSTALL_DIR/$BIN_NAME"
fi
