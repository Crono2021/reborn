# Seguridad y privacidad

## Modelo de amenazas (resumen)

| Activo | Amenaza | Mitigación |
|---|---|---|
| API key AllDebrid, contraseña Usenet | robo desde disco, logs, UI o coordinador | Llavero del SO (`keyring`), nunca en config ni en logs (`Secret`, `redact`), la UI no puede leerlas, el protocolo no las transporta |
| URLs de descarga firmadas | equivalen a credenciales | tratadas como `Secret`; redacción de rutas/queries de toda URL en logs |
| Token del worker | suplantación ante el coordinador | 256 bits aleatorios, sólo su SHA-256 en BD, revocable |
| Lease token | worker caducado publicando/completando | fencing: assignment + hash del token + estado activo + no caducado, en la misma transacción |
| Panel admin | fuerza bruta, CSRF, XSS | 5 intentos/15 min por IP, cookie HttpOnly SameSite=Strict, cabecera CSRF obligatoria en escrituras, React escapa la salida, CSP estricta |
| Worker | coordinador malicioso | el protocolo sólo transporta enlaces y límites recomendados (sólo pueden bajar los locales); no hay comandos, rutas ni credenciales; consentimiento explícito y abandono en cualquier momento |
| Red interna del usuario | SSRF mediante URLs de terceros | validación de esquema, credenciales en URL, IPs privadas/loopback/link-local/CGNAT/mapeadas, resolución DNS filtrada, cada redirección revalidada, sin HTTPS→HTTP |
| NNTP | inyección de cabeceras | validación de From/Subject/Newsgroups/Message-ID (sin CR/LF/NUL ni controles), nombres yEnc validados |
| NZB/XML de terceros | XXE, entidades, tamaño | sin DTD interna, sólo entidades predefinidas, límites de tamaño y de número de archivos/segmentos |
| Sistema de archivos | path traversal | nombres saneados; la restauración confina rutas al directorio destino; IDs de NZB generados por el servidor y validados |
| TLS | MITM | validación siempre activa (almacén del SO o CA privada explícita); NNTP en claro sólo a loopback salvo opción explícita y avisada |

## Credenciales del worker

Orden de búsqueda: variables de entorno `REBORN_*` / `REBORN_*_FILE`
(despliegues sin escritorio) → sesión en memoria → llavero del SO.
Si no hay llavero, **no** se guarda nada en disco: la CLI y la app avisan y
ofrecen variables de entorno o pedir la clave en cada inicio.

Nombres: `alldebrid.api_key`, `usenet.<perfil>.password`, `coordinator.token`.

## Credenciales del coordinador

- Contraseña admin: `REBORN_ADMIN_PASSWORD_FILE` (secreto Docker). Sólo vive en
  memoria (SHA-256 con sal aleatoria por proceso; comparación en tiempo constante).
- Indexadores: `REBORN_INDEXERS_FILE` (JSON en un secreto montado), fuera de la
  base de datos; las URLs de NZB (contienen la API key) nunca salen del servidor.
- Tokens de enrollment de un solo uso con caducidad.

## Logs

Nunca se registran contraseñas, API keys, tokens, URLs firmadas ni cabeceras
de autorización. `reborn_core::redact` elimina rutas y queries de URLs,
pares `apikey=`, `token=`, `password=`…, valores tras `Bearer`/`Basic` y
`AUTHINFO PASS`. Los errores de proveedores se redactan antes de mostrarse o
enviarse al coordinador.

## Repositorio

- `.gitignore` excluye `.env*`, claves, BD, NZB, manifiestos y datos.
- `.env.example` sólo con valores ficticios.
- Hook `pre-commit` con gitleaks y job de CI; `cargo-deny` (licencias,
  avisos RUSTSEC, fuentes, crates prohibidos).

## Límites conocidos

- Nombres aleatorios ocultan el nombre, no el contenido (no se cifra en el MVP).
- El manifiesto privado contiene los nombres originales: debe protegerse.
- El coordinador no implementa TLS propio: debe ir detrás de un proxy HTTPS.
- Ver casos de duplicado residuales en docs/architecture.md.
