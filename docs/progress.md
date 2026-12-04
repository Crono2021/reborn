# Estado del proyecto

Última actualización: 2026-12-04.

Leyenda: **Implementado** · **Simulado** (probado con mocks) · **Validado real**
(probado con servicios reales) · **Pendiente** · **Bloqueado**.

> **Varias cuentas Usenet y comprobación de subidas (D38, 2026-12-04)** — **Simulado**
> salvo las medidas de `STAT`, hechas con servidores reales y sin publicar nada:
> - Hasta 5 cuentas por equipo, cada una de **descarga**, **subida** o **ambas**
>   (CLI `reborn setup usenet --role`, Ajustes y tarjeta en Inicio). Las de
>   subida publican a la vez, con posters repartidos según sus conexiones; los
>   NZB se descargan de la primera de descarga, con las demás de respaldo.
>   Una cuenta sin rol (configuraciones anteriores, o la única cuenta) es
>   **sólo de subida**: no hay comprobación en el worker y los NZB se siguen
>   leyendo por ella. `--role` vale `upload` por defecto.
> - Comprobación **opcional**: sólo si hay una cuenta de descarga. Con una
>   cuenta de otro proveedor corre **mientras se publica** (4 conexiones,
>   `STAT` encadenados por lotes de 500) y al acabar sólo queda el último
>   lote; si comparte cuenta con la subida, se hace al final con las
>   conexiones que dejan libres los posters. Los artículos que no tiene ningún
>   servidor se vuelven a comprobar 3 s / 10 s / 30 s y, si siguen sin
>   aparecer, se republican **sólo esos** (reintento automático del trabajo).
>   Los que tiene la cuenta de subida pero aún no la de descarga sólo se
>   informan (propagación). Un fallo de la cuenta de descarga nunca hace
>   fallar el trabajo. El worker envía el resultado al coordinador
>   (`CompleteRequest.verification`).
> - Coste medido en el banco simulado (2 000 segmentos, `crates/transfer/tests/verification.rs`):
>   0 ms de espera tras publicar con la comprobación en segundo plano
>   (antes, al final: 208 ms en el mock y 40–190 s estimados en trabajos reales).
> - **`STAT` medido con servidores reales** (2026-12-04, 40 000 artículos por
>   prueba), en artículos/s:
>
> | Proveedor | 1 conn, lote 200 | 1 conn, lote 1 000 | 4 conn, lote 200 | 4 conn, lote 500 | 4 conn, lote 1 000 | 10 conn, lote 200 |
> |---|---|---|---|---|---|---|
> | Easynews | 478 | 450 | 2 155 | 3 506 | 3 968 | 6 304 |
> | Newshosting | 51 | 136 | — | — | — | ~1 000 |
>
> - Comprobación manual de lo ya subido (2026-12-04): los 189 396 segmentos
>   de una subida de 140 GB y una muestra de 30 NZB (64 788 segmentos) están
>   al 100 % en Newshosting y Easynews; las muestras `BODY` con CRC coinciden.
> - El coordinador comprueba además cada NZB con sus propias cuentas (D39,
>   ver más abajo) y la API Newznab sólo sirve los verificados si hay alguna.
> - **Pendiente**: validación del flujo completo con publicación real.

> **Validado real (AllDebrid, 2026-11-29)** — sin publicar nada en Usenet:
> - Autenticación con la API (`reborn check`): cuenta premium reconocida; error
>   `AUTH_BAD_APIKEY` con clave ficticia procesado correctamente.
> - Resolución de un enlace de hoster (1fichier) con nombre y tamaño (5,47 GB).
> - Descarga en streaming a memoria (`reborn probe`): 512 MB a ~29 MB/s y
>   100 MB a ~35 MB/s con un aumento de RSS de sólo 2–3 MB.
> - **HTTP Range real**: el servidor de descarga anuncia `Accept-Ranges` y ETag,
>   y reabrir a mitad devuelve exactamente los mismos bytes (reanudación posible).
>
> Pendiente de validación real: publicación NNTP (sin cuenta Usenet con
> permiso de publicación) y el ciclo completo AllDebrid → Usenet → NZB.

