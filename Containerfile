# syntax=docker/dockerfile:1
#
# Container image for agent-memory (`amem`): one binary serving REST (/v1/*) and MCP (/mcp) on
# port 7420 over one store. The production deployment is native systemd (see
# docs/ops/INSTALL-AND-SYSTEMD.md); this image is for container/local runs.
#
#   podman build -t agent-memory .
#   podman run -d -p 7420:7420 -v amem-data:/data -e AGENT_MEMORY_BEARER_TOKEN=... agent-memory

FROM rust:1.95-slim AS builder
WORKDIR /build
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev g++ \
    && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY crates/core/Cargo.toml ./crates/core/
COPY crates/codeidx/Cargo.toml ./crates/codeidx/
COPY crates/mcp/Cargo.toml ./crates/mcp/
COPY crates/server/Cargo.toml ./crates/server/
RUN mkdir -p crates/core/src crates/codeidx/src crates/mcp/src crates/server/src && \
    echo "" > crates/core/src/lib.rs && \
    echo "" > crates/codeidx/src/lib.rs && \
    echo "" > crates/mcp/src/lib.rs && \
    echo "fn main() {}" > crates/server/src/main.rs && \
    cargo build --release -p agent-memory-server 2>/dev/null || true && \
    rm -rf crates/core/src crates/codeidx/src crates/mcp/src crates/server/src
COPY crates ./crates
RUN cargo build --release -p agent-memory-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl libssl3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /build/target/release/amem /usr/local/bin/amem
RUN useradd --system --create-home --home-dir /data amem \
    && install -d -o amem -g amem /data
VOLUME ["/data"]
EXPOSE 7420
ENV AGENT_MEMORY_BIND_ADDR=0.0.0.0 \
    AGENT_MEMORY_BIND_PORT=7420 \
    AGENT_MEMORY_DATA_DIR=/data/store
USER amem
HEALTHCHECK --interval=30s --timeout=5s --start-period=45s --retries=5 \
    CMD curl -fsS http://127.0.0.1:7420/v1/health || exit 1
ENTRYPOINT ["/usr/local/bin/amem"]
