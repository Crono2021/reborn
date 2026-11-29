import i18n from "i18next";
import { initReactI18next } from "react-i18next";

const es = {
  nav: { home: "Inicio", transfers: "Transferencias", nzb: "NZB", collab: "Colaborar", settings: "Ajustes" },
  wizard: {
    title: "Configuración inicial", step: "Paso {{n}} de 5", next: "Siguiente", back: "Atrás", finish: "Empezar",
    s1: "Conectar AllDebrid", s1help: "Necesitas una clave de API. Créala en alldebrid.com/apikeys (menú «Apikeys») y pégala aquí. Se guarda en el llavero seguro de tu sistema.",
    apikey: "Clave de API de AllDebrid", validate: "Comprobar conexión", ok: "Conectado como {{user}}", premium: "Cuenta premium",
    s2: "Conectar Usenet", s2help: "Datos de tu proveedor de Usenet. Debe permitir publicar (subir). Pregunta a tu proveedor si no lo sabes.",
    host: "Servidor", port: "Puerto", tls: "Conexión cifrada (TLS)", user: "Usuario", pass: "Contraseña", group: "Grupo de noticias autorizado", conns: "Conexiones",
    postingYes: "El servidor permite publicar.", postingNo: "El servidor indica que esta cuenta NO puede publicar.", postingUnknown: "El servidor no indica si se puede publicar.",
    s3: "Modo de uso", standalone: "Uso independiente", standaloneHelp: "Tú decides qué enlaces transferir.", collab: "Colaborar con un coordinador", collabHelp: "Un coordinador te envía enlaces. Configúralo luego en «Colaborar».",
    s4: "Límites", s4help: "Puedes cambiarlos en cualquier momento. 0 = sin límite.",
    s5: "Resumen", summaryReady: "Todo listo. Puedes empezar a transferir.",
    noKeyring: "Tu sistema no tiene un llavero seguro: la clave sólo se recordará mientras la aplicación esté abierta.",
  },
  home: {
    alldebrid: "AllDebrid", usenet: "Usenet", coordinator: "Coordinador", worker: "Estado", ok: "Conectado", missing: "Sin configurar",
    off: "No usado", on: "Activo", active: "Transferencias activas", done: "Completadas", today: "Hoy", down: "descargado", up: "publicado",
    pause: "Pausar todo", resume: "Reanudar", nextBreak: "Descanso hasta {{t}}",
    states: { available: "Disponible", resting: "Descansando", paused: "En pausa", outside_schedule: "Fuera del horario", quota_reached: "Cuota diaria alcanzada" },
  },
  tr: {
    new: "Nueva transferencia", link: "Enlace autorizado (o magnet)", random: "Ocultar nombres (identificadores aleatorios)", start: "Transferir",
    empty: "Todavía no hay transferencias.", pause: "Pausar", resume: "Reanudar", cancel: "Cancelar", eta: "Quedan {{t}}",
    segments: "{{a}} de {{b}} partes publicadas", retries: "{{n}} reintentos",
    states: { queued: "En cola", running: "Transfiriendo", paused: "En pausa", completed: "Completada", failed: "Error", cancelled: "Cancelada" },
    legal: "Usa sólo contenido que tengas derecho a descargar y redistribuir.",
    collision: "Varios archivos del mismo tipo se publicaron con nombres aleatorios. Algunos clientes (NZBGet 26 con «RenameAfterUnpack» activado) los renombran todos igual y se sobrescriben: desactiva esa opción antes de descargar.",
  },
  nzb: { title: "NZB generados", open: "Abrir carpeta", empty: "Aún no hay NZB.", manifest: "con manifiesto privado", private: "El manifiesto contiene los nombres originales: no lo compartas." },
  collab: {
    title: "Colaborar con un coordinador", url: "Dirección del coordinador (https://…)", token: "Token de incorporación", name: "Nombre de este equipo",
    consent: "Acepto que el coordinador me envíe enlaces para transferir con mis cuentas y mi conexión. No recibe mis credenciales ni puede leer mis archivos, y puedo salir cuando quiera.",
    join: "Unirme", leave: "Dejar de colaborar", start: "Empezar a trabajar", stop: "Detener", joined: "Unido a {{url}}", running: "Trabajando para el coordinador",
  },
  set: {
    title: "Ajustes", save: "Guardar", saved: "Guardado", accounts: "Cuentas", changeKey: "Cambiar clave de AllDebrid", changePass: "Cambiar contraseña de Usenet", usenet: "Usenet", groups: "Grupos de noticias (separados por comas)",
    speed: "Velocidad y recursos", down: "Descarga máxima", up: "Subida máxima", buffer: "Memoria para transferencias (MB)",
    breaks: "Descansos", afterJob: "Descanso tras cada trabajo (min)", afterGb: "Descanso tras transferir (GB)", afterActive: "Descanso tras actividad continua (min)", breakLen: "Duración del descanso (min)",
    quotas: "Cuotas diarias", maxDown: "Descarga diaria máx. (GB)", maxUp: "Subida diaria máx. (GB)", maxActive: "Actividad diaria máx. (min)",
    schedule: "Horario", from: "Desde", to: "Hasta", days: "Días permitidos", tz: "Zona horaria (vacío = la del sistema)",
    publish: "Publicación", naming: "Nombres publicados", original: "Nombre original", random: "Identificador aleatorio", segment: "Tamaño de parte (KB)",
    language: "Idioma", storage: "Almacenamiento", outDir: "Carpeta de NZB", note: "Los límites y descansos son preferencias tuyas: no garantizan que un proveedor no restrinja tu cuenta.",
    dayNames: { mon: "L", tue: "M", wed: "X", thu: "J", fri: "V", sat: "S", sun: "D" },
  },
  common: { error: "Error", unlimited: "sin límite" },
};

