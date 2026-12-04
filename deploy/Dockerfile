# syntax=docker/dockerfile:1
# Multi-stage build. Targets:
#   coordinator (default) — self-hosted coordinator
#   worker                — headless worker (NAS/servers), credentials via env/_FILE secrets
FROM node:22-bookworm-slim AS web
WORKDIR /web
RUN corepack enable
COPY package.json pnpm-workspace.yaml pnpm-lock.yaml ./
COPY packages ./packages
COPY apps/admin ./apps/admin
COPY apps/desktop ./apps/desktop
RUN pnpm install --frozen-lockfile --filter @reborn/admin... --filter @reborn/desktop... \
 && pnpm --filter @reborn/admin build && pnpm --filter @reborn/desktop build

FROM rust:1-bookworm AS build
WORKDIR /src
# rust-toolchain.toml pins the compiler; rustup installs it here.
COPY rust-toolchain.toml Cargo.toml Cargo.lock ./
COPY crates ./crates
# Admin SPA, embedded into the coordinator binary at compile time.
COPY --from=web /web/apps/admin/dist ./apps/admin/dist
COPY --from=web /web/apps/desktop/dist ./apps/desktop/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p reborn-coordinator -p reborn-cli --features reborn-cli/web \
 && mkdir -p /out/data && cp target/release/reborn-coordinator target/release/reborn /out/

FROM gcr.io/distroless/cc-debian12:nonroot AS worker
COPY --from=build /out/reborn /usr/local/bin/reborn
# Pre-create /data owned by nonroot so new volumes inherit the ownership.
COPY --from=build --chown=65532:65532 /out/data /data
ENV REBORN_HOME=/data
VOLUME ["/data"]
EXPOSE 8484
USER nonroot
ENTRYPOINT ["/usr/local/bin/reborn"]
CMD ["worker"]

FROM gcr.io/distroless/cc-debian12:nonroot AS coordinator
COPY --from=build /out/reborn-coordinator /usr/local/bin/reborn-coordinator
COPY --from=build --chown=65532:65532 /out/data /data
ENV REBORN_COORD_DATA=/data \
    REBORN_COORD_BIND=0.0.0.0:8080
VOLUME ["/data"]
EXPOSE 8080
USER nonroot
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/reborn-coordinator", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/reborn-coordinator"]
