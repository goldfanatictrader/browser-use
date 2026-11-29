# Remote/VPS image. The binary carries its own Chrome + cloudflared; this image only adds
# the shared libraries and fonts Chrome needs on a bare Linux.
FROM debian:bookworm-slim
ARG TARGETARCH
ARG VERSION=latest
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl tini xvfb fonts-liberation fonts-noto-color-emoji fonts-noto-cjk \
      libasound2 libatk-bridge2.0-0 libatk1.0-0 libcairo2 libcups2 libdbus-1-3 libdrm2 libexpat1 \
      libgbm1 libglib2.0-0 libgtk-3-0 libnspr4 libnss3 libpango-1.0-0 libx11-6 libxcb1 \
      libxcomposite1 libxdamage1 libxext6 libxfixes3 libxkbcommon0 libxrandr2 libxshmfence1 \
    && rm -rf /var/lib/apt/lists/*
RUN set -eux; \
    case "$TARGETARCH" in amd64) T=x86_64-unknown-linux-gnu;; arm64) T=aarch64-unknown-linux-gnu;; *) exit 1;; esac; \
    if [ "$VERSION" = latest ]; then V=$(curl -fsSL https://api.github.com/repos/goldfanatictrader/browser-use/releases/latest | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p'); else V=$VERSION; fi; \
    curl -fsSL "https://github.com/goldfanatictrader/browser-use/releases/download/$V/browser-use-mcp-$V-$T.tar.gz" | tar -xz -C /opt; \
    ln -s /opt/browser-use-mcp-$V-$T/browser-use-mcp /usr/local/bin/browser-use-mcp; \
    browser-use-mcp --data-dir /data --install-chrome
# Native mode (--native / BUM_NATIVE=1) additionally needs Google Chrome (amd64):
#   RUN curl -fsSLo /tmp/c.deb https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb && apt-get update && apt-get install -y /tmp/c.deb
ENV BUM_DATA_DIR=/data BUM_HTTP=0.0.0.0:7878 BUM_NO_TUI=1
VOLUME /data
EXPOSE 7878
ENTRYPOINT ["/usr/bin/tini", "--", "browser-use-mcp"]
