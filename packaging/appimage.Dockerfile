FROM debian:bookworm-slim

ARG APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
ARG TYPE2_RUNTIME_URL="https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64"

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        file \
        squashfs-tools \
        zsync \
        appstream \
        desktop-file-utils \
        librsvg2-bin \
        libglib2.0-0 \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /opt /usr/local/share/appimage \
    && curl -fsSL "$APPIMAGETOOL_URL" -o /tmp/appimagetool.AppImage \
    && chmod 0755 /tmp/appimagetool.AppImage \
    && cd /tmp \
    && /tmp/appimagetool.AppImage --appimage-extract >/dev/null \
    && mv /tmp/squashfs-root /opt/appimagetool \
    && ln -s /opt/appimagetool/AppRun /usr/local/bin/appimagetool \
    && rm -f /tmp/appimagetool.AppImage \
    && curl -fsSL "$TYPE2_RUNTIME_URL" -o /usr/local/share/appimage/runtime-x86_64 \
    && chmod 0644 /usr/local/share/appimage/runtime-x86_64

ENV ARCH=x86_64 \
    APPIMAGE_RUNTIME_FILE=/usr/local/share/appimage/runtime-x86_64
