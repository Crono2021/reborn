# Plan: interfaz web para quien usa la CLI

Estado: **implementado**. Consulta la [guía de la CLI](cli-guide.md#interfaz-web) para usarlo, y el [estado del proyecto](progress.md) para el alcance de las pruebas.

## Objetivo

Que quien tiene reborn en un servidor o NAS sin escritorio pueda manejarlo
desde el navegador con las mismas pantallas que la app de escritorio:
asistente, inicio, transferencias, colaborar y ajustes.

```sh
reborn web                          # http://127.0.0.1:8484, también hace de worker
reborn web --listen 0.0.0.0:8484    # en la red local; exige contraseña
```

## Por qué cuesta poco

- El frontend de escritorio (`apps/desktop/src`) sólo habla con Tauri en
  **un archivo**, `lib/ipc.ts` (12 comandos), más una llamada a `openUrl`
  en `Dashboard.tsx`. Ningún otro componente importa Tauri.
- La lógica de esos comandos ya vive en `reborn-worker`; `src-tauri/src/lib.rs`
  sólo la envuelve (~540 líneas, gran parte de bandeja y ventana).
- `axum` y `rust-embed` ya están en el workspace (los usa el coordinador),
  igual que el patrón de sesión por cookie + cabecera CSRF del panel.

## Diseño

1. **Sacar el estado de la app de Tauri.** Mover `App` (contexto, arranque y
   parada del worker, observador, `overview`, `save_config`, `set_secret`,
   `join`/`leave`…) a un módulo sin tipos de Tauri, p. ej.
   `reborn_worker::service`. Los `#[tauri::command]` pasan a ser envoltorios
   de una línea. El escritorio no cambia de comportamiento.
2. **`reborn web`** en `crates/cli`: servidor axum que
   - sirve el `dist` del frontend embebido con `rust-embed`;
   - expone `POST /api/<comando>` con el mismo JSON de entrada y salida que los
     comandos de Tauri;
   - arranca el worker en el mismo proceso, como hace el escritorio (sustituye
     a `reborn worker`; Ctrl-C/SIGTERM lo para guardando el progreso).
3. **Transporte doble en `ipc.ts`**: si existe `window.__TAURI_INTERNALS__`,
   `invoke`; si no, `fetch("/api/"+cmd)`. `openUrl` pasa por un ayudante que
   en el navegador usa `window.open`. Se oculta lo que no tiene sentido en web
   (bandeja, «abrir carpeta»).
4. **Seguridad** (ver [security.md](security.md)):
   - Por defecto sólo `127.0.0.1`; para acceso remoto lo recomendado es un
     túnel: `ssh -L 8484:localhost:8484 mi-nas`.
   - Fuera de localhost, contraseña obligatoria (archivo `0600` o
     `REBORN_WEB_PASSWORD_FILE`), sesión con cookie `HttpOnly; SameSite=Strict`
     y cabecera CSRF en todo POST; comprobación de `Host`/`Origin`
     contra DNS rebinding; límite de intentos de acceso.
   - Sin TLS propio: detrás de un proxy inverso si sale de la LAN.
   - Las claves se pueden escribir pero nunca se devuelven; errores con
     `reborn_core::redact`.
5. **Compilación**: feature `web` en `reborn-cli` que embebe
   `apps/desktop/dist`. Sin la feature (o sin `pnpm build`), `cargo build`
   sigue funcionando y `reborn web` explica cómo activarla. Los artefactos de
   release la llevan activada. La imagen Docker del worker podría usar
   `reborn web` como entrada.

## Alcance de la implementación

- En equipos sin llavero, la web indica las variables `REBORN_*_FILE` de
  los perfiles. El token del coordinador corresponde a un worker registrado.
- El renombrador multimedia, la bandeja y los avisos de actualización
  pertenecen a la app de escritorio.
- La imagen Docker del worker admite `web` como comando de arranque opcional.

## Pruebas

- Pruebas de las rutas `/api/*` con los mocks de `crates/testkit`
  (AllDebrid, NNTP y coordinador simulados).
- Sesión: sin cookie → 401; sin CSRF → 403; `Host` ajeno → rechazado.
- `pnpm -r typecheck` y la batería habitual de `AGENTS.md`.
- Manual: asistente completo y una transferencia simulada desde el navegador.
  La validación con servicios reales queda pendiente, como el resto
  (ver [progress.md](progress.md)).
