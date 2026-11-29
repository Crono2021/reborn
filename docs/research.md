# Investigación técnica (Fase 1)

Fecha de consulta: 2026-11-29. Las afirmaciones sobre servicios externos se
basan en su documentación pública a esa fecha; marcadas **[verificar]** las que
requieren validación con el servicio real.

## AllDebrid (API v4) — <https://docs.alldebrid.com/>

- Base `https://api.alldebrid.com`. Autenticación: cabecera
  `Authorization: Bearer <apikey>`. El parámetro `agent` dejó de ser obligatorio
  (changelog 15/01/2025). La API key se obtiene en `alldebrid.com/apikeys` o
  mediante el flujo PIN (`/v4.1/pin/get` + `/v4/pin/check`, válido 600 s).
- Formato de respuesta: `{"status":"success","data":{…}}` o
  `{"status":"error","error":{"code","message"}}`. Respuesta no JSON o sin
  `status` ⇒ fallo (lo dice la documentación).
- Peticiones POST con formulario (`application/x-www-form-urlencoded`); arrays
  como `link[]`, `magnets[]`, `id[]`.
- Endpoints usados y diferencias por tipo de enlace (no todos usan el mismo
  endpoint):
  | Tipo | Flujo |
  |---|---|
  | Enlace de hoster | `link/infos` → `link/unlock` (→ `link/delayed` si devuelve `delayed`) |
  | Redirector / carpeta | `link/redirector` → enlaces de hoster → flujo anterior |
  | Magnet / hash | `magnet/upload` → `v4.1/magnet/status` (`statusCode` 4 = listo) → `magnet/files` (árbol `{n,s,l}`/`{n,e}`) → cada `l` se desbloquea con `link/unlock` |
  | Streaming (calidades) | `link/streaming` (no usado en el MVP) |
- Límites publicados: **12 req/s y 600 req/min** (exceso ⇒ 429 o 503). Magnets:
  30 activos (`MAGNET_TOO_MANY_ACTIVE`). `link/delayed`: sondeo cada ≥ 5 s.
- Errores relevantes: `AUTH_BAD_APIKEY`, `AUTH_MISSING_APIKEY`,
  `AUTH_USER_BANNED`, `AUTH_BLOCKED` (ubicación/IP no confirmada),
  `MUST_BE_PREMIUM`, `NO_SERVER` (servidores/VPN no permitidos),
  `MAINTENANCE`, `LINK_DOWN`, `LINK_HOST_*`, `LINK_TOO_MANY_DOWNLOADS`,
  `LINK_PASS_PROTECTED`, `MAGNET_*`, `DELAYED_INVALID_ID`.
- Inconsistencias de la documentación: `id` y `premiumUntil` aparecen como
  string en ejemplos y como entero en las tablas (deserialización tolerante);
  `magnet/files` aparece como `/v4/` y `/v4.1/` **[verificar]**.
- **HTTP Range no está documentado** para los servidores de descarga. Se
  detecta en tiempo de ejecución (`Accept-Ranges: bytes`, respuesta `206` con
  `Content-Range` coherente). **Verificado con cuenta real (2026-11-29)**: el
  servidor de descarga anuncia `Accept-Ranges` y ETag y los bytes a mitad de
  archivo coinciden al reabrir con offset.
- Caducidad de URLs de descarga: no documentada. Se trata 401/403/404/410
  como «caducada» y se vuelve a llamar a `link/unlock` una vez.
- El hash de un magnet (info-hash BitTorrent) identifica el torrent, no el
  contenido de un archivo concreto: se almacena como `source_id` y nunca se
  compara con un SHA-256.

## NNTP (RFC 3977, RFC 4643, RFC 5536/5537)

- Saludo `200` (publicación permitida) / `201` (no permitida). Muchos
  proveedores responden `201` antes de autenticar: `CAPABILITIES` (101) tras
  `AUTHINFO` es la referencia; si el servidor no lo soporta, la capacidad de
  publicar sólo se sabe publicando (no lo hacemos en la comprobación).
- `AUTHINFO USER` → `381` → `AUTHINFO PASS` → `281`; `481` credenciales
  incorrectas, `482` secuencia, `502` servicio denegado.
- `POST` → `340` enviar, `440` no permitido; artículo terminado en `.\r\n`
  con *dot-stuffing*; `240` aceptado, `441` rechazado.
- `STAT <id>` → `223` existe / `430` no existe. `BODY` → `222`.
- Cabeceras mínimas para publicar: `From`, `Newsgroups`, `Subject`,
  `Message-ID` (el servidor añade `Date`, `Path`, …). Message-ID único
  `<izq@der>`; generarlo en el cliente permite reconciliar.
- Duplicados: los servidores rechazan un `Message-ID` ya existente (441,
  normalmente con texto «435 duplicate»). Esto hace idempotente re-publicar con
  el mismo ID. **No** hay garantía «exactly-once» global: la propagación entre
  servidores del proveedor puede hacer que `STAT` devuelva 430 justo después de
  un `240` **[verificar por proveedor]**.
