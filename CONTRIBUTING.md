# Contribuir

1. Activa el hook de secretos: `git config core.hooksPath .githooks` (requiere gitleaks).
2. Antes de abrir un PR:
   ```sh
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo deny check
   pnpm -r typecheck
   ```
3. Las pruebas nunca usan credenciales ni servicios reales: usa los mocks de
   `crates/testkit`. No publiques en Usenet desde pruebas.
4. Nunca subas claves, tokens, URLs firmadas, NZB o manifiestos reales. Los
   fixtures deben ser sintéticos.
5. Commits pequeños y descriptivos. Documenta las decisiones relevantes en
   `docs/decisions.md` y actualiza `docs/progress.md`.

No se aceptan contribuciones que eludan límites, suspensiones, moderación o
condiciones de uso de proveedores (rotación de cuentas, proxies, etc.).

Al contribuir aceptas licenciar tu aportación bajo GPL-3.0-or-later.
