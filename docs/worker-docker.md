# Instalar un worker con Docker

Guía para colaborar con un coordinador de reborn desde un servidor, un NAS o
cualquier equipo con Docker. Se tarda unos 10 minutos.

## Qué necesitas

- **Docker** con el plugin `compose`. Linux o macOS; en Windows, usa una
  terminal de WSL. Comprueba que funciona con `docker compose version`.
- **La dirección del coordinador** y un **token de alta de un solo uso**. Te
  los da el administrador; el token sirve para un único equipo.
- **Tu cuenta Usenet con permiso de publicación**: servidor, usuario,
  contraseña y conexiones que permite.
- **Tu clave de API de AllDebrid.**

El coordinador nunca recibe tus claves: se quedan en tu equipo.

## 1. Preparar la carpeta

```sh
mkdir reborn-worker && cd reborn-worker
curl -fsSLo compose.yaml https://raw.githubusercontent.com/sl13-dev/reborn/main/deploy/compose.worker.yaml
mkdir -m 700 secrets
```

## 2. Guardar las claves

Cada comando pide el valor sin mostrarlo y lo guarda en `secrets/`, sin que
quede en el historial de la terminal:

```sh
printf 'Contraseña Usenet: ';   IFS= read -rs v && printf '%s' "$v" > secrets/usenet;    unset v; echo
printf 'Clave de AllDebrid: ';  IFS= read -rs v && printf '%s' "$v" > secrets/alldebrid; unset v; echo
chmod 644 secrets/*
```

El contenedor no se ejecuta como root, así que los archivos deben poder
leerse; la carpeta `secrets` (permisos `700`) impide que otros usuarios del
equipo lleguen a ellos.

## 3. Configurar Usenet y comprobar

Cambia el servidor, el usuario y, si hace falta, el grupo y las conexiones:

```sh
docker compose run --rm worker setup usenet --host news.example.com --user TU_USUARIO --connections 8
docker compose run --rm worker check
```

`check` comprueba AllDebrid y Usenet **sin publicar nada**. Las dos líneas
deben salir con ✓ antes de seguir. Otras opciones de `setup usenet` (puerto,
grupo, porcentaje de conexiones) están en la
[guía de la CLI](cli-guide.md#2-configuración-inicial).

## 4. Darte de alta en el coordinador

```sh
docker compose run --rm worker coordinator join https://COORDINADOR --name nombre-de-tu-equipo
```

Te explica qué implica colaborar, te pide que lo aceptes y luego el token de
alta, que no se muestra al pegarlo. El token del worker se guarda en el
volumen de Docker (`/data/coordinator.token`). Opcionalmente, elige el apodo
con el que apareces:

```sh
docker compose run --rm worker coordinator nick tu_apodo
```

## 5. Arrancarlo

```sh
docker compose up -d
docker compose logs -f
```

Sal de los logs con Ctrl-C; el worker sigue funcionando y vuelve a arrancar
solo si se reinicia el equipo.

## Interfaz web (opcional)

Si prefieres ver y controlar el worker desde el navegador (transferencias,
pausar, límites, horarios…), puedes arrancarlo en modo web. Hace el mismo
trabajo que el worker y además sirve la interfaz, así que lo **sustituye**:
no hace falta arrancar los dos.

Haz antes los pasos 1 a 4. Luego, en la misma carpeta:

```sh
curl -fsSLo compose.web.yaml https://raw.githubusercontent.com/sl13-dev/reborn/main/deploy/compose.worker-web.yaml
printf 'Contraseña para la web: '; IFS= read -rs v && printf '%s' "$v" > secrets/web-password; unset v; echo
chmod 644 secrets/web-password
echo 'COMPOSE_FILE=compose.yaml:compose.web.yaml' >> .env
docker compose up -d
```

La línea de `.env` hace que todos los comandos `docker compose` de esta
carpeta usen también `compose.web.yaml`, así que el resto de la guía sirve
igual. Abre **http://localhost:8484** y entra con esa contraseña.

**Desde otro equipo** (por ejemplo, si el worker está en un NAS o un
servidor): la web sólo escucha en ese equipo, por seguridad. Desde tu
portátil, abre un túnel SSH y deja esa terminal abierta mientras la usas:

```sh
ssh -L 8484:localhost:8484 usuario@ip-del-servidor
```

y abre **http://localhost:8484** en el portátil. Si el puerto 8484 ya está
ocupado, añade `REBORN_WEB_PORT=8585` (u otro) al `.env`, vuelve a hacer
`docker compose up -d` y usa ese número en la URL y en el túnel. Para
publicarla en internet con HTTPS hace falta un proxy inverso; consulta
[Despliegue](deployment.md#interfaz-web-opcional-del-worker).

El asistente de la web no puede guardar claves dentro de Docker: muestra la
variable de la que lee cada una (por ejemplo `REBORN_USENET_DESTINO_PASSWORD_FILE`)
y las toma de los archivos de `secrets/`. Si cambias uno, pulsa «Volver a
comprobar». El alta en el coordinador se sigue haciendo con el paso 4.

Para volver al modo sin web, borra la línea `COMPOSE_FILE` de `.env` y haz
`docker compose up -d`.

## Mantenimiento

| Para | Comando |
|---|---|
| Ver si está en marcha | `docker compose ps` |
| Ver los logs | `docker compose logs -f` |
| Estado y configuración | `docker compose run --rm worker status` |
| Actualizar a la última imagen | `docker compose pull && docker compose up -d` |
| Pararlo | `docker compose down` |
| Cambiar una clave | edita el archivo de `secrets/` y `docker compose up -d --force-recreate` |
| Dejar de colaborar | `docker compose down`, luego `docker compose run --rm worker coordinator leave` |
| Borrarlo todo | lo anterior y `docker volume rm reborn-worker` |

Límites, descansos y horarios se configuran igual que en la CLI, con
`docker compose run --rm worker …` delante del comando; consulta la
[guía de la CLI](cli-guide.md#6-límites-descansos-y-horarios).

Por defecto se usa la etiqueta `edge`. Para fijar una versión, crea junto a
`compose.yaml` un archivo `.env` con `REBORN_TAG=0.1.22` (o `latest`).

## Problemas frecuentes

| Mensaje | Qué hacer |
|---|---|
| `not joined to a coordinator` (y el contenedor se reinicia) | Falta el paso 4. Haz `docker compose down`, el alta y vuelve a arrancar |
| `AUTH_BAD_APIKEY` | La clave de `secrets/alldebrid` no es válida: corrígela |
| `Usenet: ✗ not configured` | Repite el paso 3; `setup usenet` debe terminar sin error |
| `permission denied` al leer `/run/secrets/…` | Ejecuta `chmod 644 secrets/*` |
| `network error` en `setup usenet` | Revisa el servidor y el puerto (563 con TLS por defecto) |
| `invalid Host or Origin` en la web | Entra por `http://localhost:PUERTO` (con el túnel SSH si es otro equipo), no por la IP ni por otro nombre |

Para la interfaz web opcional del worker y otras formas de desplegarlo, consulta
[Despliegue](deployment.md#worker-sin-escritorio-nasservidor).