> **Rendimiento NNTP medido con servidor real (2026-11-30)** — `Engine` con
> origen en memoria publicando en `alt.binaries.test` (pruebas de 30 s, TLS):
> - 8 conexiones: ~371 Mbps con BBR y ~175 Mbps con CUBIC (igual que Nyuu
>   proporcionalmente).
> - Buffer de escritura de 256 KiB + artículo en una sola escritura (D34):
>   +47 % y +63 % por conexión con CUBIC, comparando ambas versiones a la vez.

> **Descarga de trabajos NZB en paralelo + reparto adaptativo (D35, 2026-12-01)** — **Simulado**:
> antes, ~1 MB/s reales por pedir los artículos de uno en uno. Banco simulado
> (`cargo test --release -p reborn-worker --test nzb_bench -- --ignored --nocapture`,
> 768 MiB, 50 conexiones), en MB/s:
>
> | Escenario | 20/80 fijo | 50/50 fijo | Adaptativo |
> |---|---|---|---|
> | Servidor lento por artículo | 11,4 | 25,8 | 26,1 |
> | Bajada limitada por conexión | 8,9 | 18,6 | 22,3 |
> | Latencia de red alta | 10,6 | 12,9 | 12,7 |
> | Subida lenta | 11,4 | 15,2 | 15,2 |
>
> **0.1.6 contra usenet.farm real (2026-12-01)**: arrancó a ~11,7 MB/s y se
> atascó a los 14 s. Al mover conexiones de subida a bajada se abrían las
> nuevas antes de cerrar las viejas y se superaba el límite de la cuenta: el
> servidor dejó de responder en esas conexiones (bytes sin ACK) y todos los
> lotes posteriores quedaron esperando. Corregido: cada conexión abierta,
> de cualquier lado, consume una ficha de un total igual a `max_connections`,
> las conexiones de bajada sobrantes se cierran en ≤ 250 ms y las de bajada
> tienen un tiempo de espera de 20 s. Test de regresión con un servidor que
> rechaza lo que supere el límite (falla sin el arreglo: pico 7 de 6).

> **TMDB, panel renovado y rondas de reintento (2026-12-03)** — **Simulado**:
> - **TMDB en el coordinador** (`crates/coordinator/src/tmdb.rs`): clave v3 o
>   token v4 guardados como `Secret` desde Ajustes; título, año, sinopsis corta,
>   portada (`image.tmdb.org`, w342) y nombre de episodio. Caché en SQLite
>   (`tmdb_meta`, `tmdb_episode`; migración 6), una petición por id, ritmo
>   mínimo entre peticiones, reintentos ante 5xx/red y respeto de
>   `Retry-After` en 429; los fallos esperan con back-off y los «no
>   encontrado» 7 días. Se rellena en segundo plano (también lo ya importado).
>   Sin clave todo sigue funcionando sólo con el id. Pruebas contra un TMDB
>   falso (`crates/coordinator/tests/tmdb.rs`): sin clave no hay peticiones,
>   clave mala detiene la ronda, una petición por id, 500/429/404, portadas
>   inválidas descartadas y la clave nunca aparece en respuestas.
>   **Sin probar contra el TMDB real** (no hay clave en el entorno).
> - **Panel**: Inicio con 4 cifras (en cola, subiendo, publicados hoy,
>   colaboradores conectados) y actividad con portadas; Catálogo en tarjetas
>   con portada, series agrupadas por temporada y panel de detalle; Trabajos
>   con estados en lenguaje claro, portada y título, y barra de acciones al
>   seleccionar; Colaboradores como personas con su trabajo actual; Ajustes
>   agrupados; tema claro/oscuro con tokens `@theme`. Revisado en el navegador
>   integrado contra un coordinador local con datos de ejemplo.
> - **Rondas de reintento**: un enlace que falla ya no bloquea la cola; tras
>   agotar sus intentos queda marcado y, cuando no queda nada pendiente, se le
>   da otra ronda (máx. 3, separadas ≥ 30 min; migración 7, columna `rounds`).
>   `next_job` sólo sirve los reintentos cuando no quedan pendientes nuevos.
>   Pendiente: bajar los reintentos internos del worker
>   (`crates/worker/src/runner.rs`).

