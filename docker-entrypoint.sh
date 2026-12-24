#!/usr/bin/env bash
set -euo pipefail

CREDS_FILE="${CREDS_FILE:-/root/.config/internxt-drive-headless/creds.json}"
MOUNTPOINT="${MOUNTPOINT:-/root/internxt}"
ALLOW_OTHER="${ALLOW_OTHER:-true}"
AUTO_UNMOUNT="${AUTO_UNMOUNT:-true}"
NO_BACKUPS="${NO_BACKUPS:-false}"
WORKSPACE="${WORKSPACE:-}"
STAGING_DIR="${STAGING_DIR:-}"
STAGING_MAX_BYTES="${STAGING_MAX_BYTES:-}"
UPLOAD_CONCURRENCY="${UPLOAD_CONCURRENCY:-}"
UPLOAD_MAX_RETRIES="${UPLOAD_MAX_RETRIES:-}"
UPLOAD_RETRY_BACKOFF_MS="${UPLOAD_RETRY_BACKOFF_MS:-}"
UPLOAD_TIMEOUT_SECS="${UPLOAD_TIMEOUT_SECS:-}"
SYNC_ON_CLOSE="${SYNC_ON_CLOSE:-}"
IGNORE_METADATA_ERRORS="${IGNORE_METADATA_ERRORS:-false}"
FUSE_DEBUG_IO="${FUSE_DEBUG_IO:-false}"

case "${1:-}" in
    -h|--help|-V|--version|help|create-credentials-file)
        exec /usr/local/bin/internxt-drive-headless "$@"
        ;;
esac

for arg in "$@"; do
    case "$arg" in
        -h|--help|-V|--version)
            exec /usr/local/bin/internxt-drive-headless "$@"
            ;;
    esac
done

# Check if --credentials-file was passed explicitly; otherwise enforce CREDS_FILE
EXPLICIT_CREDS=""
EXPECT_CREDS_VALUE=0
for arg in "$@"; do
    if [[ "$EXPECT_CREDS_VALUE" -eq 1 ]]; then
        EXPLICIT_CREDS="$arg"
        EXPECT_CREDS_VALUE=0
        continue
    fi
    case "$arg" in
        --credentials-file)
            EXPECT_CREDS_VALUE=1
            ;;
        --credentials-file=*)
            EXPLICIT_CREDS="${arg#--credentials-file=}"
            ;;
    esac
done

REQUIRED_CREDS="${EXPLICIT_CREDS:-$CREDS_FILE}"
if [[ ! -f "$REQUIRED_CREDS" || ! -s "$REQUIRED_CREDS" ]]; then
    echo "Error: Required credentials file '$REQUIRED_CREDS' is missing or empty." >&2
    echo "Please mount creds.json, e.g.: -v /path/to/creds.json:/root/.config/internxt-drive-headless/creds.json:ro" >&2
    exit 1
fi

if [[ ${INTERNXT_SHARED_VOLUME:-} == 1 ]]; then
    umask 007
    data="$HOME/.local/share/internxt-drive-headless"
    if [[ $EUID == 0 ]]; then
        mkdir -p "$data/locks"
        touch "$data/drive.db"
        chown -h 10001:10001 "$data" "$data/locks" "$data/drive.db"
        chmod 2770 "$data" "$data/locks"
        chmod 660 "$data/drive.db"
        if [[ -f "$data/credentials.json" ]]; then
            chown -h 10001:10001 "$data/credentials.json"
        fi
    fi
fi

if [[ $# -eq 1 && $1 == webdav ]]; then
    args=(--credentials-file "$REQUIRED_CREDS" webdav)
    if [[ -n "$WORKSPACE" ]]; then
        args+=(--workspace "$WORKSPACE")
    fi
    exec /usr/local/bin/internxt-drive-headless "${args[@]}"
fi

if [[ $# -eq 0 || ( $# -eq 1 && "$1" == "mount" ) ]]; then
    mkdir -p "$MOUNTPOINT"
    args=(--credentials-file "$REQUIRED_CREDS" mount)
    if [[ "$ALLOW_OTHER" == "true" || "$ALLOW_OTHER" == "1" ]]; then
        args+=(--allow-other)
    fi
    if [[ "$AUTO_UNMOUNT" == "true" || "$AUTO_UNMOUNT" == "1" ]]; then
        args+=(--auto-unmount)
    fi
    if [[ "$NO_BACKUPS" == "true" || "$NO_BACKUPS" == "1" ]]; then
        args+=(--no-backups)
    fi
    if [[ -n "$WORKSPACE" ]]; then
        args+=(--workspace "$WORKSPACE")
    fi
    if [[ -n "$STAGING_DIR" ]]; then
        mkdir -p "$STAGING_DIR"
        args+=(--staging-dir "$STAGING_DIR")
    fi
    if [[ -n "$STAGING_MAX_BYTES" ]]; then
        args+=(--staging-max-bytes "$STAGING_MAX_BYTES")
    fi
    if [[ -n "$UPLOAD_CONCURRENCY" ]]; then
        args+=(--upload-concurrency "$UPLOAD_CONCURRENCY")
    fi
    if [[ -n "$UPLOAD_MAX_RETRIES" ]]; then
        args+=(--upload-max-retries "$UPLOAD_MAX_RETRIES")
    fi
    if [[ -n "$UPLOAD_RETRY_BACKOFF_MS" ]]; then
        args+=(--upload-retry-backoff-ms "$UPLOAD_RETRY_BACKOFF_MS")
    fi
    if [[ -n "$UPLOAD_TIMEOUT_SECS" ]]; then
        args+=(--upload-timeout-secs "$UPLOAD_TIMEOUT_SECS")
    fi
    case "$SYNC_ON_CLOSE" in
        true|1)
            args+=(--sync-on-close=true)
            ;;
        false|0)
            args+=(--sync-on-close=false)
            ;;
    esac
    if [[ "$IGNORE_METADATA_ERRORS" == "true" || "$IGNORE_METADATA_ERRORS" == "1" ]]; then
        args+=(--ignore-metadata-errors)
    fi
    if [[ "$FUSE_DEBUG_IO" == "true" || "$FUSE_DEBUG_IO" == "1" ]]; then
        args+=(--fuse-debug-io)
    fi
    args+=("$MOUNTPOINT")
    exec /usr/local/bin/internxt-drive-headless "${args[@]}"
fi

if [[ -n "$EXPLICIT_CREDS" ]]; then
    exec /usr/local/bin/internxt-drive-headless "$@"
fi

exec /usr/local/bin/internxt-drive-headless --credentials-file "$CREDS_FILE" "$@"
