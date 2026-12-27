# Multi-stage Dockerfile for Kizhi Rust AI backend (pure rustls — no OpenSSL runtime deps)

FROM rust:1-slim-bookworm AS builder
WORKDIR /app

# Cache dependency compilation separately from application source
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && echo "fn main() {}" > src/main.rs
RUN cargo build --release --locked && rm -rf src

# Copy actual source, prompts, and migrations
COPY src ./src
COPY prompts ./prompts
COPY migrations ./migrations

# Force recompilation of our crate with real source
RUN touch src/main.rs && cargo build --release --locked

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 kizhi

WORKDIR /app
COPY --from=builder /app/target/release/kizhi-rust-ai /usr/local/bin/kizhi-rust-ai

USER kizhi
ENV HOST=0.0.0.0
ENV PORT=8090
ENV RUST_LOG=info,kizhi_rust_ai=info

EXPOSE 8090

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1

ENTRYPOINT ["/usr/local/bin/kizhi-rust-ai"]
