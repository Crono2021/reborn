# Proveedores

## AllDebrid

Ver detalle técnico en docs/research.md.

**Límites oficiales publicados** (docs.alldebrid.com, 2026-11-29): 12 peticiones/s
y 600 peticiones/min a la API; máximo 30 magnets activos; sondeo de enlaces
diferidos cada ≥ 5 s. El cliente se limita a 10/s y 500/min y respeta
`Retry-After`.

**Preferencias del usuario** (no son límites del proveedor): velocidades,
descansos, cuotas diarias y horarios. Configurarlas **no garantiza** evitar
restricciones de la cuenta.

Errores que detienen el worker y se muestran al usuario: `AUTH_BAD_APIKEY`,
`AUTH_MISSING_APIKEY`, `AUTH_USER_BANNED`, `AUTH_BLOCKED` (confirmar ubicación
desde el correo de AllDebrid), `MUST_BE_PREMIUM`, `FREE_TRIAL_LIMIT_REACHED`,
`NO_SERVER` (uso desde servidores/VPN no permitido).

No se implementa rotación de cuentas, proxies ni IP.

## Usenet

- No todos los proveedores permiten publicar. La comprobación usa
  `CAPABILITIES` tras autenticar y nunca publica.
- Configuración: host, puerto, TLS, usuario, contraseña, conexiones máximas,
  grupo autorizado, tamaño de segmento (700 KiB por defecto).
- Respuestas de limitación (`400`, `441` con «too many», «slow down»…) ⇒
  reintento con *backoff* exponencial y jitter, número de intentos limitado.
- Credenciales incorrectas (`481`/`482`) o publicación no permitida (`440`) ⇒
  el worker se detiene.

## Indexadores Newznab (opcionales)

Configurados sólo en el coordinador (`REBORN_INDEXERS_FILE`):

```json
[{ "name": "mi-indexador", "api_url": "https://indexer.example/api", "api_key": "…",
   "priority": 0, "max_requests_per_minute": 10, "timeout_secs": 20, "enabled": true }]
```

Los resultados entran siempre como *probables* y requieren revisión manual con
un SHA-256 verificado para confirmarse. Sin indexador el sistema funciona con
el catálogo interno.

## Añadir un proveedor de origen

Implementa `reborn_providers::SourceProvider` (resolver enlaces) y
`ByteSource` (abrir en un offset). El motor no necesita cambios.