const en: typeof es = {
  nav: { home: "Home", transfers: "Transfers", nzb: "NZB", collab: "Collaborate", settings: "Settings" },
  wizard: {
    title: "First-time setup", step: "Step {{n}} of 5", next: "Next", back: "Back", finish: "Start",
    s1: "Connect AllDebrid", s1help: "You need an API key. Create it at alldebrid.com/apikeys and paste it here. It is stored in your system's secure keychain.",
    apikey: "AllDebrid API key", validate: "Test connection", ok: "Connected as {{user}}", premium: "Premium account",
    s2: "Connect Usenet", s2help: "Your Usenet provider details. It must allow posting (uploading). Ask your provider if unsure.",
    host: "Server", port: "Port", tls: "Encrypted connection (TLS)", user: "Username", pass: "Password", group: "Authorized newsgroup", conns: "Connections",
    postingYes: "The server allows posting.", postingNo: "The server says this account CANNOT post.", postingUnknown: "The server does not say whether posting is allowed.",
    s3: "Usage mode", standalone: "Standalone", standaloneHelp: "You choose which links to transfer.", collab: "Collaborate with a coordinator", collabHelp: "A coordinator sends you links. Set it up later under “Collaborate”.",
    s4: "Limits", s4help: "You can change them any time. 0 = unlimited.",
    s5: "Summary", summaryReady: "All set. You can start transferring.",
    noKeyring: "Your system has no secure keychain: the key will only be remembered while the app is open.",
  },
  home: {
    alldebrid: "AllDebrid", usenet: "Usenet", coordinator: "Coordinator", worker: "Status", ok: "Connected", missing: "Not configured",
    off: "Not used", on: "Active", active: "Active transfers", done: "Completed", today: "Today", down: "downloaded", up: "published",
    pause: "Pause all", resume: "Resume", nextBreak: "Resting until {{t}}",
    states: { available: "Available", resting: "Resting", paused: "Paused", outside_schedule: "Outside schedule", quota_reached: "Daily quota reached" },
  },
  tr: {
    new: "New transfer", link: "Authorized link (or magnet)", random: "Hide names (random identifiers)", start: "Transfer",
    empty: "No transfers yet.", pause: "Pause", resume: "Resume", cancel: "Cancel", eta: "{{t}} left",
    segments: "{{a}} of {{b}} parts published", retries: "{{n}} retries",
    states: { queued: "Queued", running: "Transferring", paused: "Paused", completed: "Completed", failed: "Error", cancelled: "Cancelled" },
    legal: "Only use content you are allowed to download and redistribute.",
    collision: "Several files of the same type were published with random names. Some clients (NZBGet 26 with “RenameAfterUnpack” enabled) rename them all to the same name and overwrite them: disable that option before downloading.",
  },
  nzb: { title: "Generated NZBs", open: "Open folder", empty: "No NZBs yet.", manifest: "with private manifest", private: "The manifest contains original names: do not share it." },
  collab: {
    title: "Collaborate with a coordinator", url: "Coordinator address (https://…)", token: "Enrollment token", name: "Name of this computer",
    consent: "I agree that the coordinator may send me links to transfer using my accounts and connection. It does not receive my credentials, cannot read my files, and I can leave at any time.",
    join: "Join", leave: "Stop collaborating", start: "Start working", stop: "Stop", joined: "Joined {{url}}", running: "Working for the coordinator",
  },
  set: {
    title: "Settings", save: "Save", saved: "Saved", accounts: "Accounts", changeKey: "Change AllDebrid key", changePass: "Change Usenet password", usenet: "Usenet", groups: "Newsgroups (comma-separated)",
    speed: "Speed and resources", down: "Max download", up: "Max upload", buffer: "Transfer memory (MB)",
    breaks: "Breaks", afterJob: "Break after each job (min)", afterGb: "Break after transferring (GB)", afterActive: "Break after continuous activity (min)", breakLen: "Break length (min)",
    quotas: "Daily quotas", maxDown: "Max daily download (GB)", maxUp: "Max daily upload (GB)", maxActive: "Max daily activity (min)",
    schedule: "Schedule", from: "From", to: "To", days: "Allowed days", tz: "Time zone (empty = system)",
    publish: "Publishing", naming: "Published names", original: "Original name", random: "Random identifier", segment: "Part size (KB)",
    language: "Language", storage: "Storage", outDir: "NZB folder", note: "Limits and breaks are your preferences: they do not guarantee a provider won't restrict your account.",
    dayNames: { mon: "M", tue: "T", wed: "W", thu: "T", fri: "F", sat: "S", sun: "S" },
  },
  common: { error: "Error", unlimited: "unlimited" },
};

i18n.use(initReactI18next).init({
  resources: { es: { translation: es }, en: { translation: en } },
  lng: navigator.language.startsWith("es") ? "es" : "en",
  fallbackLng: "en",
  interpolation: { escapeValue: false },
});

export default i18n;
