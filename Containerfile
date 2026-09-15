# syntax=docker/dockerfile:1
#
# Multi-stage build — produces a slim image containing both
# agent-memory-server (REST, :7420) and agent-memory-mcp (MCP, :7421).
#
# Build with: podman build -t agent-memory .
# Refer to docker-compose.yml for running both services with the
# correct arguments and shared data volume.
#
# Per PLAN.md build discipline: cargo build --release is only run here,
# in the container builder stage, not on the Mac during development.

# ---------------------------------------------------------------------------
# Stage 1: build
# ---------------------------------------------------------------------------
FROM rust:1.88-slim AS builder

WORKDIR /build

# Install build dependencies:
#   pkg-config    — for -l flag discovery (openssl, etc.)
#   libssl-dev    — TLS headers for reqwest
#   g++           — provides libstdc++.so linker symlink needed by ort-sys;
#                   ort downloads a pre-built static ONNX Runtime (libonnxruntime.a)
#                   then links with -lstdc++ which requires libstdc++-dev in builder
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    g++ \
    && rm -rf /var/lib/apt/lists/*

# Copy workspace manifests first for Docker layer-cache friendliness.
COPY Cargo.toml Cargo.lock ./
COPY agent-memory-core/Cargo.toml ./agent-memory-core/
COPY agent-memory-server/Cargo.toml ./agent-memory-server/
COPY agent-memory-mcp/Cargo.toml ./agent-memory-mcp/

# Stub source files so cargo can resolve the dependency graph and cache
# dependency compilation before copying the full source tree.
RUN mkdir -p agent-memory-core/src \
             agent-memory-server/src \
             agent-memory-mcp/src && \
    echo "fn main() {}" > agent-memory-server/src/main.rs && \
    echo "fn main() {}" > agent-memory-mcp/src/main.rs && \
    echo "" > agent-memory-core/src/lib.rs && \
    echo "" > agent-memory-mcp/src/lib.rs && \
    cargo build --release --workspace 2>/dev/null || true && \
    rm -rf agent-memory-core/src agent-memory-server/src agent-memory-mcp/src

# Copy actual source and rebuild (only the crates' own code recompiles).
COPY agent-memory-core/ ./agent-memory-core/
COPY agent-memory-server/ ./agent-memory-server/
COPY agent-memory-mcp/ ./agent-memory-mcp/

# COPY preserves Mac local timestamps which are older than the stub artifacts
# compiled in the previous layer.  Touch all .rs files so cargo's mtime-based
# fingerprint sees the source as newer than the cached stub artifacts and
# recompiles the workspace crates (not their dependencies).
RUN find agent-memory-core/src agent-memory-server/src agent-memory-mcp/src \
        -name "*.rs" -exec touch {} +

RUN cargo build --release --workspace

# ---------------------------------------------------------------------------
# Stage 2: runtime image
# ---------------------------------------------------------------------------
FROM debian:bookworm-slim AS runtime

# Runtime dependencies:
#   libssl3        — TLS for reqwest (client.rs) and fastembed model downloads
#   ca-certificates — HTTPS trust roots (model download on first start)
#   libstdc++6     — C++ stdlib required by the statically linked ONNX Runtime
#                    (ort-sys links static=onnxruntime which calls into libstdc++)
#   curl           — used by docker-compose.yml healthcheck probes
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libssl3 \
    libstdc++6 \
    curl \
    && rm -rf /var/lib/apt/lists/*

# Both binaries in /usr/local/bin.
COPY --from=builder \
    /build/target/release/agent-memory-server \
    /build/target/release/agent-memory-mcp \
    /usr/local/bin/

# Shared data directory — bind-mounted from the host in docker-compose.yml.
RUN mkdir -p /data
VOLUME ["/data"]

# Default environment: point both servers at /data.
# FASTEMBED_CACHE_DIR — fastembed/ort stores AllMiniLML6V2 weights here (~23 MB).
# Placing it under /data means the bind-mounted volume persists the model across
# container restarts, so the first-start download only happens once.
ENV AGENT_MEMORY_DATA_DIR=/data \
    AGENT_MEMORY_BIND_ADDR=0.0.0.0 \
    AGENT_MEMORY_BIND_PORT=7420 \
    AGENT_MEMORY_MCP_BIND_ADDR=0.0.0.0 \
    AGENT_MEMORY_MCP_BIND_PORT=7421 \
    FASTEMBED_CACHE_DIR=/data/models

# No default CMD — docker-compose.yml specifies the binary per service.
