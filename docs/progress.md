# Estado del proyecto

Última actualización: 2026-11-29.

Leyenda: **Implementado** · **Simulado** (probado con mocks) · **Validado real**
(probado con servicios reales) · **Pendiente** · **Bloqueado**.

> Nada está «Validado real» todavía: todas las pruebas usan servicios simulados.

## Resumen por fase

| Fase | Estado |
|---|---|
| 1. Investigación técnica | Hecha → `docs/research.md` |
| 2. Prueba de concepto del motor | **Simulado**: streaming → yEnc → NNTP → NZB → reconstrucción, SHA-256 idéntico; memoria acotada medida hasta 100 GB |
| 3. Integración de proveedores | AllDebrid **Simulado**; NNTP con TLS **Simulado**; checkpoints **Simulado**; llavero del SO **Pendiente** |
| 4. Motor completo | concurrencia, backpressure, pausa, reanudación, limitadores en caliente, nombres aleatorios **Simulado**; descansos/cuotas/horarios **Pendiente** |
| 5. Coordinador | **Pendiente** |
| 6. Búsqueda y reutilización | **Pendiente** (Newznab sólo con mock: el usuario no tiene indexador) |
| 7. Aplicación de escritorio | **Pendiente** |
| 8. Panel de administración | **Pendiente** |
| 9. Seguridad y distribución | gitleaks + hook pre-commit **Implementado**; CI, Docker, cargo-deny **Pendiente** |
| 10. Validación final | **Pendiente** |

## Completado

- Workspace Rust 1.100.1 (rustup, `rust-toolchain.toml`), licencia GPL-3.0-or-later.
- `core`: `Secret` + redacción de logs, unidades (bits ≠ bytes), IDs CSPRNG,
  SHA-256 reanudable, TLS común (ring + almacén del SO, sin opción de
  desactivar validación).
- `yenc`, `nzb` (parser endurecido), `nntp` (cliente con reconciliación).
- `providers`: `ByteSource`/`SourceProvider`, HTTP streaming con Range,
  protección SSRF (URL + DNS + redirecciones).
- `provider-alldebrid`: cuenta, infos, unlock, delayed, redirector, magnets
  (árbol de carpetas), normalización de enlaces/magnets, límites 10 req/s y
  500 req/min, refresco de URL caducada, mapeo de errores documentados.
- `transfer`: motor completo de un archivo y de un trabajo multiarchivo,
  checkpoints SQLite WAL, limitadores globales, pausa/cancelación, nombres
  aleatorios + manifiesto + restauración verificada, descarga/verificación
  desde NZB, comprobación de disponibilidad por `STAT`.
- `testkit`: mocks NNTP / HTTP origen / API AllDebrid.

## Pruebas realizadas y resultados

- `cargo test --workspace`: **78 pruebas, 0 fallos** (+1 ignorada de memoria
  que se lanza a mano). Las e2e se repitieron 5 veces sin fallos.
- `cargo clippy --workspace --all-targets`: sin avisos de código.
- Memoria (release, macOS arm64, mock local): 1 GB / 10 GB / 100 GB con
  heap vivo pico 28 / 35 / 84 MB (de los cuales 42 MB a 100 GB son índice del
  mock) y throughput ~570–608 MB/s. Integridad: SHA-256 y CRC32 de cada
  segmento verificados. Detalle en `docs/testing.md`.
- gitleaks: sin hallazgos en el árbol de trabajo.

## Bloqueos (requieren al usuario)

- **Cuenta Usenet con permiso de publicación** y autorización expresa para una
  publicación real de prueba en un grupo autorizado.
- **API key de AllDebrid** y un enlace a contenido propio/autorizado para la
  validación real.
- Indexador Newznab: el usuario no dispone de uno ⇒ validación real de búsqueda
  externa **Bloqueado** (no bloquea el MVP).

## Próximos pasos

1. CLI `reborn` (transferencia independiente, verificación, restore, check).
2. Almacenamiento de credenciales con el llavero del SO (`keyring`), sin
   fallback en texto plano.
3. Planificador de descansos, cuotas diarias y horarios con persistencia.
4. Crates `protocol` y `coordinator` (cola, leases con fencing, catálogo, NZB,
   tokens hasheados) y cliente pull en `worker`.
5. Compatibilidad SABnzbd/NZBGet contra el mock NNTP en Docker.
6. CI (GitHub Actions), cargo-deny/audit, Dockerfile/compose del coordinador.
7. Tauri + React (asistente, transferencias, ajustes, es/en) y panel admin.
