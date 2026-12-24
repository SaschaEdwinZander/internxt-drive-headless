#!/bin/sh
set -eu

NOLOGIN="/usr/sbin/nologin"
if [ ! -x "$NOLOGIN" ] && [ -x /sbin/nologin ]; then
    NOLOGIN="/sbin/nologin"
elif [ ! -x "$NOLOGIN" ]; then
    NOLOGIN="/bin/false"
fi

if ! getent group internxt >/dev/null 2>&1; then
    groupadd --system internxt
fi

if ! getent passwd internxt >/dev/null 2>&1; then
    useradd \
        --system \
        --gid internxt \
        --home-dir /var/lib/internxt-drive-headless \
        --no-create-home \
        --shell "$NOLOGIN" \
        --comment "Internxt Drive Headless service user" \
        internxt
fi

install -d -m 0750 -o internxt -g internxt /var/lib/internxt-drive-headless
install -d -m 0755 -o internxt -g internxt /mnt/internxt

if [ -d /etc/internxt-drive-headless ]; then
    chown root:internxt /etc/internxt-drive-headless
    chmod 0750 /etc/internxt-drive-headless
fi

for cfg in /etc/internxt-drive-headless/mount.env /etc/internxt-drive-headless/mcp.env /etc/internxt-drive-headless/webdav.env; do
    if [ -f "$cfg" ]; then
        chown root:internxt "$cfg"
        chmod 0640 "$cfg"
    fi
done

FUSE_CONF="/etc/fuse.conf"
if [ ! -f "$FUSE_CONF" ]; then
    mkdir -p /etc
    printf '%s\n' 'user_allow_other' > "$FUSE_CONF"
    chmod 0644 "$FUSE_CONF"
elif ! grep -Eq '^[[:space:]]*user_allow_other([[:space:]]|$)' "$FUSE_CONF"; then
    if grep -Eq '^[[:space:]]*#[[:space:]]*user_allow_other([[:space:]]|$)' "$FUSE_CONF"; then
        tmp_fuse="$(mktemp)"
        sed -E 's/^[[:space:]]*#[[:space:]]*(user_allow_other([[:space:]]|$))/\1/' "$FUSE_CONF" > "$tmp_fuse"
        cat "$tmp_fuse" > "$FUSE_CONF"
        rm -f "$tmp_fuse"
    else
        printf '%s\n' 'user_allow_other' >> "$FUSE_CONF"
    fi
fi

if command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload >/dev/null 2>&1 || true
fi

cat <<'EOF'
internxt-drive-headless installed. Next steps:
  1. Authenticate as the 'internxt' user (or configure GLOBAL_ARGS=--credentials-file ...):
       sudo -u internxt HOME=/var/lib/internxt-drive-headless internxt-drive-headless login
  2. Edit /etc/internxt-drive-headless/mount.env, /etc/internxt-drive-headless/mcp.env, and/or /etc/internxt-drive-headless/webdav.env.
  3. Enable and start the desired service(s):
       sudo systemctl enable --now internxt-drive-headless-mount.service
       sudo systemctl enable --now internxt-drive-headless-mcp.service
       sudo systemctl enable --now internxt-drive-headless-webdav.service
EOF
