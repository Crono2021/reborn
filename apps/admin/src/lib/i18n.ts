import i18n from "i18next";
import { initReactI18next } from "react-i18next";

const es = {
  title: "Coordinador",
  login: { heading: "Acceso de administración", password: "Contraseña", submit: "Entrar", failed: "Contraseña incorrecta o demasiados intentos." },
  nav: { dashboard: "Resumen", jobs: "Trabajos", workers: "Workers", catalog: "Catálogo", search: "Buscar", settings: "Ajustes", logout: "Salir" },
  settings: { telegram: "Respaldo de NZB en Telegram", telegramHelp: "Cada NZB generado se envía también a este grupo, con nombre, tamaño y SHA-256 de cada archivo. Crea un bot con @BotFather, añádelo al grupo y pega aquí su token y el id del grupo.", token: "Token del bot", tokenSet: "Guardado (escribe uno nuevo para cambiarlo)", chat: "Id del grupo o canal (p. ej. -1001234567890 o @canal)", remove: "Quitar Telegram", test: "Enviar prueba", tested: "Mensaje de prueba enviado", version: "Versión recomendada del worker", versionHelp: "Los colaboradores con una versión anterior verán un aviso. Vacío = la más nueva que se haya conectado.", save: "Guardar", saved: "Guardado",
    community: "Comunidad en la app", communityOn: "Mostrar la actividad de la red a los colaboradores",
    communityHelp: "En el Inicio de la app, cada colaborador ve a los demás por su apodo (o «Anónimo»), lo que se está subiendo, la velocidad de todos, el ranking y el progreso del catálogo. Nunca se muestran nombres de equipo, enlaces ni cuentas." },
  dash: {
    workers: "Workers", connected: "conectados", available: "Disponibles", resting: "Descansando",
    pending: "Pendientes", active: "Activos", completed: "Completados", failed: "Fallidos", reused: "Reutilizados",
    downloaded: "Datos descargados", uploaded: "Datos publicados", nzbGenerated: "NZB generados", nzbImported: "NZB importados",
    pendingReview: "Coincidencias por revisar", saved: "Ahorro estimado", savedHint: "Estimado (no medido): tamaño del contenido ya disponible",
    queue: "Cola", pause: "Pausar cola", resume: "Reanudar cola", export: "Exportar metadatos",
  },
  jobs: {
    import: "Importar enlaces", importHelp: "Una línea por enlace con todas las columnas, en este orden (la cabecera es opcional). Los espacios no necesitan comillas; pon entre comillas solo lo que lleve comas (p. ej. \"eng, esp\"). Las líneas incompletas no se suben.", rejectedLine: "Línea {{line}}: {{problem}}", problem: { columns: "faltan o sobran columnas (¿comas sin comillas?)", tmdb: "id de TMDB no válido", season: "temporada no válida", episode: "episodio no válido", link: "enlace no válido", priority: "prioridad no válida (−1000 a 1000)", quality: "falta la calidad", audio: "falta el audio", looks_like_movie: "tiene las columnas de una película: elige «Películas»", looks_like_series: "tiene las columnas de una serie: elige «Series»" },
    priority: "Prioridad", add: "Añadir", file: "Archivo TXT/CSV (cualquier tamaño)", removeFile: "Quitar", importing: "Importando… parte {{done}} de {{total}}", result: "{{added}} añadidos · {{duplicates}} duplicados · {{invalid}} no válidos · {{existing}} repetidos (irán después de lo nuevo)", repeated: "Repetido", repeatedHint: "Este contenido ya está subido o subiéndose: se subirá después de todo lo nuevo", bulk: { selected: "{{count}} seleccionados", selectAll: "Seleccionar los {{count}} que coinciden con el filtro", selectPage: "Seleccionar la página", clear: "Quitar selección", deleteConfirm: "¿Eliminar {{count}} trabajos? Los que estén en curso se saltan; lo publicado sigue en el catálogo.", priorityPrompt: "Nueva prioridad (−1000 a 1000):", result: "{{done}} hechos · {{skipped}} saltados (no aplicaba)" }, page: { range: "{{from}}–{{to}} de {{total}}", of: "Página {{page}} de {{pages}}", perPage: "{{n}} por página", size: "Tamaño de página" },
    filter: "Filtrar", all: "Todos", link: "Enlace", state: "Estado", attempts: "Intentos", progress: "Progreso",
    actions: "Acciones", cancel: "Cancelar", retry: "Reintentar", nzb: "NZB", empty: "No hay trabajos.",
    delete: "Eliminar", deleteConfirm: "¿Eliminar este trabajo de la lista? Lo ya publicado sigue en el catálogo (bórralo desde allí si hace falta) y el enlace se podrá volver a importar.",
  },
  workers: {
    enroll: "Incorporar un worker", label: "Nombre/etiqueta", hours: "Validez (horas)", create: "Generar token",
    tokenOnce: "Cópialo ahora: no se volverá a mostrar. Caduca en {{hours}} h y sólo sirve una vez.",
    name: "Nombre", status: "Estado", lastSeen: "Última conexión", done: "Completados", revoke: "Revocar", revoked: "Revocado", empty: "Aún no hay workers.", nick: "Apodo: {{nick}}",
    confirmRevoke: "¿Revocar este worker? Perderá el acceso y su trabajo activo volverá a la cola.",
  },
  media: { movies: "Películas", series: "Series", all: "Todos", kind: "Tipo", movie: "Película", serie: "Serie", tmdb_id: "Id TMDB", season: "Temporada", episode: "Episodio", quality: "Calidad", audio: "Audio", missing: "Sin datos", edit: "Editar", save: "Guardar", cancel: "Cancelar" },
  catalog: {
    search: "Buscar por nombre o SHA-256", confidence: "Confianza", name: "Nombre", size: "Tamaño", origin: "Procedencia",
    download: "Descargar NZB", confirm: "Confirmar", reject: "Descartar", importNzb: "Importar NZB", shaPrompt: "SHA-256 verificado del contenido:",
    empty: "El catálogo está vacío.",
    delete: "Eliminar", deleteConfirm: "¿Eliminar «{{name}}» del catálogo? Si era el único archivo de su NZB, también se borra el NZB y el trabajo queda como fallido para poder reintentarlo.",
  },
  externalQueue: {
    counts: { total: "Total", pending: "Pendientes", stored: "Guardados", sending: "Enviando", sent: "Enviados", failed: "Fallidos", uncertain: "Sin confirmar" },
    open: "Cola externa de NZB", title: "Cola de NZB externos", help: "La lista se carga al abrir este panel y muestra 25 elementos por página. Pega un array JSON o { items: [...] } con guid, title y media; añadirlos los encola para procesamiento.", json: "Lote JSON", chooseFile: "Elegir JSON", enqueue: "Añadir a la cola", enqueueConfirm: "¿Encolar {{count}} elementos?", queued: "{{count}} elementos añadidos a la cola.", name: "Título / GUID", state: "Estado", attempts: "Intentos", telegram: "Mensaje de Telegram", error: "Último error", retry: "Reintentar", retryConfirm: "¿Reintentar «{{title}}»?", retryUncertainConfirm: "El resultado anterior puede haber entregado el NZB. Reintentar «{{title}}» podría enviar un duplicado. ¿Continuar?", empty: "No hay elementos en esta página.", previous: "Anterior", next: "Siguiente", page: "Página {{page}}",
  },
  search: {
    placeholder: "Nombre del contenido autorizado", go: "Buscar", internal: "Catálogo interno", external: "Indexadores",
    noIndexers: "No hay indexadores configurados (es opcional). Sólo se busca en el catálogo interno.",
    import: "Importar para revisión", imported: "Importado como coincidencia probable: revísalo en el catálogo.",
    warning: "Coincidir en nombre y tamaño no prueba que sea el mismo archivo. Nada se reutiliza sin confirmación.",
  },
  states: {
    pending: "pendiente", assigned: "asignado", running: "en curso", retrying: "reintentando", completed: "completado",
    failed: "fallido", cancelled: "cancelado", reused: "reutilizado", paused: "pausado",
    available: "disponible", transferring: "transfiriendo", resting: "descansando", outside_schedule: "fuera de horario",
    quota_reached: "cuota alcanzada", provider_restricted: "restringido por el proveedor", disconnected: "desconectado",
    confirmed: "confirmada", probable: "probable", unverified: "sin verificar",
    local_generated: "publicado por workers", indexer: "indexador", manual_import: "importado",
  },
  common: { refresh: "Actualizar", error: "Error", lang: "English" },
};

