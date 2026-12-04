# Despliegue del coordinador

Requisitos: Linux con Docker y un proxy inverso HTTPS (Traefik, Caddy, Nginx;
Dokploy incluye Traefik). Consumo típico: < 50 MB de RAM; el coordinador nunca
transporta contenido.

## Instalación

```sh
git clone <repo> && cd reborn
mkdir -p secrets
openssl rand -base64 24 > secrets/admin_password && chmod 600 secrets/admin_password
docker compose -f deploy/compose.yaml up -d --build
docker compose -f deploy/compose.yaml ps          # healthcheck "healthy"
```

El contenedor escucha en `127.0.0.1:8080`. Publica `https://coord.tu-dominio`
→ `http://127.0.0.1:8080` en tu proxy. Con `REBORN_TRUST_PROXY=true` el
coordinador usa `X-Forwarded-For` para el *rate limiting* (actívalo sólo detrás
del proxy). `REBORN_SECURE_COOKIES=true` exige HTTPS para la sesión admin.

Endurecimiento incluido en `compose.yaml`: usuario no root (distroless
`nonroot`), sistema de archivos de sólo lectura, sin capabilities,
`no-new-privileges`, límites de memoria y procesos, reinicio automático.

### Dokploy

Usa `deploy/compose.dokploy.yaml` (sin puertos publicados; Traefik de Dokploy
enruta por `dokploy-network`):

1. Proyecto nuevo → servicio **Compose** desde el repositorio Git, rama `main`,
   *Compose path* `./deploy/compose.dokploy.yaml`.
2. Pestaña *Environment*: `REBORN_ADMIN_PASSWORD=<contraseña larga aleatoria>`
   (obligatoria; el despliegue falla sin ella). No la guardes en el repositorio.
3. Pestaña *Domains*: tu dominio → servicio `coordinator`, puerto `8080`,
   HTTPS con Let's Encrypt. Si tu Traefik separa entrypoints públicos (p. ej.
   `publicweb`/`publicwebsecure`) de los internos, elige el mismo *custom
   entrypoint* que usan tus otras apps y añade un segundo dominio HTTP en el
   entrypoint público con el middleware `redirect-to-https@file`; si no,
   Traefik responde `404 page not found`.
4. *Deploy*. Dokploy compila la imagen en el servidor (Rust + panel web; la
   primera vez tarda varios minutos).
5. Comprueba `https://<tu-dominio>/healthz` → `ok`.

## Indexadores (opcional)

Monta un JSON con la configuración como secreto y define
`REBORN_INDEXERS_FILE=/run/secrets/indexers`.

## Respaldo de NZB en Telegram (opcional)

En el panel → *Ajustes*: token de un bot (créalo con @BotFather y añádelo al
grupo) e id del grupo o canal (`-100…` o `@canal`). Cada NZB generado se envía
también como documento, con nombre, tamaño y SHA-256 de cada archivo. El
token se guarda en la base de datos del coordinador y el panel nunca lo
devuelve. El envío es en segundo plano con reintentos y no afecta a la
finalización del trabajo; los fallos quedan como eventos `telegram_failed`.
NZB de más de 50 MB (límite de Telegram) se anuncian con un mensaje de texto.
Requiere salida HTTPS hacia `api.telegram.org`.

## Verificación de réplicas Usenet (opcional)

La comprobación de Omicron se activa automáticamente al detectar cuentas
de workers con acceso a ese spool. El panel permite guardar hasta cinco
cuentas de respaldo en *Ajustes → Cuentas Omicron de respaldo*. El
coordinador usa una cuenta reconocida como Omicron si ningún worker toma
la tarea en el primer minuto. Cada comprobación usa hasta cuatro conexiones.

Durante la actualización, la migración programa los NZB existentes para
comprobarlos en Omicron. El coordinador necesita salida NNTP/NNTPS (puerto
563 con TLS recomendado) si se configuran cuentas de respaldo.

## Copias de seguridad

Datos en el volumen `coordinator-data` (`/data`): `coordinator.db` (SQLite WAL)
y `nzb/`.

```sh
# copia consistente en caliente (la imagen no tiene shell: se usa un contenedor auxiliar)
docker run --rm -v reborn_coordinator-data:/data -v "$PWD":/backup alpine \
  sh -c 'apk add --no-cache sqlite >/dev/null && sqlite3 /data/coordinator.db ".backup /backup/coordinator.db" && tar czf /backup/nzb.tgz -C /data nzb'
```

