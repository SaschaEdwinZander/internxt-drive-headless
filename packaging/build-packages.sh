#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

BIN_NAME="internxt-drive-headless"
APPIMAGE_ID="io.github.saschaedwinzander.internxt-drive-headless"
NFPM_IMAGE="${NFPM_IMAGE:-ghcr.io/goreleaser/nfpm:latest}"
APPIMAGE_BUILDER_IMAGE="${APPIMAGE_BUILDER_IMAGE:-internxt-drive-headless-appimage-builder:packaging}"
OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist}"
BINARY_PATH=""
BUILD_IN_CONTAINER=0
VERSION=""
FORMATS="deb,rpm,archlinux,appimage"

usage() {
    cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Builds .deb, .rpm, Arch Linux (.pkg.tar.zst), and .AppImage packages (plus .sha256 checksums and .zsync) for '$BIN_NAME'.

Options:
  --binary <PATH>        Path to prebuilt x86_64 binary (default: <OUT_DIR>/$BIN_NAME)
  --build-in-container   Build the binary using Dockerfile (--target builder, rockylinux:9)
                         and extract it to <OUT_DIR>/$BIN_NAME before packaging
  --formats <LIST>       Comma-separated list of formats: deb,rpm,archlinux,appimage
                         (default: deb,rpm,archlinux,appimage; 'arch' is accepted as alias)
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
        --formats)
            if [[ $# -lt 2 ]]; then
                echo "Error: --formats requires a comma-separated value (e.g. deb,rpm,appimage)." >&2
                exit 1
            fi
            FORMATS="$2"
            shift 2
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

BUILD_DEB=0
BUILD_RPM=0
BUILD_ARCHLINUX=0
BUILD_APPIMAGE=0

IFS=',' read -r -a FORMAT_LIST <<< "$FORMATS"
for fmt in "${FORMAT_LIST[@]}"; do
    case "$fmt" in
        deb)
            BUILD_DEB=1
            ;;
        rpm)
            BUILD_RPM=1
            ;;
        arch|archlinux)
            BUILD_ARCHLINUX=1
            ;;
        appimage)
            BUILD_APPIMAGE=1
            ;;
        "")
            ;;
        *)
            echo "Error: Unknown format '$fmt'. Supported formats: deb, rpm, archlinux, appimage." >&2
            exit 1
            ;;
    esac
done

if [[ "$BUILD_DEB" -eq 0 && "$BUILD_RPM" -eq 0 && "$BUILD_ARCHLINUX" -eq 0 && "$BUILD_APPIMAGE" -eq 0 ]]; then
    echo "Error: No package formats selected." >&2
    exit 1
fi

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
RELEASE_DATE="$(date -u +%Y-%m-%d)"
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