> **Validado real: AllDebrid → Vipernews → NZB (2026-12-03)** — CLI con `REBORN_HOME`
> aislado, cuenta de 40 conexiones al 75 % (30), grupo `alt.binaries.test`, archivo
> *Big Buck Bunny* (CC-BY, 276,13 MB) por un enlace de AllDebrid. `reborn check` confirmó
> autenticación y permiso de publicar. Subida a ~40 MB/s, 386 segmentos, 0 reintentos.
> `reborn download` reconstruyó el archivo desde Vipernews con el mismo SHA-256
> (`ae510058…7658`). El número de conexiones abiertas **no se midió desde fuera** (la
> subida duró ~7 s y el muestreo con `lsof` no las captó); el tope de 30 lo garantiza el
> código y sus tests.
>
> **Validado real en modo colaborar con la `.app` nueva (2026-12-03)**: alta de 3 pasos
> (AllDebrid → Vipernews 40 × 75 % → token de uploader) contra el coordinador desplegado,
> con la cola vaciada y sólo *Big Buck Bunny* importado. El worker arrancó solo, cogió el
> trabajo y publicó los 386 segmentos. Conexiones a Vipernews medidas desde fuera con
> `lsof` cada 0,5 s: subida escalonada 1 → 11 → 17 → 22 → 28 → 30 y **máximo 30**, nunca
> más. El NZB generado (identificadores nuevos) reconstruye el archivo con el mismo
> SHA-256 (`ae510058…7658`).
>
> **Puesta a punto para colaborar (2026-12-03)** — **Simulado** (mocks) salvo que se indique:
> - **Tope de conexiones estricto**: las reconexiones de descarga (`ConnPool::reconnect`,
>   `body_with_retries`) cierran la sesión vieja antes de abrir la nueva; con varios
>   trabajos a la vez el tope se reparte entre ellos.
> - **% de conexiones por cuenta** (`usage_percent`, 75 % por defecto, configurable en la
>   app y con `--usage-percent` en la CLI): 40 conexiones al 75 % → 30. Configs antiguas = 100 %.
> - **"Too many connections"** (400/481/482/502 con ese texto) ya no para el worker como si
>   fueran credenciales malas: espera y reintenta; si otras conexiones siguen publicando,
>   la que no cabe espera sin gastar intentos (test e2e con servidor limitado a 2).
> - Escritura del artículo con timeout por trozo (64 KiB) en vez de 60 s para todo: una
>   subida lenta ya no se confunde con una conexión muerta. Rechazos por duplicado con backoff.
> - Cabecera `Date:` (RFC 5536) en cada artículo. Arranque escalonado de las conexiones (100 ms).
> - **Reanudar un NZB sin releer desde 0**: `open(offset)` empieza en el segmento que contiene
>   el desplazamiento (comprobado con su offset yEnc). Errores de protocolo/códigos inesperados
>   ya no se reintentan como temporales. Artículo ausente a mitad de archivo = fallo permanente
>   sin reabrir (regresión 0.1.7: 26 relecturas en 8 min).
> - **Origen y destino separados**: `source` (AllDebrid | Usenet) y `source_usenet_profile`;
>   si origen y destino son la misma cuenta comparten conexiones (D35), si no, cada una usa
>   su tope. El worker anuncia al coordinador qué puede descargar (`supports_hoster_source`,
>   por defecto `true` para workers antiguos) y el coordinador no le da lo que no puede hacer.
> - **App de escritorio sólo para colaborar**: alta en 3 pasos (origen, destino, token de
>   uploader), pantalla única con estado + Pausar/Reanudar + velocidades + red, ajustes en
>   panel lateral, errores en lenguaje claro con botón para corregirlos, arranque automático
>   del worker y Pausar/Reanudar en la bandeja. Eliminados el modo independiente y las
>   pestañas Transferencias/NZB/Colaborar; cuotas, descansos y horario siguen en el backend
>   pero no en la UI. Revisada en navegador con IPC simulado (claro/oscuro/estrecho);
>   **sin probar en la `.app` compilada**.

