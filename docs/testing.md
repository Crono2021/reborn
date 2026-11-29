# Pruebas

Todas las pruebas automatizadas usan servicios simulados (`crates/testkit`) y
**no** necesitan credenciales ni red externa. Nunca se publica en Usenet real.

```sh
cargo test --workspace                     # unitarias + integración + e2e
REBORN_MEM_TEST_GB=10 cargo test --release -p reborn-transfer --test memory -- --ignored --nocapture
```

## Dobles de prueba

| Mock | Qué simula |
|---|---|
| `nntp_server::MockNntp` | servidor NNTP con AUTHINFO, CAPABILITIES, POST/STAT/BODY, TLS con CA autofirmada, rechazo de Message-ID duplicados, límite de conexiones e inyección de fallos (`AcceptThenDrop`, `DropBeforeStore`, `Reject(code)`); modo `VerifyOnly` que sólo guarda CRC32/offset |
| `http_origin::HttpOrigin` | servidor de descarga con contenido sintético determinista, Range on/off, ETag, cortes a mitad de flujo, *throttling*, cambio de contenido |
| `alldebrid_mock::AllDebridMock` | API v4 de AllDebrid según la documentación: Bearer, formularios, infos/unlock/delayed/redirector, magnets con árbol de archivos, 429 con Retry-After, respuestas no JSON, errores de cuenta |
| `synthetic` | contenido pseudoaleatorio de cualquier tamaño, acceso aleatorio, nunca almacenado |

## Cobertura actual (Fase 2–3)

| Área | Pruebas |
|---|---|
| yEnc | ida y vuelta de los 256 valores, líneas ≤ 129, sin bytes críticos, multiparte con offsets y CRC de archivo, corrupción detectada, inyección en `name=`, *dot-stuffing* |
| SHA-256 reanudable | coincidencia con `sha2` para longitudes/troceos varios; snapshot JSON → restore → mismo resultado |
| NZB | ida y vuelta, XXE / entidades rechazadas, huecos/duplicados de segmentos, IDs y grupos inválidos, límite de tamaño |
| NNTP | POST/STAT/BODY, credenciales incorrectas, publicación no permitida detectada sin publicar, POST ambiguo reconciliable, clasificación 441 (límite vs. rechazo), texto plano bloqueado hacia hosts remotos, TLS: CA privada OK / no confiable rechazada / nombre de host incorrecto rechazado |
| SSRF | IPs privadas/loopback/link-local/CGNAT/IPv4-mapped/NAT64, esquemas, credenciales en URL, IP en decimal/hex, localhost |
| HTTP | flujo completo y con Range, sin Range ⇒ offset 0, URLs caducadas, política estricta bloquea destinos locales |
| Motor e2e | reconstrucción bit a bit (SHA-256), nombres aleatorios sin fugas + manifiesto, fallos ambiguos sin duplicados, reanudación tras cancelación con y sin Range (sin re-publicar), idempotencia de archivo completo, cambio de origen detectado + recuperación controlada, pausa/reanudación, credenciales Usenet erróneas ⇒ error de cuenta, limitador de subida y cambio en caliente, multiarchivo con cortes de descarga, archivo vacío |
| Checkpoints | persistencia de nombre publicado y Message-ID, finalización sólo con todos los segmentos, reset con huérfanos, reapertura de BD |
| Limitador | media global entre tareas, cambio de velocidad durante la espera, ilimitado |
| AllDebrid | validación de API key, restricciones de cuenta, enlace de hoster, enlaces diferidos, refresco de URL caducada, redirectores, magnets con carpetas, magnet no listo, mapeo de errores, 429, respuesta no JSON, política estricta |

## Resultados de memoria (`tests/memory.rs`, release, macOS arm64)

Presupuesto de buffers 64 MiB, segmentos de 700 KiB, 8 conexiones NNTP, mock en
modo `VerifyOnly`, checkpoints en disco. Integridad comprobada: SHA-256 del
motor = SHA-256 sintético y CRC32 de **cada** segmento publicado = CRC32
sintético.

| Tamaño | Segmentos | Throughput | Heap vivo pico | Crecimiento RSS (streaming) |
|---|---|---|---|---|
| 1 GB | 1 396 | ~570 MB/s | 28 MB | 45–50 MB |
| 10 GB | 13 951 | ~565 MB/s | 35 MB | 77–79 MB |
| 100 GB | 139 509 | ~600 MB/s | 84 MB (42 MB = índice del mock) | 141 MB |

El heap vivo (medido con un asignador contador) se mantiene acotado; la
diferencia restante es índice del mock (~300 B/artículo) y memoria que el
asignador del sistema retiene tras liberar. Ninguna estructura del motor
contiene contenido de archivo fuera del presupuesto.

> Estas cifras son **pruebas simuladas** en local: no miden red real ni
> proveedores reales.

## Otras verificaciones

| Qué | Cómo | Resultado |
|---|---|---|
| Coordinador (lógica) | 50 workers concurrentes en conexiones SQLite independientes, leases, fencing, idempotencia, revocación | OK |
| Coordinador (HTTP) | sesión + CSRF, fuerza bruta, tamaño de peticiones, path traversal en NZB | OK |
| Modo coordinado e2e | coordinador real + 2 workers + mocks: 4 trabajos completados una sola vez; cancelación admin detiene publicaciones | OK |
| Planificador | descansos, cuotas con cambio de día en Europe/Madrid, ventanas que cruzan medianoche, cambio de hora (DST) | OK |
| Indexadores | Newznab simulado: búsqueda, NZB, API key errónea, límite local, XML hostil, aislamiento de errores | OK |
| Panel admin | Chrome headless contra coordinador local: login, importación, token de incorporación, vista móvil | OK |
| App escritorio | UI en Chrome headless con IPC simulado; `.app` macOS compilado y arrancado | OK (DMG: pendiente en CI) |
