# reborn

Transfiere archivos **autorizados** desde AllDebrid a Usenet **en streaming**:
el contenido pasa de la descarga a la publicación a través de la memoria, sin
guardarse en disco. Genera NZB estándar, puede ocultar los nombres originales
y permite que varios equipos colaboren mediante un coordinador autohospedado.

> Úsalo sólo con contenido que tengas derecho a descargar y redistribuir, y
> respetando las condiciones de AllDebrid, de tu proveedor de Usenet y de los
> indexadores. El software no incluye ningún mecanismo para eludir límites,
> restricciones o moderación.

Estado: **MVP en desarrollo**. Todo está probado con servicios simulados; la
validación con servicios reales está pendiente (ver [docs/progress.md](docs/progress.md)).

## Componentes

| Componente | Para qué |
|---|---|
| Aplicación de escritorio (`apps/desktop`, Tauri) | Asistente, transferencias, NZB, ajustes, modo colaborativo. Windows, macOS, Linux |
| CLI `reborn` (`crates/cli`) | Lo mismo desde terminal o en servidores/NAS |
| Coordinador `reborn-coordinator` ([repositorio propio](https://github.com/sl13-dev/reborn-coordinator)) | Cola de enlaces, reparto entre workers, catálogo, NZB, panel web. Sólo Linux |

## Cómo funciona

```
AllDebrid ─► descarga HTTP (streaming) ─► RAM acotada (64 MB) ─► yEnc ─► NNTP ─► Usenet
                                                                    └─► NZB + manifiesto privado
```

- Memoria acotada independientemente del tamaño (probado hasta 100 GB).
- SHA-256 del original calculado al vuelo; reconstruir desde el NZB da el mismo hash.
- Reanudación tras cortes o reinicios sin volver a publicar lo ya publicado.
- Coordinador con asignaciones atómicas y *leases*: dos workers nunca tienen a
  la vez una asignación válida del mismo trabajo.

## Inicio rápido

### Escritorio
Descarga el instalador de tu sistema (cuando haya releases) y sigue el asistente:
1. Clave de API de AllDebrid (se guarda en el llavero del sistema).
2. Servidor Usenet que permita publicar y un grupo autorizado.
3. Modo independiente o colaborativo.
4. Límites de velocidad, descansos y horarios.

### CLI
```sh
reborn setup alldebrid                      # pide la clave sin mostrarla
reborn setup usenet --host news.example.com --user USUARIO   # grupo: alt.binaries.flowed (cámbialo con --group)
reborn check
reborn transfer "https://hoster.example/archivo"   # siempre con nombres aleatorios
reborn coordinator nick tu_apodo                # nombre visible para otros colaboradores
reborn download salida.nzb --out ./recuperado   # verifica SHA-256
reborn restore salida.manifest.json ./recuperado
```

### Coordinador
Vive en [sl13-dev/reborn-coordinator](https://github.com/sl13-dev/reborn-coordinator),
con sus propias releases (Linux x86_64 y aarch64) y su guía de despliegue. Usa
los crates compartidos de este repositorio (`protocol`, `core`, `nzb`, …)
fijados a una etiqueta de versión, y ejecuta allí las pruebas de extremo a
extremo del worker contra el coordinador real.

## Desarrollo

Requisitos: Rust (rustup; versión fijada en `rust-toolchain.toml`), Node 20+ y
pnpm, gitleaks.

```sh
git config core.hooksPath .githooks         # escaneo de secretos antes de cada commit
cargo test --workspace
pnpm install
pnpm --filter @reborn/desktop tauri dev
```

## Documentación

[Arquitectura](docs/architecture.md) · [Seguridad](docs/security.md) ·
[Protocolo](docs/protocol.md) · [Proveedores](docs/providers.md) ·
[Despliegue](docs/deployment.md) · [Guía de usuario](docs/user-guide.md) ·
[Guía de consola](docs/cli-guide.md) ·
[Pruebas](docs/testing.md) · [Decisiones](docs/decisions.md) ·
[Progreso](docs/progress.md) · [Investigación](docs/research.md)

## Licencia

GPL-3.0-or-later. Ver [LICENSE](LICENSE).
