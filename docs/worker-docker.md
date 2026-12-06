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

Para la interfaz web opcional del worker y otras formas de desplegarlo, consulta
[Despliegue](deployment.md#worker-sin-escritorio-nasservidor).
