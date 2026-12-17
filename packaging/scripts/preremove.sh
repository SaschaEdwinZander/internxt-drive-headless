#!/bin/sh
set -eu

action="${1:-}"
if [ "$action" = "remove" ] || [ "$action" = "0" ]; then
    if command -v systemctl >/dev/null 2>&1; then
        systemctl disable --now \
            internxt-drive-headless-mount.service \
            internxt-drive-headless-mcp.service \
            >/dev/null 2>&1 || true
    fi
fi
