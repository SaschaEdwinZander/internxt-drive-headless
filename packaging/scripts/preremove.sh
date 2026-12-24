#!/bin/sh
set -eu

action="${1:-}"
# Skip disabling services on package upgrades:
# - Debian prerm passes: upgrade | deconfigure | failed-upgrade
# - RPM %preun passes an integer >= 1 on upgrade (0 on final erase)
# - Arch Linux pre_remove is only invoked on removal and passes <pkgver>
case "$action" in
    upgrade|deconfigure|failed-upgrade)
        exit 0
        ;;
    *[!0-9]*)
        # Non-numeric (e.g. Debian 'remove' or Arch '<pkgver>') -> proceed
        ;;
    ""|0)
        # Empty or RPM final erase ('0') -> proceed
        ;;
    *)
        # Pure positive integer (RPM upgrade) -> skip
        exit 0
        ;;
esac

if command -v systemctl >/dev/null 2>&1; then
    systemctl disable --now \
        internxt-drive-headless-mount.service \
        internxt-drive-headless-mcp.service \
        internxt-drive-headless-webdav.service \
        >/dev/null 2>&1 || true
fi
