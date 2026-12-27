# syntax=docker/dockerfile:1

FROM rust:1.89-slim-bookworm AS builder
WORKDIR /src

# Cache dependency compilation separately from source changes
COPY Cargo.toml Cargo.lock ./
COPY benches ./benches
RUN mkdir -p src && printf 'fn main() {}\n' > src/main.rs \
    && cargo build --release --locked --bin crumbs \
    && rm -rf src

COPY src ./src
RUN touch src/main.rs && cargo build --release --locked --bin crumbs

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl git \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home --shell /usr/sbin/nologin crumbs \
    && mkdir -p /data/crumbs /workspace \
    && chown -R crumbs:crumbs /data /workspace \
    && chmod 0700 /data/crumbs

COPY --from=builder /src/target/release/crumbs /usr/local/bin/crumbs

USER crumbs
WORKDIR /workspace

ENV CRUMBS_DIR=/data/crumbs \
    MCP_HOST=0.0.0.0 \
    MCP_PORT=8080

EXPOSE 8080
VOLUME ["/data/crumbs", "/workspace"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${MCP_PORT}/health" >/dev/null || exit 1

# Binding to 0.0.0.0 requires passing MCP_API_KEY (or explicitly opting in with
# MCP_ALLOW_UNAUTHENTICATED=1) at container startup, plus MCP_ALLOWED_HOSTS if
# accessed via a non-loopback Host header.
ENTRYPOINT ["crumbs"]
CMD ["mcp", "--transport", "http", "--host", "0.0.0.0", "--port", "8080"]
