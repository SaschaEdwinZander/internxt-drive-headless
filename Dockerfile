FROM docker.io/library/rockylinux:10@sha256:48fbd5632d0593a347f3a36b30ae857b3a4a66862a013be9d2ce47d1eb94d61c AS builder

RUN dnf -y install --setopt=install_weak_deps=False --allowerasing \
        gcc \
        make \
        pkgconf-pkg-config \
        curl \
        ca-certificates \
        binutils \
    && dnf clean all

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain stable --profile minimal --no-modify-path

WORKDIR /build

COPY Cargo.toml Cargo.lock build.rs ./
COPY crates ./crates
COPY src ./src

ARG INTERNXT_DRIVE_HEADLESS_VERSION=""

RUN if [ -n "$INTERNXT_DRIVE_HEADLESS_VERSION" ]; then export INTERNXT_DRIVE_HEADLESS_VERSION; else unset INTERNXT_DRIVE_HEADLESS_VERSION; fi \
    && cargo build --release --locked \
    && strip /build/target/release/internxt-drive-headless


FROM docker.io/library/rockylinux:10-minimal@sha256:ebbe4974967270dceb6914ded7ae062d750faacf0d82ba10455c65376e00af9a

LABEL org.opencontainers.image.title="internxt-drive-headless" \
      org.opencontainers.image.description="Headless Rust Internxt Drive client with native Linux FUSE mount, WebDAV, and MCP servers" \
      org.opencontainers.image.source="https://github.com/SaschaEdwinZander/internxt-drive-headless" \
      org.opencontainers.image.licenses="AGPL-3.0-or-later"

RUN microdnf -y upgrade --setopt=install_weak_deps=0 \
    && microdnf -y install --setopt=install_weak_deps=0 \
        fuse3 \
        ca-certificates \
        shadow-utils \
    && microdnf clean all \
    && rm -rf /var/cache/dnf /var/cache/yum \
    && mkdir -p /etc \
    && (grep -qxF 'user_allow_other' /etc/fuse.conf 2>/dev/null || echo 'user_allow_other' >> /etc/fuse.conf)

ENV HOME=/root \
    PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    CREDS_FILE=/root/.config/internxt-drive-headless/creds.json \
    MOUNTPOINT=/root/internxt \
    ALLOW_OTHER=true \
    AUTO_UNMOUNT=true \
    NO_BACKUPS=false \
    MCP_TRANSPORT=stdio \
    MCP_BIND=0.0.0.0:8080 \
    MCP_ENABLE_WRITING=false \
    MCP_ALLOW_DESTRUCTIVE=false \
    MCP_MAX_READ_BYTES=1048576 \
    WEBDAV_BIND=0.0.0.0:3005 \
    WEBDAV_ENABLE_WRITING=false \
    WEBDAV_NO_AUTH=false \
    RUST_LOG=info

COPY --from=builder /build/target/release/internxt-drive-headless /usr/local/bin/internxt-drive-headless
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh

RUN chmod 755 /usr/local/bin/internxt-drive-headless /usr/local/bin/docker-entrypoint.sh \
    && groupadd --system --gid 10001 internxt \
    && useradd --system --uid 10001 --gid 10001 \
        --home-dir /var/lib/internxt-drive-headless \
        --create-home \
        --shell /sbin/nologin \
        internxt \
    && mkdir -p \
        /root/internxt \
        /root/.config/internxt-drive-headless \
        /root/.local/share/internxt-drive-headless \
        /root/.cache/internxt-drive-headless \
        /var/lib/internxt-drive-headless/.config/internxt-drive-headless \
        /var/lib/internxt-drive-headless/.local/share/internxt-drive-headless \
        /var/lib/internxt-drive-headless/.cache/internxt-drive-headless \
    && chown -R 10001:10001 /var/lib/internxt-drive-headless

EXPOSE 8080 3005

VOLUME ["/root/internxt"]

ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
CMD ["mount"]
