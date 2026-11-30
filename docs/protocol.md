# Protocolo worker ⇄ coordinador (v1)

JSON sobre HTTPS, modelo *pull*: el worker inicia todas las peticiones (no se
abren puertos en casa de los colaboradores). Tipos en `crates/protocol`.

## Autenticación

- Registro: `POST /api/v1/worker/register` con un **token de incorporación**
  (un solo uso, caduca) → `worker_id` + `worker_token` (se muestra una vez).
- Resto: `Authorization: Bearer <worker_token>`.
- Operaciones de una asignación: además `assignment_id` + `lease_token`.

## Flujo

```
worker                                   coordinador
  │ POST /status {resting|quota_reached…}  │   (si no está disponible)
  │ POST /claim ──────────────────────────►│ BEGIN IMMEDIATE; elige trabajo; crea assignment
  │◄────── {assignment|null, recommended}  │
  │ (resuelve enlace en AllDebrid, publica)│
  │ POST /heartbeat {progress, resolved} ─►│ valida lease, renueva, detecta reutilización
  │◄────── {lease_expires_at, stop?}       │
  │ POST /complete {nzb, sha256…} ────────►│ valida NZB, guarda, catálogo (idempotente)
  │ POST /fail {error, retryable} ────────►│ retrying | failed
```

`stop`: `cancelled_by_admin`, `lease_lost`, `already_available`, `queue_paused`.
El worker deja de publicar inmediatamente al recibirlo, o cuando no puede
renovar el lease antes de su caducidad.

`GET /overview` (con el token del worker): cifras agregadas de la red para
mostrarlas al usuario — enlaces en cola y en curso, colaboradores activos,
archivos y bytes publicados hoy (UTC) y la versión recomendada del worker
(la fijada en el panel o, si no, la más nueva que se haya conectado). Nunca
incluye nombres, enlaces ni identificadores de otros workers. El worker la
consulta cada minuto; un coordinador antiguo sin este endpoint solo hace que
no se muestren esas cifras.

### Comunidad (D31)

`POST /profile {nick}` (con el token del worker): el apodo que este worker
muestra a los demás colaboradores. Lo elige el usuario (cualquiera, inventado
o no; p. ej. su usuario de Telegram sin `@`); `null` o vacío = anónimo. Sólo
letras, dígitos, `_`, `.` y `-`, hasta 32 caracteres
(`reborn_protocol::normalize_nick`); si no, 400. El worker lo envía al
contactar, cuando cambia y al unirse a otro coordinador.

`GET /community` (con el token del worker): lo que el Inicio de la app
enseña a todos los colaboradores — velocidad de subida de toda la red,
totales subidos, progreso del catálogo (trabajos subidos / en curso /
pendientes), colaboradores conectados con lo que suben (título = archivo
principal que informa el heartbeat), ranking por bytes subidos y últimas
subidas. Sólo muestra apodos: nunca nombres de equipo, ids, enlaces ni
cuentas. Los equipos con el mismo apodo (sin distinguir mayúsculas) cuentan
como una persona; los que no tienen apodo salen como anónimos y, en el
ranking, agrupados en una sola fila. Las entradas del que pregunta van
marcadas (`you`) y, si no está entre las 50 primeras del ranking, se añade la
suya al final. El coordinador lo calcula como mucho cada 15 s para todos (con
300 000 trabajos: ~60 ms y unos MB de RAM). El administrador puede apagarlo en
Ajustes (`enabled: false`, listas vacías); viene encendido. Un coordinador
antiguo responde 404 y la app simplemente no lo muestra. Consultar
`/community` o enviar `/profile` no cuenta como actividad (no actualiza
`last_seen`): una app abierta en el Inicio no hace parecer conectado a un
equipo que no está trabajando.

La velocidad de cada subida se mide entre heartbeats (`bytes_uploaded`, que
envían todas las versiones); deja de contar si no hay heartbeat en tres
intervalos. Desde D31 el heartbeat incluye `resolved` con los nombres de
archivo para cualquier enlace (antes sólo con `source_id`, es decir, magnets).

## Estados de un trabajo

`pending → assigned → running → completed` (o `reused`), con `retrying` tras
fallos recuperables o leases caducados, `failed` al agotar intentos y
`cancelled` por el administrador. Estados reservados para fases posteriores:
`resolving`, `searching`, `awaiting_verification`, `paused`.

## Garantías

- Índice único parcial: como mucho una asignación `active` por trabajo.
- Un lease caducado o cancelado no puede renovar, completar ni fallar.
- `complete` es idempotente para la misma asignación.
- Límites recomendados: el worker aplica `min(local, recomendado)`.

## Errores

`{"error": "...", "code": "unauthorized|lease_invalid|invalid|not_found|internal|csrf|locked"}`
con 401/409/400/404/500/403/429.
