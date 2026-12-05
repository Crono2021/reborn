# syntax=docker/dockerfile:1
# Headless worker (NAS/servers), credentials via env/_FILE secrets.
# The coordinator image is built from sl13-dev/reborn-coordinator.
FROM node:22-bookworm-slim AS web
WORKDIR /web
RUN corepack enable
COPY package.json pnpm-workspace.yaml pnpm-lock.yaml ./
COPY packages ./packages
COPY apps/desktop ./apps/desktop
RUN pnpm install --frozen-lockfile --filter @reborn/desktop... \
 && pnpm --filter @reborn/desktop build

FROM rust:1-bookworm AS build
WORKDIR /src
# rust-toolchain.toml pins the compiler; rustup installs it here.
COPY rust-toolchain.toml Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY --from=web /web/apps/desktop/dist ./apps/desktop/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p reborn-cli --features reborn-cli/web \
 && mkdir -p /out/data && cp target/release/reborn /out/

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