> **Renombrador multimedia (pestaña de la app de escritorio, 2026-12-03)** — **Simulado**:
> renombrado local de películas y series que reproduce tinyMediaManager 3.1.18 con los
> ajustes de la versión «Palantir» (plantillas de `movies.json`/`tvShows.json`, prefijos de
> título, extensiones, `:` → `-` en películas, carpeta «Specials», idiomas ISO 639-2/T).
> Independiente de subidas, descargas, coordinador, Usenet, Telegram, AllDebrid, PAR2 y NZB.
> - Código en `apps/desktop/src-tauri/src/media_renamer/` (motor JMTE, parser de nombres y
>   episodios, puntuación de coincidencias y reglas de elección automática de tmm, TMDB v3,
>   TheTVDB v4 o TMDB TV si no hay clave de TheTVDB, MediaInfo) y `src/pages/MediaRenamer.tsx`.
> - MediaInfo: `<nombre>-mediainfo.xml`, `libmediainfo` cargada en tiempo de ejecución si está
>   instalada (`REBORN_MEDIAINFO_LIB`, junto al ejecutable o Homebrew) o, si no, lectura propia
>   de cabeceras MKV/MP4 marcada como aproximada. No se usa Java ni tmm.
> - Claves de TMDB/TheTVDB en el llavero (`media_renamer.*`), de sólo escritura desde la UI;
>   ninguna clave en el código. Peticiones con `net_guard` (STRICT).
> - Renombrado que nunca sobrescribe (`renamex_np(RENAME_EXCL)` / `renameat2(RENAME_NOREPLACE)` /
>   `MoveFileExW` sin reemplazo), detección de conflictos y duplicados antes de renombrar,
>   reversión por elemento si falla a mitad y «Deshacer último».
> - Pruebas: 48 (+1 manual con vídeo real) en `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`, incluidas
>   las de extremo a extremo contra `reborn_testkit::metadata_mock` (TMDB/TheTVDB simulados:
>   paginación, 429, token caducado, IMDb, episodios es→en, escaneo → identificación →
>   elección manual → renombrado). UI revisada en navegador con IPC simulado.
> - Binarios del RAR de Palantir comprobados sin ejecutarlos: los 90 archivos presentes coinciden
>   con los SHA-256 de `digest2.txt` de getdown; las 2287 entradas de `tmm.jar` llevan la fecha del
>   build oficial (2023-02-12) y los literales de las clases de renombrado y análisis coinciden con
>   la fuente de 3.1.18. `MediaInfo.dll` (sólo Windows) es la 22.12 oficial. La personalización de
>   Palantir está sólo en `data/` (`tmm.json`, `movies.json`, `tvShows.json`), que es lo portado.
> - Desviaciones documentadas en el código: no se apilan carpetas (`CD1/`, `CD2/`), los `.nfo`
>   no se tocan (Palantir los borraría) y el modo «una película por carpeta» exige año en la carpeta.
> - `libmediainfo` 22.12 oficial incluida en la app (`scripts/fetch-mediainfo.sh`, SHA-256 fijado):
>   la de Windows y la de macOS son idénticas byte a byte a las de Palantir; Linux usa la
>   compilación autocontenida de MediaArea (sólo depende de libc/libstdc++/zlib). Probada en local
>   cargándola desde Rust (versión 22.12) con un MKV real HEVC + E-AC-3/AC-3: mismos datos que el
>   lector propio.
> - **Sin validar con servicios reales** (sin claves de TMDB/TheTVDB).

## Resumen por fase