render_appdata_xml() {
    local src_xml="$1"
    local dst_xml="$2"
    local line
    : > "$dst_xml"
    while IFS= read -r line || [[ -n "$line" ]]; do
        line="${line//\$\{PACKAGE_VERSION\}/$PACKAGE_VERSION}"
        line="${line//\$\{RELEASE_DATE\}/$RELEASE_DATE}"
        printf '%s\n' "$line" >> "$dst_xml"
    done < "$src_xml"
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

prepare_appdir() {
    local appdir="$1"
    mkdir -p \
        "$appdir/usr/bin" \
        "$appdir/usr/share/applications" \
        "$appdir/usr/share/metainfo" \
        "$appdir/usr/share/icons/hicolor/scalable/apps" \
        "$appdir/usr/share/icons/hicolor/256x256/apps" \
        "$appdir/usr/share/doc/$BIN_NAME"

    install -m 0755 "$ABS_BINARY_PATH" "$appdir/usr/bin/$BIN_NAME"
    install -m 0755 "$REPO_ROOT/packaging/appimage/AppRun" "$appdir/AppRun"
    install -m 0644 \
        "$REPO_ROOT/packaging/appimage/${APPIMAGE_ID}.desktop" \
        "$appdir/usr/share/applications/${APPIMAGE_ID}.desktop"
    install -m 0644 \
        "$REPO_ROOT/packaging/appimage/${APPIMAGE_ID}.svg" \
        "$appdir/usr/share/icons/hicolor/scalable/apps/${APPIMAGE_ID}.svg"
    install -m 0644 "$REPO_ROOT/README.md" "$appdir/usr/share/doc/$BIN_NAME/README.md"
    install -m 0644 "$REPO_ROOT/LICENSE" "$appdir/usr/share/doc/$BIN_NAME/LICENSE"

    render_appdata_xml \
        "$REPO_ROOT/packaging/appimage/${APPIMAGE_ID}.appdata.xml" \
        "$appdir/usr/share/metainfo/${APPIMAGE_ID}.appdata.xml"
    chmod 0644 "$appdir/usr/share/metainfo/${APPIMAGE_ID}.appdata.xml"

    ln -sfn "usr/share/applications/${APPIMAGE_ID}.desktop" "$appdir/${APPIMAGE_ID}.desktop"
}

run_appimage() {
    local appdir="$TMP_STAGE/AppDir"
    local appimage_name="${BIN_NAME}-${PACKAGE_VERSION}-x86_64.AppImage"
    local update_info="gh-releases-zsync|SaschaEdwinZander|internxt-drive-headless|latest|${BIN_NAME}-*-x86_64.AppImage.zsync"

    prepare_appdir "$appdir"

    if command -v appimagetool >/dev/null 2>&1 && command -v zsyncmake >/dev/null 2>&1; then
        if command -v rsvg-convert >/dev/null 2>&1; then
            rsvg-convert -w 256 -h 256 \
                "$appdir/usr/share/icons/hicolor/scalable/apps/${APPIMAGE_ID}.svg" \
                -o "$appdir/usr/share/icons/hicolor/256x256/apps/${APPIMAGE_ID}.png"
            ln -sfn "usr/share/icons/hicolor/256x256/apps/${APPIMAGE_ID}.png" "$appdir/${APPIMAGE_ID}.png"
            ln -sfn "usr/share/icons/hicolor/256x256/apps/${APPIMAGE_ID}.png" "$appdir/.DirIcon"
        else
            ln -sfn "usr/share/icons/hicolor/scalable/apps/${APPIMAGE_ID}.svg" "$appdir/${APPIMAGE_ID}.svg"
            ln -sfn "usr/share/icons/hicolor/scalable/apps/${APPIMAGE_ID}.svg" "$appdir/.DirIcon"
        fi
        if command -v desktop-file-validate >/dev/null 2>&1; then
            desktop-file-validate "$appdir/usr/share/applications/${APPIMAGE_ID}.desktop"
        fi
        if command -v appstreamcli >/dev/null 2>&1; then
            appstreamcli validate --no-net "$appdir/usr/share/metainfo/${APPIMAGE_ID}.appdata.xml"
        fi
        (
            cd "$TMP_STAGE"
            ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 \
                appimagetool \
                --updateinformation "$update_info" \
                "$appdir" \
                "$TMP_STAGE/$appimage_name"
        )
    else
        if ! ENGINE="$(detect_container_engine)"; then
            echo "Error: Neither 'appimagetool'+'zsyncmake' nor 'podman'/'docker' found." >&2
            exit 1
        fi
        echo "==> Building AppImage tool container ($ENGINE)..."
        "$ENGINE" build \
            -t "$APPIMAGE_BUILDER_IMAGE" \
            -f "$REPO_ROOT/packaging/appimage.Dockerfile" \
            "$REPO_ROOT/packaging"

        local engine_args=(
            run --rm
            -w /work
            -v "$TMP_STAGE:/work"
            -e ARCH=x86_64
            -e "APPIMAGE_ID=$APPIMAGE_ID"
            -e "APPIMAGE_UPDATE_INFO=$update_info"
            -e "APPIMAGE_NAME=$appimage_name"
        )
        if [[ "$ENGINE" == "podman" ]]; then
            engine_args+=(--security-opt label=disable)
        else
            engine_args+=(--user "$(id -u):$(id -g)")
        fi

        # shellcheck disable=SC2016
        "$ENGINE" "${engine_args[@]}" \
            "$APPIMAGE_BUILDER_IMAGE" \
            bash -euo pipefail -c '
                rsvg-convert -w 256 -h 256 \
                    "/work/AppDir/usr/share/icons/hicolor/scalable/apps/${APPIMAGE_ID}.svg" \
                    -o "/work/AppDir/usr/share/icons/hicolor/256x256/apps/${APPIMAGE_ID}.png"
                ln -sfn "usr/share/icons/hicolor/256x256/apps/${APPIMAGE_ID}.png" "/work/AppDir/${APPIMAGE_ID}.png"
                ln -sfn "usr/share/icons/hicolor/256x256/apps/${APPIMAGE_ID}.png" "/work/AppDir/.DirIcon"
                desktop-file-validate "/work/AppDir/usr/share/applications/${APPIMAGE_ID}.desktop"
                appstreamcli validate --no-net "/work/AppDir/usr/share/metainfo/${APPIMAGE_ID}.appdata.xml"
                appimagetool \
                    --runtime-file "$APPIMAGE_RUNTIME_FILE" \
                    --updateinformation "$APPIMAGE_UPDATE_INFO" \
                    /work/AppDir \
                    "/work/${APPIMAGE_NAME}"
            '
    fi
}

echo "==> Packaging $BIN_NAME version $PACKAGE_VERSION ($FORMATS)..."
if [[ "$BUILD_DEB" -eq 1 ]]; then
    run_nfpm deb
fi
if [[ "$BUILD_RPM" -eq 1 ]]; then
    run_nfpm rpm
fi
if [[ "$BUILD_ARCHLINUX" -eq 1 ]]; then
    run_nfpm archlinux
fi
if [[ "$BUILD_APPIMAGE" -eq 1 ]]; then
    run_appimage
fi

shopt -s nullglob
BUILT_PKGS=("$TMP_STAGE"/*.deb "$TMP_STAGE"/*.rpm "$TMP_STAGE"/*.pkg.tar.zst "$TMP_STAGE"/*.AppImage)
if [[ ${#BUILT_PKGS[@]} -eq 0 ]]; then
    echo "Error: No packages were generated." >&2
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

for zsync_file in "$TMP_STAGE"/*.AppImage.zsync; do
    zsync_name="$(basename "$zsync_file")"
    mv -f "$zsync_file" "$ABS_OUT_DIR/$zsync_name"
    echo "==> Created: $ABS_OUT_DIR/$zsync_name"
done
