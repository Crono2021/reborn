# Política de seguridad

## Notificar una vulnerabilidad

No abras un issue público. Usa el aviso privado de seguridad de GitHub
(«Report a vulnerability» en la pestaña *Security* del repositorio) e incluye
versión, pasos para reproducir e impacto. Responderemos lo antes posible.

No incluyas credenciales reales, NZB privados ni manifiestos en el informe.

## Alcance

- Exposición de credenciales (AllDebrid, Usenet, indexadores, tokens).
- Autenticación/autorización del coordinador, CSRF, fuerza bruta.
- SSRF, path traversal, inyección de cabeceras NNTP, XML malicioso.
- Fallos que permitan a un coordinador ejecutar acciones no previstas en un worker.

## Medidas implementadas

Resumen; detalle en [docs/security.md](docs/security.md).

- Secretos del worker en el llavero del SO; sin texto plano en disco.
- Redacción automática de secretos y URLs firmadas en logs y errores.
- TLS siempre validado; sin opción para desactivarlo.
- Tokens de worker, enrollment y lease aleatorios de 256 bits, guardados como hash.
- Panel admin: cookie HttpOnly/SameSite=Strict, CSRF, limitación de intentos.
- Gitleaks en pre-commit y CI; `cargo-deny` para licencias y avisos.