Restauración: detén el servicio, copia `coordinator.db` y extrae `nzb.tgz` en
el volumen, arranca de nuevo.

## Actualización

```sh
git pull && docker compose -f deploy/compose.yaml up -d --build
```

Las migraciones de la base de datos se aplican automáticamente al arrancar
(`rusqlite_migration`). Haz una copia antes de actualizar.

### Sin Docker (binario + systemd)

El coordinador de producción (VPS `reborn-vps`) corre así: binario en
`/usr/local/bin/reborn-coordinator`, servicio `reborn-coordinator` (usuario
`reborn`, datos en `REBORN_COORD_DATA`, variables en
`/etc/reborn/coordinator.env`) y Caddy delante. Para actualizar:

1. Descarga el artefacto `reborn-x86_64-unknown-linux-gnu` del workflow
   *Build artifacts* y comprueba `SHA256SUMS`.
2. Sube el binario como `reborn-coordinator.new`.
3. Para el servicio, copia `coordinator.db*` a una carpeta de respaldo y
   guarda el binario anterior como `reborn-coordinator.prev`.
4. Instala el nuevo, arranca y revisa `journalctl -u reborn-coordinator`
   (debe decir `Database migrated to version N` y `coordinator listening`).

Vuelta atrás: para el servicio, restaura `reborn-coordinator.prev` y la copia
de la base de datos (una migración nueva no se deshace con el binario viejo).

## Recuperación tras reinicios

Las asignaciones activas siguen en la base de datos; los workers renuevan sus
*leases* al reconectar. Si un worker no vuelve, su *lease* caduca (300 s por
defecto) y el trabajo vuelve a la cola.

## Worker sin escritorio (NAS/servidor)

La imagen `worker` usa `/usr/local/bin/reborn` como `ENTRYPOINT`, con el
usuario sin privilegios UID 65532, y es distroless: los comandos que siguen a
la imagen son argumentos de `reborn`; no añadas otro `reborn`. `REBORN_HOME`
ya apunta a `/data`, donde el volumen conserva `worker.json` y cualquier
`coordinator.token` generado durante el alta.

```sh
docker build -f deploy/Dockerfile --target worker -t reborn-worker .
docker volume create reborn-worker
```

Configura Usenet en el volumen si hace falta. El archivo montado debe poder
leerse por UID 65532. Ajusta la ruta y los datos del servidor:

```sh
docker run --rm -it -v reborn-worker:/data \
  --mount type=bind,src=/etc/reborn/usenet-password,dst=/run/secrets/usenet,readonly \
  -e REBORN_USENET_MAIN_PASSWORD_FILE=/run/secrets/usenet \
  reborn-worker setup usenet --host news.example.com --user USUARIO \
  --group alt.binaries.flowed
```

Para un worker nuevo, inicia el alta interactiva en el mismo volumen. Se pide
consentimiento y el token de alta de un solo uso que te dio el administrador.
Al no haber llavero, la CLI guarda la credencial emitida como
`/data/coordinator.token`, con permisos `0600` en Unix, e imprime su ruta y la
variable que hay que configurar. El archivo permanece en el volumen; no se
carga automáticamente, por eso el contenedor worker recibe la variable:

```sh
docker run --rm -it -v reborn-worker:/data \
  reborn-worker coordinator join https://coordinador.example --name mi-nas

docker run -d --name reborn-worker --restart unless-stopped \
  -v reborn-worker:/data \
  -e REBORN_COORDINATOR_TOKEN_FILE=/data/coordinator.token \
  --mount type=bind,src=/etc/reborn/usenet-password,dst=/run/secrets/usenet,readonly \
  -e REBORN_USENET_MAIN_PASSWORD_FILE=/run/secrets/usenet \
  reborn-worker
```

Si ya tienes una credencial de worker (`wkr_…`), no es el token de alta de un
solo uso. Móntala como secreto y pasa `REBORN_COORDINATOR_TOKEN_FILE` también
al comando `join`: éste verifica la credencial existente, no pide token de
alta y guarda `worker.json`. Para omitir además la pregunta de consentimiento,
añade `--i-consent`. Ejecuta luego el worker con el mismo montaje y variable;
no hace falta editar el JSON:

```sh
docker run --rm -it -v reborn-worker:/data \
  --mount type=bind,src=/etc/reborn/worker-token,dst=/run/secrets/coordinator,readonly \
  -e REBORN_COORDINATOR_TOKEN_FILE=/run/secrets/coordinator \
  reborn-worker coordinator join https://coordinador.example --name mi-nas --i-consent

docker run -d --name reborn-worker --restart unless-stopped \
  -v reborn-worker:/data \
  --mount type=bind,src=/etc/reborn/worker-token,dst=/run/secrets/coordinator,readonly \
  -e REBORN_COORDINATOR_TOKEN_FILE=/run/secrets/coordinator \
  --mount type=bind,src=/etc/reborn/usenet-password,dst=/run/secrets/usenet,readonly \
  -e REBORN_USENET_MAIN_PASSWORD_FILE=/run/secrets/usenet \
  reborn-worker
```

`worker.json` conserva la configuración no secreta en el volumen `/data`.
Monta de igual modo los archivos de AllDebrid u otras cuentas que necesites,
usando sus variables `REBORN_*_FILE`.

### Interfaz web opcional del worker

La imagen del worker incluye el frontend y conserva `worker` como comando
predeterminado. Para usar la interfaz, inicia el contenedor con `web` y
reutiliza el volumen y los secretos del worker. El ejemplo usa el token
generado por el alta interactiva en `/data/coordinator.token`. Si tienes un
token montado desde el host, conserva su montaje y cambia la variable a la
ruta correspondiente dentro del contenedor. Monta los secretos de las
cuentas y la contraseña de la interfaz con permisos de lectura para UID 65532.
Si el proxy HTTPS se ejecuta en el host:

```sh
docker run -d --name reborn-web -v reborn-worker:/data \
  -p 127.0.0.1:8484:8484 \
  --mount type=bind,src=/etc/reborn/web-password,dst=/run/secrets/web-password,readonly \
  -e REBORN_WEB_PASSWORD_FILE=/run/secrets/web-password \
  -e REBORN_COORDINATOR_TOKEN_FILE=/data/coordinator.token \
  reborn-worker web --listen 0.0.0.0:8484 \
  --allowed-host reborn.example.com --secure-cookie
```

Añade los montajes y variables `REBORN_*_FILE` de los perfiles del
contenedor. Configura el proxy para conservar el `Host` público y enviar
`X-Forwarded-Proto: https`. Para acceso por túnel SSH a un binario instalado
en el host, basta con el bind predeterminado. Consulta la
[guía de la CLI](cli-guide.md#interfaz-web) para systemd y el asistente.

> Estado: la imagen Docker no se ha podido construir en este equipo porque el
> daemon de Docker no estaba en ejecución; el build está cubierto en CI.

## Binarios para una versión (release)

- **Linux y Windows**: workflow *Build artifacts* (`.github/workflows/build.yml`),
  al empujar una etiqueta `v*` o a mano. Genera artefactos, no publica nada.
- **macOS**: en local, con `scripts/build-macos.sh` en un Mac (los runners de
  macOS de GitHub tardan mucho en asignarse). Compila Apple Silicon e Intel
  (cruzado) y deja en `dist/release-<versión>/`:
  `reborn-cli_<versión>_macos-{arm64,x64}.tar.gz`,
  `reborn-desktop_<versión>_macos-{arm64,x64}.dmg` y `SHA256SUMS-macos.txt`.
  `--skip-desktop` compila sólo CLI y coordinador.

Los artefactos de la CLI incluyen `reborn web`. Ambas rutas de compilación
generan `apps/desktop/dist` antes de compilar el binario con la feature `web`.

Las dos vías incluyen en la app de escritorio la `libmediainfo` 22.12 oficial
de MediaArea (BSD-2) para el renombrador multimedia: `scripts/fetch-mediainfo.sh`
la descarga comprobando su SHA-256 y `tauri build --config
src-tauri/tauri.mediainfo.conf.json` la empaqueta en `mediainfo/` dentro de los
recursos de la app, junto a su licencia. No se guarda en el repositorio.

Para publicar, renombra los artefactos de CI con el mismo esquema
(`reborn-cli_<versión>_linux-x64.tar.gz`, `reborn-desktop_<versión>_windows-x64-setup.exe`…),
sube todo a la release y une las sumas en un único `SHA256SUMS.txt`. Los
binarios no están firmados (instrucciones para el usuario en las notas de la
release).