const en: typeof es = {
  title: "Coordinator",
  login: { heading: "Administration", password: "Password", submit: "Sign in", failed: "Wrong password or too many attempts." },
  nav: { dashboard: "Overview", jobs: "Jobs", workers: "Workers", catalog: "Catalog", search: "Search", settings: "Settings", logout: "Sign out" },
  settings: { telegram: "NZB backup on Telegram", telegramHelp: "Every generated NZB is also sent to this group, with the name, size and SHA-256 of each file. Create a bot with @BotFather, add it to the group and paste its token and the group id here.", token: "Bot token", tokenSet: "Saved (type a new one to change it)", chat: "Group or channel id (e.g. -1001234567890 or @channel)", remove: "Remove Telegram", test: "Send test", tested: "Test message sent", version: "Recommended worker version", versionHelp: "Collaborators on an older version will see a notice. Empty = the newest one that has connected.", save: "Save", saved: "Saved",
    community: "Community in the app", communityOn: "Show the network's activity to collaborators",
    communityHelp: "On the app's Home, each collaborator sees the others by their nick (or “Anonymous”), what is being uploaded, everyone's speed, the ranking and the catalog's progress. Computer names, links and accounts are never shown." },
  dash: {
    workers: "Workers", connected: "connected", available: "Available", resting: "Resting",
    pending: "Pending", active: "Active", completed: "Completed", failed: "Failed", reused: "Reused",
    downloaded: "Downloaded", uploaded: "Published", nzbGenerated: "NZBs generated", nzbImported: "NZBs imported",
    pendingReview: "Matches to review", saved: "Estimated savings", savedHint: "Estimate (not measured): size of content already available",
    queue: "Queue", pause: "Pause queue", resume: "Resume queue", export: "Export metadata",
  },
  jobs: {
    import: "Import links", importHelp: "One line per link with every column, in this order (the header is optional). Spaces need no quotes; quote only what contains commas (e.g. \"eng, esp\"). Incomplete lines are not uploaded.", rejectedLine: "Line {{line}}: {{problem}}", problem: { columns: "missing or extra columns (unquoted commas?)", tmdb: "invalid TMDB id", season: "invalid season", episode: "invalid episode", link: "invalid link", priority: "invalid priority (−1000 to 1000)", quality: "quality missing", audio: "audio missing", looks_like_movie: "it has the columns of a film: choose “Films”", looks_like_series: "it has the columns of a series: choose “Series”" },
    priority: "Priority", add: "Add", file: "TXT/CSV file (any size)", removeFile: "Remove", importing: "Importing… part {{done}} of {{total}}", result: "{{added}} added · {{duplicates}} duplicates · {{invalid}} invalid · {{existing}} repeated (go after new content)", repeated: "Repeated", repeatedHint: "This content is already uploaded or uploading: it goes after all new content", bulk: { selected: "{{count}} selected", selectAll: "Select all {{count}} matching the filter", selectPage: "Select page", clear: "Clear selection", deleteConfirm: "Delete {{count}} jobs? Jobs in progress are skipped; published content stays in the catalog.", priorityPrompt: "New priority (−1000 to 1000):", result: "{{done}} done · {{skipped}} skipped (not applicable)" }, page: { range: "{{from}}–{{to}} of {{total}}", of: "Page {{page}} of {{pages}}", perPage: "{{n}} per page", size: "Page size" },
    filter: "Filter", all: "All", link: "Link", state: "State", attempts: "Attempts", progress: "Progress",
    actions: "Actions", cancel: "Cancel", retry: "Retry", nzb: "NZB", empty: "No jobs.",
    delete: "Delete", deleteConfirm: "Delete this job from the list? Anything already published stays in the catalog (delete it there if needed) and the link can be imported again.",
  },
  workers: {
    enroll: "Enroll a worker", label: "Name/label", hours: "Valid for (hours)", create: "Create token",
    tokenOnce: "Copy it now: it will not be shown again. Expires in {{hours}} h and works once.",
    name: "Name", status: "Status", lastSeen: "Last seen", done: "Completed", revoke: "Revoke", revoked: "Revoked", empty: "No workers yet.", nick: "Nick: {{nick}}",
    confirmRevoke: "Revoke this worker? It loses access and its active job goes back to the queue.",
  },
  media: { movies: "Films", series: "Series", all: "All", kind: "Type", movie: "Film", serie: "Series", tmdb_id: "TMDB id", season: "Season", episode: "Episode", quality: "Quality", audio: "Audio", missing: "No data", edit: "Edit", save: "Save", cancel: "Cancel" },
  catalog: {
    search: "Search by name or SHA-256", confidence: "Confidence", name: "Name", size: "Size", origin: "Origin",
    download: "Download NZB", confirm: "Confirm", reject: "Reject", importNzb: "Import NZB", shaPrompt: "Verified SHA-256 of the content:",
    empty: "The catalog is empty.",
    delete: "Delete", deleteConfirm: "Delete “{{name}}” from the catalog? If it was the only file of its NZB, the NZB is deleted too and the job is marked failed so it can be retried.",
  },
  externalQueue: {
    counts: { total: "Total", pending: "Pending", stored: "Stored", sending: "Sending", sent: "Sent", failed: "Failed", uncertain: "Unconfirmed" },
    open: "External NZB queue", title: "External NZB queue", help: "The list loads when this panel opens and shows 25 items per page. Paste a JSON array or { items: [...] } with guid, title and media; adding them queues processing.", json: "JSON batch", chooseFile: "Choose JSON", enqueue: "Add to queue", enqueueConfirm: "Queue {{count}} items?", queued: "{{count}} items added to the queue.", name: "Title / GUID", state: "State", attempts: "Attempts", telegram: "Telegram message", error: "Last error", retry: "Retry", retryConfirm: "Retry “{{title}}”?", retryUncertainConfirm: "The previous result may have delivered the NZB. Retrying “{{title}}” could send a duplicate. Continue?", empty: "No items on this page.", previous: "Previous", next: "Next", page: "Page {{page}}",
  },
  search: {
    placeholder: "Name of the authorized content", go: "Search", internal: "Internal catalog", external: "Indexers",
    noIndexers: "No indexers configured (optional). Only the internal catalog is searched.",
    import: "Import for review", imported: "Imported as a probable match: review it in the catalog.",
    warning: "Matching name and size does not prove it is the same file. Nothing is reused without confirmation.",
  },
  states: {
    pending: "pending", assigned: "assigned", running: "running", retrying: "retrying", completed: "completed",
    failed: "failed", cancelled: "cancelled", reused: "reused", paused: "paused",
    available: "available", transferring: "transferring", resting: "resting", outside_schedule: "outside schedule",
    quota_reached: "quota reached", provider_restricted: "restricted by provider", disconnected: "disconnected",
    confirmed: "confirmed", probable: "probable", unverified: "unverified",
    local_generated: "published by workers", indexer: "indexer", manual_import: "imported",
  },
  common: { refresh: "Refresh", error: "Error", lang: "Español" },
};

const saved = (() => {
  try {
    return localStorage.getItem("reborn.lang"); // UI preference only, never secrets
  } catch {
    return null;
  }
})();

i18n.use(initReactI18next).init({
  resources: { es: { translation: es }, en: { translation: en } },
  lng: saved ?? (navigator.language.startsWith("es") ? "es" : "en"),
  fallbackLng: "en",
  interpolation: { escapeValue: false }, // React escapes output
});

export function toggleLanguage() {
  const next = i18n.language === "es" ? "en" : "es";
  i18n.changeLanguage(next);
  try {
    localStorage.setItem("reborn.lang", next);
  } catch {
    /* ignore */
  }
}

export default i18n;
