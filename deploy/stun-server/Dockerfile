# syntax=docker/dockerfile:1.7

FROM rust:1-bookworm AS builder

WORKDIR /src
# The COPY lines here are the image's inputs: a deploy publishes a new image,
# and restarts the service, only when something they name changes
# (deploy/scripts/stun-image.py). Keep them as narrow as the build allows.
COPY Cargo.toml Cargo.lock ./
COPY apps/stun-server/ apps/stun-server/
COPY crates/swarm-core/ crates/swarm-core/
# Cargo loads every workspace member manifest, even when building only STUN.
# The other members get their manifest and empty target files.
COPY apps/server/Cargo.toml apps/server/
COPY crates/swarm-media/Cargo.toml crates/swarm-media/
COPY crates/swarm-p2p/Cargo.toml crates/swarm-p2p/
COPY crates/swarm-stun-client/Cargo.toml crates/swarm-stun-client/
COPY crates/swarm-connect/Cargo.toml crates/swarm-connect/
COPY crates/swarm-mobile/Cargo.toml crates/swarm-mobile/
COPY tests/docs/Cargo.toml tests/docs/
COPY tests/adversarial/security/issue_562_settings/Cargo.toml tests/adversarial/security/issue_562_settings/
COPY tests/adversarial/demo_mode_613/Cargo.toml tests/adversarial/demo_mode_613/
RUN set -e; \
    for manifest in apps/server/Cargo.toml crates/swarm-media/Cargo.toml crates/swarm-p2p/Cargo.toml \
        crates/swarm-stun-client/Cargo.toml crates/swarm-connect/Cargo.toml crates/swarm-mobile/Cargo.toml \
        tests/docs/Cargo.toml \
        tests/adversarial/security/issue_562_settings/Cargo.toml tests/adversarial/demo_mode_613/Cargo.toml; do \
      member="$(dirname "$manifest")"; \
      for target in src/lib.rs $(sed -n 's/^path *= *"\(.*\.rs\)"/\1/p' "$manifest"); do \
        mkdir -p "$(dirname "$member/$target")"; touch "$member/$target"; \
      done; \
    done

# Cache Cargo downloads and compiled dependencies across BuildKit builds. The
# finished binary is copied outside the cached target directory so the runtime
# stage can consume it.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cargo build --locked --release -p stun-server --bin swarm-stun-server && \
    install -Dm755 target/release/swarm-stun-server /out/swarm-stun-server

FROM debian:bookworm-slim AS runtime

RUN apt-get update && \
    apt-get install --no-install-recommends -y ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --gid 10001 swarm && \
    useradd --uid 10001 --gid swarm --home-dir /data --shell /usr/sbin/nologin swarm && \
    install -d -o swarm -g swarm /data /opt/swarm/static

COPY --from=builder /out/swarm-stun-server /usr/local/bin/swarm-stun-server
COPY --from=builder --chown=swarm:swarm /src/apps/stun-server/static/ /opt/swarm/static/

USER swarm
WORKDIR /data

# SWARM_DATABASE_URL is required at runtime (wired by the Helm chart from the
# swarm-db secret); the container fails fast without it rather than starting
# against a wrong or missing database.
ENV SWARM_HTTP_BIND=0.0.0.0:8080 \
    SWARM_REFLECTOR_PORTS=9443,3478 \
    SWARM_STATIC_DIR=/opt/swarm/static

VOLUME ["/data"]
EXPOSE 8080/tcp 9443/udp 3478/udp

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["curl", "--fail", "--silent", "--show-error", "--output", "/dev/null", "http://127.0.0.1:8080/health"]

STOPSIGNAL SIGTERM
ENTRYPOINT ["swarm-stun-server"]