| Fase | Estado |
|---|---|
| 1. Investigación técnica | Hecha → `docs/research.md` |
| 2. PoC del motor | **Simulado**: streaming → yEnc → NNTP → NZB → reconstrucción con SHA-256 idéntico; memoria acotada hasta 100 GB |
| 3. Proveedores | AllDebrid **Simulado**; NNTP+TLS **Simulado**; llavero del SO **Implementado** (no probado con el llavero real para no tocar el del usuario); checkpoints **Simulado** |
| 4. Motor completo | concurrencia, backpressure, pausa/reanudación, limitadores en caliente, nombres aleatorios, descansos/cuotas/horarios **Simulado** |
| 5. Coordinador | cola, leases, heartbeats, reaper, deduplicación, catálogo, NZB, auth **Simulado** (incluida concurrencia de 50 workers) |
| 6. Búsqueda | catálogo interno + Newznab **Simulado**; validación real **Bloqueado** (sin indexador, no bloquea el MVP) |
| 7. Escritorio (Tauri) | **Implementado**: asistente, inicio, transferencias, NZB, colaborar, ajustes, bandeja, es/en; UI verificada en navegador con IPC simulado; `.app` de macOS compilado y arrancado |
| 8. Panel admin | **Implementado** y verificado en navegador contra el coordinador real local (login, importación, tokens, móvil) |
| 9. Seguridad/distribución | gitleaks (hook + CI), cargo-deny OK, workflows de CI **Implementado**; imágenes Docker coordinador/worker **construidas** y coordinador **probado con compose** (healthy, no root, sólo lectura, panel embebido, ~4 MB RAM); DMG local falló por permisos de automatización de Finder (CI lo genera) |
| Compatibilidad NZB | **Probado con clientes reales** (SABnzbd 5.1.3, NZBGet 26.3) contra NNTP simulado: SHA-256 idéntico en todos los casos; limitación documentada de NZBGet con varios archivos del mismo tipo y nombres aleatorios (docs/compatibility.md) |
| 10. Validación final | **Bloqueado**: requiere credenciales reales y autorización de publicación |

## Pruebas y resultados

- `cargo test --workspace`: **139 pruebas, 0 fallos** (+1 de memoria manual).
  E2E del motor repetidas 5 veces y del modo coordinado 4 veces sin fallos.
- `cargo clippy --workspace --all-targets -- -D warnings`: limpio.
- Remitente y Message-ID aleatorios por trabajo (D32): pruebas de formato y
  unicidad, persistencia en reanudación, actualización de bases de checkpoint
  anteriores y E2E que comprueba el `From:` de cada artículo publicado.
- `cargo deny check`: advisories, bans, licenses, sources OK (tras sustituir
  `chrono`/`chrono-tz`, marcados sin mantenimiento, por `jiff`).
- Memoria (release, macOS arm64): 1 / 10 / 100 GB, heap vivo pico 28 / 35 /
  84 MB (42 MB del índice del mock), ~570–608 MB/s, SHA-256 y CRC32 de cada
  segmento verificados.
- Frontends: `tsc --noEmit` y `vite build` OK (admin y escritorio).
- Cola de NZB externos en **Catálogo → Cola de NZB externos**. Acepta lotes
  generados por `scripts/external-nzb-batches.py`, recupera el XML de NZBIndex,
  lo guarda en el catálogo con las asociaciones TMDB y envía el adjunto al
  Telegram configurado. Registra el identificador de mensaje. La cola persiste
  en SQLite y deja para revisión los envíos sin confirmación. **Simulado**
  (reanudación, deduplicación, entrega del adjunto y registro del recibo).
  **Validado real** en `reborn-vps` el 2026-11-30 con *La Odisea*
  (TMDB 1368337). El SHA-256 del NZB del catálogo coincide con el de NZBIndex
  y Telegram confirmó el adjunto con el mensaje 18. El piloto procesó un
  único elemento y no transfirió vídeo.
  Nombre del adjunto y resumen de Telegram enriquecidos a partir del
  asunto de la publicación y los metadatos del NZB. Incluyen el nombre
  publicado, el tamaño anunciado, la fecha, los datos TMDB y el SHA-256
  del adjunto. **Simulado** (adjunto multipart y descarte de NZB que solo
  contienen archivos `.bin`).
  **Validado real** en el Mac el 2026-11-30. La cola contiene las 189.524
  referencias de los 948 lotes. Telegram confirmó el reenvío de *La Odisea*
  con el mensaje 19. El panel muestra los totales por estado y se comprobó
  el reenvío de dos NZB cuya codificación se reparó conservando los mismos
  identificadores y números de segmento.
  La descarga de dos NZB en paralelo funciona de forma independiente del
  envío secuencial a Telegram. El grupo utiliza un intervalo de 3,1 s y
  los reintentos por límite de envíos quedan persistidos en SQLite.
  El búfer admite hasta 120 NZB sin enviar y reserva 5 GiB libres en Unix
  antes de iniciar más descargas. **Validado real** en el Mac el 2026-11-30
  con el mismo catálogo, las mismas 189.524 referencias y los 148 recibos
  previos conservados tras actualizar el coordinador.
  Los enlaces de NZBIndex pueden importarse en la cola normal de workers
  con `reborn-coordinator import-nzb-worker-links`. Los workers compatibles
  reconstruyen los artículos por NNTP en streaming y generan un NZB nuevo
  con nombres aleatorios. **Simulado** con NNTP local, incluida la lectura
  desde un desplazamiento y la comprobación de SHA-256 tras republicar.
  **Validado real** en el Mac el 2026-11-30 para el alta de los 189.524
  enlaces. La cola de workers queda en pausa y la importación automática
  de NZB desactivada. **Pendiente** la publicación en Usenet real.
  Piloto real del worker actualizado el 2026-12-01 con *Amores circulares*
  (TMDB 954323). **Bloqueado** porque Usenet.Farm devolvió NNTP 430 para
  el primer segmento en dos intentos. NZBIndex y Binsearch apuntaron a
  la misma publicación. No se inició ningún envío NNTP y la cola sigue
  en pausa.
  Piloto alternativo el 2026-12-01 con *Bateadores 1x25*. **Validado real**
  en Usenet.Farm usando su servidor IPv4. Se reconstruyeron los 399
  segmentos del original, se publicaron 556 segmentos con identificadores
  nuevos y el nombre aleatorio `iqb6wp6ch7ioqqaddjayytrtve.avi`, y el
  segundo archivo reconstruido dio el mismo SHA-256. La publicación se
  reanudó desde el progreso persistido tras una parada, sin reinicios de
  archivo ni segmentos huérfanos. El NZB quedó verificado en el catálogo
  y los 189.523 trabajos restantes siguen en pausa.
