# Decisiones técnicas

| # | Decisión | Motivo |
|---|---|---|
| D1 | Rust 1.100.1 vía rustup, fijado en `rust-toolchain.toml` | El Rust 1.86 de Homebrew es demasiado antiguo para las dependencias actuales y Tauri 2 |
| D2 | yEnc y NNTP propios | Crates existentes sin mantenimiento; necesitamos control exacto de reintentos, `STAT` y errores ambiguos; specs pequeñas y muy probadas |
| D3 | Message-ID generado y persistido **antes** del POST | Permite reconciliar con `STAT` y reutilizar el ID en reintentos (los servidores rechazan duplicados) |
| D4 | SHA-256 reanudable sobre `sha2::block_api::compress256` | Restaurar el hash en la frontera del checkpoint sin re-leer el archivo, usando la compresión auditada de `sha2` |
| D5 | TLS: rustls + `ring` + rustls-platform-verifier; reqwest con `rustls-no-provider` | Un solo proveedor criptográfico portable (evita aws-lc-rs/NASM en Windows); confianza del SO; ninguna opción para aceptar certificados inválidos |
| D6 | NNTP en texto plano sólo hacia loopback salvo opción explícita | Evita enviar credenciales sin cifrar por descuido |
| D7 | Presupuesto de memoria como semáforo de bytes (crudo + peor caso codificado) | Backpressure real y límite independiente del tamaño de archivo |
| D8 | Checkpoint avanza sólo sobre el prefijo contiguo confirmado | Estado de hash coherente; los segmentos fuera de orden se verifican por CRC32 al reanudar |
| D9 | Sin Range ⇒ re-lectura desde 0 sin re-publicar | Recuperación segura cuando el origen no permite reanudar a mitad |
| D10 | Cambio de origen ⇒ error + `reset_file` con huérfanos registrados | No mezclar contenido antiguo y nuevo en un mismo NZB |
| D11 | SQLite (rusqlite bundled, WAL) + rusqlite_migration | Sin servidor, ligero, apto para NAS |
| D12 | Nombres aleatorios: 128 bits base32 + manifiesto privado JSON | Compatible con yEnc/NZB y clientes estándar; restauración verificada por SHA-256 |
| D13 | Protección SSRF en tres capas (URL, DNS, redirecciones) | Las URLs vienen de terceros |
| D14 | Limitador local de AllDebrid 10 req/s y 500 req/min | Por debajo de los límites publicados (12/s, 600/min) |
| D15 | Licencia GPL-3.0-or-later | Confirmada con el usuario; compatible con dependencias MIT/Apache/ISC (se verificará con cargo-deny) |
| D16 | Indexadores opcionales | El usuario no tiene indexador; la deduplicación principal es el catálogo interno |
| D17 | `jiff` en lugar de `chrono`/`chrono-tz` | cargo-deny marcó ambos como sin mantenimiento (RUSTSEC-2026-0543 y RUSTSEC-2026-0555); jiff incluye zonas IANA y gestión de DST. El resto de crates usa `reborn_core::now_unix()` (std) |
| D18 | Contraseña de administrador sólo en memoria (SHA-256 con sal aleatoria por proceso, comparación en tiempo constante) | No se persiste ningún hash de la contraseña; la fuerza bruta se limita por IP (5 fallos / 15 min) |
| D19 | El coordinador escucha en localhost tras un proxy inverso HTTPS | No se implementa TLS propio: el despliegue (Dokploy/Traefik/Caddy) termina TLS; los workers exigen HTTPS salvo loopback |
| D20 | Prohibidos openssl/native-tls/aws-lc en `deny.toml` | Un único proveedor criptográfico (ring) y compilaciones portables |
| D21 | Componentes shadcn/ui vendorizados en `packages/ui` (mismas convenciones: cva + tailwind-merge) | Builds sin red y código revisable; evita el generador interactivo |
| D22 | App Tauri como workspace Cargo independiente | Compilar la GUI requiere librerías WebView que los tests del núcleo y la CI no necesitan |
| D23 | Tauri 2.13 (estable) en vez de 3.0-alpha | Requisito del proyecto y estabilidad |
| D24 | TypeScript 5.9 en vez de 7.0 | Compatibilidad con el ecosistema Vite/React actual |
| D25 | Modo mock de IPC sólo en desarrollo (`VITE_MOCK=1`) | Previsualizar y probar la UI en navegador sin backend; se elimina del build de producción |
| D26 | Nombres aleatorios: id por trabajo + sufijo de volumen/extensión (+ índice si hay varios archivos del mismo tipo) | Probado con SABnzbd/NZBGet: ids por archivo sin extensión rompían la extracción de volúmenes RAR y NZBGet sobrescribía archivos al renombrarlos; la extensión revela el tipo, no el nombre |
| D27 | `restore` localiza archivos por tamaño + SHA-256 si el cliente los renombró | SABnzbd renombra archivos únicos ofuscados al nombre del trabajo |
| D28 | `/data` precreado con propietario `nonroot` en la imagen | Los volúmenes nuevos heredan el propietario; sin esto el coordinador no podía crear su base de datos (detectado al probar `compose`) |
| D29 | Siempre nombres aleatorios; se elimina la opción de publicar con el nombre original (app, CLI y configuración) | Privacidad por defecto: el nombre publicado en Usenet no se puede retirar, y bastaba una casilla sin marcar o una configuración antigua para exponerlo. El nombre original queda sólo en el manifiesto privado; los archivos ya empezados conservan su nombre al reanudar; `--random-names` y `"naming"` se aceptan sin efecto por compatibilidad |
| D30 | Grupo por defecto `alt.binaries.flowed` (asistente y `reborn setup usenet`) en lugar de `alt.binaries.test` | `test` está pensado para pruebas; `flowed` es un grupo binario habitual donde la mayoría de publicaciones van con nombres ofuscados, así que las de reborn no destacan. No cambia la retención ni sustituye a los nombres aleatorios. Comprobado que se puede publicar en él (usenet.farm, 2026-11-30). El usuario puede poner cualquier grupo |
| D32 | Remitente (`From:`) y dominio del Message-ID **aleatorios por trabajo**, guardados en el checkpoint; sin opción de valor fijo | Con el valor común `reborn <poster@reborn.invalid>` / `@reborn.invalid` bastaba buscar ese remitente para enlazar todas las subidas de todos los colaboradores aunque los nombres fueran aleatorios. Un valor por trabajo es lo normal en Usenet y se mantiene en reintentos y reanudaciones. Dominios con TLD comunes y etiqueta aleatoria de 8–14 caracteres (prácticamente nunca un dominio registrado); parte izquierda del Message-ID de longitud variable (≥ 131 bits). El proveedor sigue sabiendo qué cuenta publica: no se oculta nada al proveedor |
| D34 | Escritura NNTP: buffer de 256 KiB y cada artículo en una sola escritura | Con el buffer por defecto de Tokio (8 KiB) y una `write_all` por línea (~5.600 por artículo de 700 KiB), el socket se quedaba sin datos entre escrituras. Medido contra un servidor NNTP real (1 conexión, TLS, CUBIC, 30 s, ambas versiones a la vez): +47 % y +63 % por conexión |
| D33 | NZB guardados en el coordinador comprimidos con zstd nivel 3 (`{id}.nzb.zst`); se siguen leyendo los `{id}.nzb` antiguos | Un NZB ocupa ~127 KB por GB publicado y el coordinador guarda uno por archivo: 100.000 películas de 10 GB son 127 GB de XML, que se quedan en 30 GB (−76 %). Comprimir cuesta ~0,05 s por película y descomprimir al descargar, milisegundos. zstd -19 solo ganaba un 13 % más y tardó 79 s con el NZB de una subida de 215 GB (0,6 s con nivel 3). Descarga, Telegram y workers siguen con XML normal. Estudio en `docs/nzb-compression.md` |
