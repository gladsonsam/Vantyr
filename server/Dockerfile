# ── Stage 1: Build React frontend ─────────────────────────────────────────────
FROM node:26-alpine AS frontend

# The JS packages are npm workspaces sharing one root lockfile; only the dashboard is
# installed here (agent/ is excluded by .dockerignore); packages/ui is its shared components.
WORKDIR /js

# Install deps first for better layer caching.
COPY package.json package-lock.json ./
COPY frontend/package.json frontend/package.json
COPY packages/ui/package.json packages/ui/package.json
RUN npm ci --workspace frontend --include-workspace-root --no-audit --no-fund

# Build the app.
COPY packages/ui/ packages/ui/
COPY frontend/ frontend/
RUN npm run build --workspace frontend
# Produces: /js/frontend/dist/

# ── Stage 2: Build Rust server ────────────────────────────────────────────────
# The agent/ directory is NOT a workspace member; no Windows deps present.
# protocol/ is: the wire types shared with the agent.

FROM rust:1-trixie AS builder

RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake clang libclang-dev \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /workspace

# All path dependencies are workspace members. Copy the real sources before
# resolving the lockfile; partial manifests do not form a buildable workspace.
COPY Cargo.toml Cargo.lock ./
COPY protocol/ protocol/
COPY crates/ crates/
COPY server/ server/

# Build on CI/the development host, never inside the deployed runtime image.
ENV SQLX_OFFLINE=true CARGO_INCREMENTAL=0
RUN find server/migrations -name '*.sql' -exec sed -i 's/\r$//' {} +
RUN cargo build --release --locked \
    --package vantyr-server --package vantyr-network-dns --package vantyr-network-proxy \
    --package vantyr-network-pki \
    --bin vantyr-server --bin vantyr-dns --bin vantyr-proxy --bin vantyr-network-ca

# ── Stage 3: Runtime ──────────────────────────────────────────────────────────
FROM debian:trixie-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=builder /workspace/target/release/vantyr-server /app/vantyr-server
COPY --from=builder /workspace/target/release/vantyr-dns /app/vantyr-dns
COPY --from=builder /workspace/target/release/vantyr-proxy /app/vantyr-proxy
COPY --from=builder /workspace/target/release/vantyr-network-ca /app/vantyr-network-ca
# Serve the React SPA; migrations are embedded via sqlx::migrate!()
COPY --from=frontend  /js/frontend/dist                   /app/static

ENV STATIC_DIR=/app/static \
    RUST_LOG=info

EXPOSE 9000 15354

RUN useradd --create-home --uid 10001 --shell /usr/sbin/nologin app \
 && mkdir -p -m 0700 /app/screen_history /var/lib/vantyr-dns /var/run/vantyr-dns /var/lib/vantyr-router /var/lib/vantyr-web /var/lib/vantyr-notifications \
 && chown -R app:app /app /var/lib/vantyr-dns /var/run/vantyr-dns /var/lib/vantyr-router /var/lib/vantyr-web /var/lib/vantyr-notifications

USER 10001:10001

HEALTHCHECK --interval=10s --timeout=3s --retries=6 CMD curl -fsS http://127.0.0.1:9000/healthz || exit 1

ENTRYPOINT ["/app/vantyr-server"]