- gitleaks: sin hallazgos en el historial.
- Tamaño anunciado por AllDebrid distinto del real (error visto en un worker
  real: `size is 5210277942, expected 42`): en la recuperación por
  `SourceChanged`, el worker usa el tamaño que da el servidor de descarga para
  los archivos no terminados. **Simulado** (mock que anuncia 42 bytes); sin
  validar contra el caso real ni conocer aún por qué AllDebrid anunció 42.
- Nombre de archivo de relleno de AllDebrid (visto en real: `link/infos`
  devolvió "alldebrid.com for a fast premium link generator" para un `.mkv`
  de 1fichier): el resolver busca el nombre real en `link/unlock`, luego en
  `Content-Disposition` y luego en la URL de descarga. **Simulado** (mock). En
  real (2026-11-30) el mismo enlace dio el nombre correcto por las tres vías
  (`reborn probe` muestra ahora las tres), así que el relleno es puntual y no
  se ha podido reproducir.
- Falso `LINK_DOWN` de AllDebrid (reportado por usuarios, 2026-12-04:
  `link/infos` dice `LINK_DOWN` pero `link/unlock` sí desbloquea el enlace):
  el resolver ya no da el enlace por muerto solo por `link/infos`; lo confirma
  con `link/unlock` y, si desbloquea, usa su nombre y tamaño. **Simulado**
  (mock); pendiente de validar con un enlace real afectado.
- API pública Newznab en el coordinador (`GET /api`, sin clave, 120
  peticiones por minuto e IP): búsqueda por TMDB, temporada y episodio,
  por título y descarga del NZB; ver `docs/protocol.md`. **Simulado**
  (prueba HTTP de extremo a extremo con catálogo de prueba); pendiente de
  validar con Prowlarr/Sonarr y addons reales.
- Estado y versión de los workers en el panel: pedir trabajo marca al worker
  disponible y cada petición registra la versión de su `User-Agent`.
  **Validado real** (VPS, 2026-12-04): `slc13` pasó a 0.1.11 y salió de
  "pausado" al desplegar.
- Panel del worker (Inicio): velocidad total, conexiones NNTP abiertas,
  cola y colaboradores activos de la red, estado de la conexión con el
  coordinador, último error en lenguaje claro, cuota diaria, caducidad del
  premium de AllDebrid y aviso de versión nueva. Coordinador: endpoint
  `GET /api/v1/worker/overview` (solo cifras agregadas) y respaldo de cada NZB
  en un grupo de Telegram configurable desde el panel. **Simulado** (falso
  servidor de Telegram, coordinador y worker de prueba) y UI revisada en el
  navegador con IPC simulado; sin probar con Telegram real ni en la app
  compilada.
