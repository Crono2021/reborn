# Arquitectura

## Visión general

```
┌──────────────── Worker (escritorio / CLI / Docker) ────────────────┐
│  credenciales (llavero del SO)   límites · descansos · cuotas      │
│                                                                    │
│  AllDebrid API ──▶ ByteSource (HTTP streaming, Range si existe)    │
│                       │                                            │
│                       ▼   buffers acotados (presupuesto, 64 MB)    │
│                 Motor de transferencia                             │
│        lector ─▶ cola ─▶ N publicadores (yEnc + POST/STAT)         │
│          │ SHA-256/CRC32         │                                 │
│          └─▶ checkpoints SQLite ◀┘ (sólo metadatos)                │
│                       │                                            │
│                       ▼                                            │
│                NZB + manifiesto privado                            │
└───────────────┬────────────────────────────────────────────────────┘
                │ HTTPS, modelo pull (el worker pregunta)
                ▼
┌────────────── Coordinador (Axum + SQLite WAL, autohospedado) ──────┐
│ cola · leases · catálogo · NZB · indexadores · estadísticas · panel │
└────────────────────────────────────────────────────────────────────┘
```

El contenido de los archivos **nunca** pasa por el coordinador ni se escribe
en disco: fluye de AllDebrid al proveedor Usenet a través de la RAM del
worker.

## Crates

| Crate | Responsabilidad |
|---|---|
| `core` | `Secret` y redacción de logs, unidades (KB/s, MB/s, Mbps), IDs aleatorios CSPRNG, SHA-256 reanudable, configuración TLS común |
| `obfuscate` | semilla determinista por trabajo (cabeceras aleatorias por artículo) y sanitizador en streaming *in-place* de metadatos MKV/WebM (agnóstico de destino) |
| `par2` | codificador PAR 2.0 en streaming (0 disco, RAM acotada, SIMD $GF(2^{16})$ `AVX2`/`SSSE3`/`NEON` + pool multihilo con *tiling* L1) |
| `yenc` | codificación/decodificación yEnc 1.3 multiparte, CRC32 |
| `nzb` | modelo NZB 1.1, escritor, parser endurecido |
| `nntp` | cliente NNTP asíncrono (TLS obligatorio salvo loopback), artículos con protección contra inyección de cabeceras |
| `providers` | traits `SourceProvider` / `ByteSource`, `HttpByteSource`, protección SSRF |
| `provider-alldebrid` | cliente API v4, normalización de enlaces, magnets, enlaces diferidos |
| `transfer` | motor de streaming, checkpoints, limitadores, pausa/cancelación, nombres aleatorios, verificación y restauración |
| `testkit` | mocks: NNTP, origen HTTP sintético, API AllDebrid |
| `cli` | binario `reborn`, servidor Axum y frontend embebido para `reborn web` |
| *(fases siguientes)* `protocol`, `worker`, `coordinator`, `indexers`, `apps/desktop`, `apps/admin` |

Extensiones futuras (Real-Debrid, Premiumize, WebDAV, HTTP directo, archivos
locales) implementan `SourceProvider`/`ByteSource`; el motor no cambia. PAR2
se añadiría como una etapa adicional que consume los mismos segmentos.

## Interfaces locales del worker

`reborn_worker::service::LocalService` comparte configuración, comprobaciones
de cuentas, estado y ciclo de vida del worker entre Tauri y `reborn web`.
El frontend elige entre IPC de Tauri y llamadas JSON a `/api`. Los comandos
del renombrador multimedia y la bandeja pertenecen a la app de escritorio.