- No todos los proveedores permiten publicar; algunos limitan conexiones o
  ritmo y responden `400`/`502`/`441` con texto («too many connections»,
  «slow down»).

## yEnc 1.3 — <http://www.yenc.org/yenc-draft.1.3.txt>

- Salida `(byte + 42) mod 256`; escapar NUL, LF, CR, `=` con `=` y `+64`.
  Escapamos además TAB/espacio al inicio/fin de línea y `.` al inicio de línea.
- Multiparte: `=ybegin part= total= line= size= name=` / `=ypart begin= end=`
  (1-based inclusivo) / `=yend size= part= pcrc32= [crc32=]`.
- `name=` es el resto de la línea ⇒ se valida contra saltos de línea.

## NZB 1.1

- `<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">`, `<head><meta type=…>`,
  `<file poster date subject>`, `<groups><group>`, `<segments><segment
  bytes number>message-id</segment>`.
- `bytes` convencionalmente es el tamaño del artículo. Los clientes
  (SABnzbd/NZBGet) toman el nombre del archivo del `name=` de yEnc o del
  subject entre comillas.
- Riesgos de seguridad al parsear: XXE y expansión de entidades ⇒ se
  rechazan subconjuntos DTD y entidades no predefinidas.

## Newznab

- API `?t=caps`, `?t=search&q=…`, `?t=get&id=…`, `apikey=` en query (riesgo:
  la key acaba en logs de proxies ⇒ redacción obligatoria). El usuario no
  dispone de indexador: soporte opcional, probado sólo con mock.

## Compatibilidad de nombres aleatorios

- SABnzbd/NZBGet guardan el archivo con el nombre de yEnc/subject; si ambos
  son aleatorios el archivo se descarga con nombre aleatorio. La recuperación
  del nombre original no está soportada universalmente ⇒ manifiesto privado
  JSON + `reborn nzb restore` (verifica SHA-256 antes de renombrar).
  **[verificar con SABnzbd en Docker contra el mock NNTP]**.

## Dependencias Rust evaluadas (versiones a 2026-11-29)

| Crate | Versión | Licencia | Uso | Nota |
|---|---|---|---|---|
| tokio | 1.54 | MIT | runtime | |
| reqwest | 0.13 | MIT/Apache-2.0 | HTTP | feature `rustls-no-provider` para usar `ring` (evita aws-lc-rs/NASM en Windows) |
| rustls | 0.23 | Apache-2.0/MIT/ISC | TLS | 0.24 aún pre-release |
| rustls-platform-verifier | 0.7 | MIT/Apache-2.0 | almacén de CA del SO | |
| tokio-rustls | 0.26 | MIT/Apache-2.0 | TLS NNTP | |
| sha2 | 0.11 | MIT/Apache-2.0 | SHA-256 | `block_api::compress256` público ⇒ SHA-256 reanudable |
| crc32fast | 1.5 | MIT/Apache-2.0 | CRC32 | `new_with_initial_len` ⇒ CRC reanudable |
| quick-xml | 0.42 | MIT | NZB | API cambiada: `GeneralRef`, `normalized_value` |
| rusqlite | 0.43 (bundled) | MIT | SQLite WAL | |
| rusqlite_migration | 2.9 | Apache-2.0 | migraciones | compatible con rusqlite 0.43 |
| axum | 0.8 | MIT | coordinador / mocks | |
| keyring | 4.2 | MIT/Apache-2.0 | llavero del SO | **[evaluar API v4]** |
| clap | 4.6 | MIT/Apache-2.0 | CLI | |
| rcgen | 0.14 | MIT/Apache-2.0 | certificados de prueba (sólo tests) | |
| memory-stats | 1.2 | MIT | medición RSS (sólo tests) | |

Crates NNTP y yEnc existentes se descartaron por falta de mantenimiento o de
control sobre la reconciliación; las especificaciones son pequeñas y están
cubiertas por pruebas propias.

## Riesgos identificados

1. **Publicación no permitida** por el proveedor Usenet del usuario: se detecta
   con `CAPABILITIES`/`440`; bloquea la validación real hasta tener un
   proveedor que permita publicar.
2. **Range no soportado** por algún servidor de descarga: la reanudación
   vuelve a descargar desde el inicio verificando CRC32 de los segmentos ya
   publicados (sin volver a publicar).
3. **Exactly-once**: imposible garantizarlo sólo con transacciones locales;
   mitigado con Message-ID planificado y persistido antes del POST + `STAT` +
   rechazo de duplicados del servidor.
4. **Términos de uso**: AllDebrid y los proveedores Usenet pueden restringir
   el uso automatizado o desde servidores (`NO_SERVER`). El software se detiene
   y avisa; no implementa evasión.
5. **Firma de aplicaciones**: sin certificados, Windows SmartScreen y macOS
   Gatekeeper mostrarán advertencias.
