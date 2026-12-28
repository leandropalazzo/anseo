## Builder
FROM rust:1.95-bookworm AS builder
# `keyring` uses the pure-Rust `async-secret-service` (`zbus`) backend on Linux,
# so neither `libdbus` nor `pkg-config` is needed to build or run.
WORKDIR /workspace
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .sqlx ./.sqlx
COPY apps ./apps
COPY crates ./crates
RUN SQLX_OFFLINE=true cargo build --release -p anseo-worker

## Runtime
FROM debian:bookworm-slim
# ca-certificates: TLS to live provider endpoints + ClickHouse.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=builder /workspace/target/release/anseo-worker /usr/local/bin/anseo-worker
# Shared age-secrets home (compose mounts the api-secrets named volume here so
# the worker reads the same provider keys the dashboard persisted). Owned by the
# unprivileged runtime UID to match the api image's volume ownership.
RUN mkdir -p /data/config && chown -R 1000:1000 /data
USER 1000:1000
ENTRYPOINT ["/usr/local/bin/anseo-worker"]