`reborn web` sirve el frontend embebido y ejecuta el bucle coordinado en el
mismo proceso. Usa las mismas rutas de configuración, límites y checkpoints
que `reborn worker`. El apagado cancela el bucle y espera a que se detenga
mientras Axum termina de atender las conexiones. El modelo de sesión y los
límites de exposición se describen en [seguridad](security.md#interfaz-web-del-worker).

## Motor de transferencia

1. **Lector**: abre el origen en el offset de reanudación, lee exactamente
   `segment_size` bytes por segmento (700 KiB por defecto), actualiza SHA-256 y
   CRC32 del archivo, calcula el CRC32 del segmento y **persiste el Message-ID
   planificado antes de publicar**. Antes de leer cada segmento adquiere del
   semáforo de memoria su coste (bytes crudos + peor caso codificado). Si el
   presupuesto está agotado, el lector se bloquea y deja de leer del socket:
   *backpressure* hasta el servidor de origen.
2. **Publicadores** (N = conexiones NNTP): codifican yEnc, aplican el limitador
   global de subida y publican. Ante un resultado ambiguo (conexión perdida tras
   enviar el artículo) reconectan y hacen `STAT` del Message-ID antes de
   re-publicar.
3. **Colector**: recibe confirmaciones fuera de orden y avanza el
   «prefijo contiguo confirmado» `k`, guardando junto a él el estado SHA-256 y
   CRC32 que cubre exactamente los bytes `0..k`.
4. **Finalización**: sólo si los `total` segmentos están confirmados se marca
   el archivo como completo y se genera el NZB.

Memoria: medida en `tests/memory.rs` (ver docs/testing.md). El heap vivo está
acotado por el presupuesto; sólo crecen metadatos proporcionales al número de
segmentos (entrada de NZB ≈ 100 B por segmento ≈ 0,15 MB por GB).

### Reanudación

| Situación | Estrategia |
|---|---|
| Origen con Range | reabre en el segmento `k-1`, compara su CRC32 con el publicado (detecta cambios), restaura SHA-256/CRC32 en la frontera `k` y continúa |
| Origen sin Range | vuelve a leer desde 0 y **no re-publica**: verifica el CRC32 de cada segmento ya confirmado y recalcula los hashes |
| Segmentos posteriores ya confirmados (fuera de orden) | verificación de CRC32 y se omiten |
| Segmentos `planned` (resultado desconocido) | `STAT` del Message-ID guardado; si existe se confirma, si no se publica con **el mismo** Message-ID |
| El contenido cambió (tamaño, ETag, Last-Modified o CRC32 distinto) | error `SourceChanged`; recuperación controlada con `reset_file`: los IDs antiguos pasan a `orphan_segments` y el archivo se rehace con IDs nuevos |
| URL de descarga caducada | se pide una nueva a AllDebrid (`link/unlock`) y se reanuda |

### Garantías de publicación (y sus límites)

NNTP no ofrece transacciones con el coordinador ni con el checkpoint local, por
lo que **no se garantiza exactly-once**. Lo que sí se garantiza:

- *Como mucho un artículo por Message-ID*: el ID se persiste antes del POST y
  se reutiliza en cada reintento; los servidores rechazan IDs duplicados (y el
  motor trata ese rechazo como confirmación).
- Un artículo publicado cuya confirmación se perdió (desconexión tras el `240`
  o caída antes de persistir) se reconcilia con `STAT` al reanudar.

Casos residuales en los que puede haber duplicados o huérfanos (documentados
también en docs/security.md):

1. El servidor acepta el artículo pero `STAT` todavía no lo ve (propagación
   interna del proveedor) y el reintento llega a otro servidor del clúster que
   no detecta el duplicado.
2. `reset_file` tras un cambio del origen: los artículos antiguos quedan en
   Usenet como huérfanos (registrados en `orphan_segments`).
3. Dos workers con el mismo trabajo si un lease expira mientras el primero
   sigue publicando: el coordinador lo minimiza (fencing por token; el worker
   deja de publicar al perder el lease), pero el primer worker puede completar
   un POST en curso.

## Nombres aleatorios

- Siempre (D29): el nombre publicado (yEnc `name=`, subject, NZB) es un
  identificador aleatorio de 128 bits (base32) **por trabajo**, seguido del
  sufijo de volumen o la extensión (`<id>.part01.rar`, `<id>.mkv`,
  `<id>-2.mkv`…). Ver docs/compatibility.md.
- Se genera una vez y se persiste en el checkpoint antes del primer segmento ⇒
  estable en reintentos y reanudaciones.
- La correspondencia con el nombre original sólo está en el checkpoint local y
  en el **manifiesto privado** (`*.manifest.json`, ignorado por git).
- Los clientes NZB descargan con el nombre aleatorio (o lo renombran al del
  trabajo); `reborn nzb restore` localiza cada archivo por nombre o por tamaño
  + SHA-256 y lo renombra sólo si el hash coincide.
- El contenido no se modifica ni se cifra; se expone la extensión, no el nombre.

## Remitente y Message-ID (D32)

- Cada trabajo publica con una identidad aleatoria propia: `From:` (`nombre@dominio`
  o `nombre <nombre@dominio>`) y el mismo dominio aleatorio a la derecha de
  sus Message-ID. No hay valor fijo configurable: un remitente común a todas
  las subidas permitiría enlazarlas buscándolo.
- Se elige al empezar el primer archivo del trabajo y se guarda en la tabla
  `job_identity` del checkpoint ⇒ estable en reintentos y reanudaciones; el
  NZB (`poster`) usa el mismo valor.
- Los Message-ID ya planificados no cambian nunca (D3): un trabajo empezado con
  una versión anterior conserva los IDs que ya tenía y sólo los segmentos
  nuevos usan la identidad nueva.

## Ofuscación por artículo y sanitización MKV (D36)

- El crate `reborn-obfuscate` es independiente de Usenet y reutilizable desde
  cualquier destino (`reborn obfuscate` en CLI o integrado en `Engine`).
- En el perfil por defecto (`strong`):
  - Cada artículo NNTP deriva deterministamente de una semilla privada de
    256 bits por trabajo (guardada en `job_identity.obfuscation_seed`) su
    propio `Subject:`, `From:`, dominio de `Message-ID` y `yEnc name=` (sin
    extensión ni patrón `yEnc (p/t)`), evitando la correlación entre segmentos
    mediante cabeceras. Si hay varios grupos configurados, rota por archivo.
  - El NZB conserva el `<file subject>` estándar con el nombre aleatorio y su
    extensión (`<id>.mkv`) para compatibilidad directa con streaming NNTP
    (Stremio, Nuvio, NZBDav, AltMount) y clientes NZB.
  - El sanitizador MKV/WebM (`MkvSanitizer`) limpia en streaming (0 disco,
    RAM O(1)) y *in-place* con el mismo tamaño exacto en bytes `Title`,
    `DateUTC`, `MuxingApp`, `WritingApp`, etiquetas identificativas en `Tags`
    y sustituye `SegmentUID` (recalculando el `CRC-32` de `Info`/`Tags`), sin
    modificar `Tracks` (audio, subtítulos, idiomas, flags), `Attachments`
    (fuentes ASS), `Chapters`, `SeekHead`, `Cues` ni `Cluster`.
- El perfil `standard` conserva el comportamiento anterior por trabajo (D32)
  sin sanitización de contenedor.

## Redundancia PAR 2.0 en streaming (D37)

- Activada por defecto (**5 %**, techo de RAM del codificador
  **auto-dimensionado a la máquina** — `clamp(RAM total / 16, 128 MiB,
  1 GiB)`, detectada de `/proc/meminfo` en Linux con *fallback* de 128 MiB —
  por archivo para bloques de recuperación + metadatos IFSC/checksums, aparte
  del `buffer_budget` de 64 MiB del motor de streaming; 0 disco; desactivable
  con `--par2 0` o ajustable con `--par2` / `--par2-max-ram`, cuyo valor
  explícito siempre gana y es el único que se persiste en el archivo de
  configuración).
- Durante la lectura del archivo (`read_loop`), cada segmento se comparte
  *zero-copy* (`Bytes`) entre los publicadores NNTP y una tarea dedicada de
  `reborn-par2` que calcula en paralelo (pool de hilos persistente por núcleo +
  *tiling* L1 de 16 KiB + SIMD `AVX2`/`SSSE3`/`NEON` sobre $GF(2^{16})$) los
  bloques de recuperación solapados con MD5 y CRC32.
- El tamaño de *slice* se alinea siempre a un múltiplo de `segment_size` para
  mantener $\le 2.000$ *slices* por archivo (dentro del límite PAR 2.0 de
  32.768) y ajustar los bloques de recuperación + metadatos al techo de RAM sin
  escribir nunca en disco ni degradar a *slices* sub-segmento.
- Al terminar el archivo, el plan PAR 2.0 se guarda atómicamente en SQLite
  (`par2_sets`) junto con la finalización del archivo padre; `<base>.par2` y
  los volúmenes exponenciales `<base>.volXX+YY.par2` se publican desde memoria
  (*zero-copy*) a través del mismo motor (heredando la ofuscación por artículo)
  y se incluyen en el mismo NZB. Si un fallo interrumpe la subida a mitad de
  los volúmenes, el reintento regenera deterministamente los volúmenes desde la
  fuente verificando SHA-256 y reanuda sólo los segmentos pendientes (`STAT`).
- Si un archivo se reanuda a mitad por HTTP `Range` (sin leer desde el byte 0),
  se omite PAR2 para ese archivo y se persiste el aviso (`par2_skipped_on_resume`)
  para no perderlo en reintentos posteriores.
- En modo coordinado, el coordinador anuncia `accepts_par2_companions: true` en
  `ClaimResponse`; contra coordinadores antiguos que no anuncian esa capacidad,
  el worker desactiva PAR2 en ese trabajo para no romper actualizaciones graduales.
