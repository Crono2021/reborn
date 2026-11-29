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