- Borrado de entradas del catálogo desde el panel del coordinador
  (`DELETE /api/v1/admin/catalog/{id}`): si era el último archivo de su NZB,
  borra también el NZB y deja el trabajo como fallido para reintentarlo. El
  mensaje de Telegram ya no repite nombre y tamaño cuando hay un solo archivo.
  Borrado de trabajos que no están en curso (`DELETE /api/v1/admin/jobs/{id}`):
  lo publicado sigue en el catálogo y el enlace se puede volver a importar.
- Cada enlace se importa como película (`tmdb,enlace,prioridad,calidad,audio`)
  o episodio (`tmdb,temporada,episodio,enlace,prioridad,calidad,audio`); todos
  los campos son obligatorios y las líneas incompletas se rechazan indicando
  línea y motivo. El catálogo hereda esos datos; se pueden editar (validados)
  en Trabajos y Catálogo, con pestañas Películas / Series. **Simulado**
  (pruebas de store/API y panel revisado en local).
- Trabajos: paginación con total y tamaño de página; acciones masivas
  (eliminar, cancelar, reintentar, prioridad) sobre los seleccionados o sobre
  todos los que coinciden con el filtro (los que no aplican se saltan).
- Prioridad por contenido (TMDB; en series + temporada y episodio): lo nuevo
  se reparte antes que lo repetido (ya en el catálogo o subiéndose/subido por
  otro trabajo); los repetidos se importan igual, se marcan «Repetido» y se
  suben al final. **Simulado** (pruebas y panel en local).
- Importación de archivos de cualquier tamaño: el panel los envía por partes
  de ~2 MB con progreso; se aceptan comillas tipográficas y se avisa si la
  línea es del otro tipo. Índices para paginar y reparto por estado: con
  ~600 000 trabajos en local, importar 36 MB ≈ 13 s, cada página 20–100 ms,
  elegir el siguiente trabajo < 1 ms y eliminar todos ≈ 4 s. **Simulado**
  (medido en local, compilación release); sin desplegar.
  **Simulado** (pruebas de API); sin probar en el despliegue real.
- Revisión de seguridad independiente: 0 críticos/altos; 6 defectos medios/bajos corregidos con pruebas (ver docs/security.md).

- **NZB comprimidos en el coordinador** (D33): `nzb/{id}.nzb.zst` con zstd -3,
  ~4,2× más pequeños (estudio en `docs/nzb-compression.md`). La descarga
  devuelve XML normal y los `{id}.nzb` antiguos siguen funcionando.

## Bloqueos (requieren al usuario)

1. **Cuenta Usenet con permiso de publicación** + autorización expresa para una
   publicación real de prueba en un grupo autorizado.
2. **API key de AllDebrid** + enlace a contenido propio/autorizado.
3. Indexador Newznab (opcional; el usuario no tiene).
4. Certificados de firma (Apple Developer ID / Authenticode) para evitar
   avisos de Gatekeeper/SmartScreen.

## Despliegue

- Repositorio público en GitHub (2026-11-29).
- **Coordinador de producción en la VPS** (`reborn-vps`): binario
  `/usr/local/bin/reborn-coordinator` con el servicio systemd `reborn-coordinator`,
  datos en `/hdd/reborn` y Caddy delante (procedimiento en docs/deployment.md,
  «Sin Docker»). Ya no está en Dokploy; la primera prueba allí (2026-11-29, con
  `deploy/compose.dokploy.yaml`) dio `/healthz`, panel y login correctos.

- **Nombres siempre aleatorios** (D29): eliminada la opción de publicar con el
  nombre original en la app, la CLI y la configuración. Pruebas: el motor por
  defecto no deja el nombre en cabeceras ni NZB; una configuración antigua con
  `"naming": "original"` carga y se ignora.
- **Comunidad en el Inicio** (D31): apodo, colaboradores conectados, velocidad
  de toda la red, ranking y progreso del catálogo. Pruebas: unitarias del
  coordinador (agrupación por apodo, anónimos, velocidad entre heartbeats,
  títulos, ranking con el propio puesto, interruptor), HTTP (perfil, caché,
  interruptor) y extremo a extremo con un worker real contra NNTP simulado.
  Carga medida: 300 000 trabajos y 300 equipos → cálculo ~60 ms, 200
  peticiones simultáneas en 1 s, 13 MB de RAM.

