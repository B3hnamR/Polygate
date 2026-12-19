FROM node:22-bookworm-slim AS ui
WORKDIR /src
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts
COPY index.html vite.config.ts tsconfig.json ./
COPY src ./src
COPY public ./public
# Browser-safe modules the dashboard shares with the gateway (tests/docker-context.test.ts checks this list).
COPY backend/agent-attachments.ts backend/plain-error.ts ./backend/
COPY backend/providers/zai/reasoning.ts backend/providers/zai/guidance.json ./backend/providers/zai/
RUN npm run build:ui

FROM oven/bun:1.4.4 AS gateway
WORKDIR /src
COPY package.json ./
COPY backend ./backend
COPY desktop/releases.cjs ./desktop/releases.cjs
COPY vendor/bridge ./vendor/bridge
COPY vendor/protocols ./vendor/protocols
COPY relays ./relays
COPY resources/mail-worker ./resources/mail-worker
COPY resources/generator ./resources/generator
COPY vendor/captcha-mint ./vendor/captcha-mint
RUN cd vendor/captcha-mint && bun install --production
RUN bun build backend/main.ts --target bun --outfile /out/gateway.js && bun build backend/manage.ts --target bun --outfile /out/manage.js && bun build vendor/captcha-mint/mint.ts --target bun --outfile /out/captcha-mint.js

FROM python:3.13-slim-bookworm AS wireproxy
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY scripts/fetch-wireproxy.py ./scripts/fetch-wireproxy.py
COPY resources/surfshark/LICENSE resources/surfshark/README.md resources/surfshark/sha256.txt ./resources/surfshark/
RUN python scripts/fetch-wireproxy.py linux-amd64 && python scripts/fetch-wireproxy.py linux-arm64
ARG TARGETARCH
COPY resources/warp ./resources/warp
COPY resources/psiphon ./resources/psiphon
RUN mkdir -p /out/warp /out/surfshark /out/psiphon && \
    cp resources/warp/usque-linux-${TARGETARCH} /out/warp/ && \
    cp resources/warp/LICENSE resources/warp/README.md resources/warp/usque.patch resources/warp/sha256.txt /out/warp/ && \
    cp resources/surfshark/wireproxy-linux-${TARGETARCH} /out/surfshark/ && \
    cp resources/surfshark/LICENSE resources/surfshark/README.md resources/surfshark/sha256.txt /out/surfshark/ && \
    cp resources/psiphon/LICENSE resources/psiphon/README.md resources/psiphon/sha256.txt resources/psiphon/psiphon.json resources/psiphon/server-list.dat /out/psiphon/ && \
    if [ "$TARGETARCH" = amd64 ]; then cp resources/psiphon/psiphon-tunnel-core-linux-amd64 /out/psiphon/; fi && \
    chmod 0755 /out/warp/usque-linux-* /out/surfshark/wireproxy-linux-* && \
    if [ "$TARGETARCH" = amd64 ]; then chmod 0755 /out/psiphon/psiphon-tunnel-core-linux-amd64; fi

FROM oven/bun:1.4.4
USER root
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates python3 python3-venv python3-pip xvfb libnss3 libnspr4 libatk1.0-0 libatk-bridge2.0-0 libcups2 libdrm2 libxkbcommon0 libxcomposite1 libxdamage1 libxfixes3 libxrandr2 libgbm1 libasound2 libpango-1.0-0 libcairo2 fonts-liberation && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=gateway /out /app/build
COPY --from=ui /src/dist /app/dist
COPY relays /app/relays
COPY --from=gateway /src/resources/generator /app/resources/generator
COPY --from=gateway /src/resources/mail-worker /app/resources/mail-worker
COPY --from=gateway /src/vendor/captcha-mint /app/vendor/captcha-mint
COPY --from=wireproxy /out/warp /app/warp
COPY --from=wireproxy /out/surfshark /app/surfshark
COPY --from=wireproxy /out/psiphon /app/psiphon
COPY LICENSE THIRD_PARTY_NOTICES.md /app/
COPY vendor/bridge/LICENSE /app/vendor/bridge/LICENSE
COPY vendor/protocols/LICENSE /app/vendor/protocols/LICENSE
COPY vendor/licenses /app/vendor/licenses
RUN mkdir /data && chown bun:bun /data && chmod 0700 /data
ENV POLYGATE_INSTALL_KIND=docker POLYGATE_APP_DIR=/app POLYGATE_HOST=0.0.0.0 POLYGATE_PORT=4317 POLYGATE_STATE=/data POLYGATE_UI_DIST=/app/dist POLYGATE_ALLOWED_HOSTS=* PLAYWRIGHT_BROWSERS_PATH=/data/ms-playwright
USER bun
VOLUME ["/data"]
EXPOSE 4317 80 443
HEALTHCHECK --interval=30s --timeout=10s --start-period=30s CMD /usr/local/bin/bun /app/build/manage.js request /healthz </dev/null >/dev/null || exit 1
CMD ["bun", "build/gateway.js"]
