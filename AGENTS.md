# Guía para agentes y colaboradores automáticos

- **Layout**: workspace Rust en `crates/*`; la app Tauri (`apps/desktop/src-tauri`)
  es un workspace aparte. Frontends en `apps/*` y `packages/ui` (pnpm).
- **Comprobar siempre**: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, `cargo deny check`, `pnpm -r typecheck`.
- **Toolchain**: usa rustup (`~/.cargo/bin` delante en PATH); la versión se fija en
  `rust-toolchain.toml`.
- **Nunca**: credenciales reales, publicaciones reales en Usenet, despliegues,
  pushes o releases sin autorización expresa del usuario.
- **Secretos**: tipo `reborn_core::Secret`; redacta texto libre con `reborn_core::redact`.
- **Red**: URLs de terceros siempre con `reborn_providers::net_guard` (SSRF).
- **Pruebas**: mocks de `crates/testkit`; prueba de memoria con
  `REBORN_MEM_TEST_GB=1 cargo test --release -p reborn-transfer --test memory -- --ignored`.
- **Estado del proyecto**: `docs/progress.md` (distingue implementado / simulado /
  validado real / pendiente / bloqueado). No marques nada como validado sin
  servicios reales.