- **Generación PAR 2.0 en streaming** (D37): implementada en `crates/par2`
  (0 dependencias externas, 0 disco, SIMD `AVX2`/`SSSE3`/`NEON` + pool por
  núcleo, activada por defecto al 5 % con techo de 128 MiB/archivo) e integrada
  en motor, checkpoint SQLite (`par2_sets`), worker, CLI (`--par2`,
  `--par2-max-ram`) y coordinador (`accepts_par2_companions`). Validado con
  `par2cmdline` 0.8.1 real (verificación y reparación de archivos MKV con
  *slices* destruidos), pruebas E2E/coordinadas contra NNTP simulado y
  compilación cruzada `x86_64-pc-windows-msvc`. Pendiente: validación con
  publicación real en Usenet y ejecución nativa en Windows/x86_64.

- **Verificación opcional de réplicas en el coordinador** (D39, 2026-12-04) — **Simulado**:
  - Migración SQLite 9 (`nzb_replicas` con índice en `next_check_at`, más
    `worker_checked`, `worker_not_propagated`, `worker_cross_server`,
    `worker_check_ms` en `nzbs`).
  - Hasta 5 cuentas Usenet de comprobación en *Ajustes* (contraseñas en
    `reborn_core::Secret`, solo escritura, nunca devueltas por la API; endpoints
    con CSRF para listar, guardar, borrar y probar conexión con login + `STAT`).
  - Verificador en segundo plano (`crates/coordinator/src/replica.rs`): sin
    bloquear el store durante E/S o red, un NZB a la vez por cuenta, `STAT`
    pipelined en lotes de 500 (`stat_all`) + muestra pequeña `BODY`
    (primer/último segmento de cada archivo + hasta 6 al azar, máx. 16)
    validada con `reborn_yenc::decode_part` (CRC32 + tamaño + offset). Reintento
    incremental de segmentos ausentes a 10 min, 30 min, 2 h, 6 h y paso a
    `unavailable` + auditoría + reencolado a las 24 h; mantenimiento semanal
    (32 `STAT` al azar con tope horario) para detectar retiradas DMCA; adelanto
    a 30 s cuando el worker reporta `cross_server=true` y `not_propagated=0`.
  - Puerta en Newznab (`store/public_catalog.rs` y `GET /api?t=get`): con 0
    cuentas comportamiento idéntico al previo; con ≥ 1 cuenta solo expone
    `verified`. Panel admin actualizado en *Ajustes*, *Catálogo* (estado de
    réplica, detalle por cuenta y «Comprobar ahora», en consultas SQL por lotes
    sin N+1) e *Inicio* (contadores y tiempo medio de comprobación).
  - **Rendimiento medido contra `MockNntp`** (`cargo test --release -p reborn-coordinator --test replica benchmark_50k -- --nocapture`,
    50 000 segmentos, 10 conexiones): **1 110 ms (~45 037 STAT/s)** en *release*
    (1 229 ms / ~40 695 STAT/s en *debug*), descargando solo **8 segmentos
    `BODY`** (sin descarga completa). Referencia en proveedores reales:
    ~1 000–5 000 STAT/s con 10 conexiones (~480 STAT/s con 1 conexión).
  - **Pendiente de validación real** contra cuentas Usenet reales (Omicron/Easynews/Newshosting).

## Pendiente (sin bloqueo)

- Verificación completa de coincidencias descargando en streaming desde la UI
  del coordinador (hoy: la confirmación exige un SHA-256 verificado manualmente).
- Actualizaciones automáticas firmadas (estructura de Tauri preparada,
  `createUpdaterArtifacts: false` hasta tener claves de firma).
- Modo coordinado con más de una transferencia simultánea (el modo
  independiente ya respeta `max_concurrent_jobs`, 1 por defecto; el bucle
  coordinado procesa un trabajo cada vez).
- Renombrador multimedia: validar con claves reales de TMDB/TheTVDB y con las
  instalaciones de la release (macOS, Windows y Linux) que la `libmediainfo` incluida carga.
