// Typed wrappers over the Tauri commands (see src-tauri/src/lib.rs).
import { invoke } from "@tauri-apps/api/core";

declare global {
  interface Window { __TAURI_INTERNALS__?: unknown }
}

const mockMode = import.meta.env.DEV && import.meta.env.VITE_MOCK === "1";
export function isWeb(): boolean {
  return typeof window !== "undefined" && !window.__TAURI_INTERNALS__ && !mockMode;
}

export interface WebSession { csrf: string | null; authenticated?: boolean; passwordRequired?: boolean }
let currentSession: WebSession | null = null;
let pendingSession: Promise<WebSession> | null = null;
const authEvent = "reborn:authentication-required";

export async function webSession(refresh = false): Promise<WebSession> {
  if (!isWeb()) return { csrf: null, authenticated: true };
  if (!refresh && currentSession) return currentSession;
  pendingSession ??= fetch("/api/session", { credentials: "same-origin", cache: "no-store" })
    .then(async (response) => {
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      currentSession = await response.json() as WebSession;
      return currentSession;
    })
    .finally(() => { pendingSession = null; });
  return pendingSession;
}

function post(command: string, csrf: string | null, args: Record<string, unknown> = {}) {
  return fetch(`/api/${command}`, {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", "X-CSRF-Token": csrf ?? "" },
    body: JSON.stringify(args),
  });
}

async function result<T>(response: Response): Promise<T> {
  const body = await response.json().catch(() => null);
  if (!response.ok) throw body?.error ?? `HTTP ${response.status}`;
  return body as T;
}

export async function webLogin(password: string): Promise<WebSession> {
  const session = await webSession(true);
  if (session.authenticated) return session;
  const response = await post("login", session.csrf, { password });
  const { csrf } = await result<{ csrf: string }>(response);
  currentSession = { ...session, csrf, authenticated: true };
  return currentSession;
}

export async function webLogout(): Promise<void> {
  await call("logout");
  currentSession = null;
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isWeb()) return invoke<T>(cmd, args);
  const session = await webSession();
  let response = await post(cmd, session.csrf, args);
  if (response.status === 401 || response.status === 403) {
    // The session may have expired or rotated in another tab. The server
    // rejects auth failures before dispatch, so these requests can be retried.
    const updated = await webSession(true);
    if (updated.authenticated === false) window.dispatchEvent(new Event(authEvent));
    else if (updated.csrf !== session.csrf) response = await post(cmd, updated.csrf, args);
  }
  return result<T>(response);
}

export function onAuthenticationRequired(handler: () => void): () => void {
  window.addEventListener(authEvent, handler);
  return () => window.removeEventListener(authEvent, handler);
}

export async function openExternal(url: string): Promise<void> {
  if (isWeb()) { window.open(url, "_blank", "noopener"); return; }
  const { openUrl } = await import("@tauri-apps/plugin-opener");
  await openUrl(url);
}

export interface Progress {
  total_bytes: number;
  total_segments: number;
  bytes_downloaded: number;
  bytes_uploaded: number;
  bytes_confirmed: number;
  segments_confirmed: number;
  segments_skipped: number;
  post_retries: number;
  connections_open?: number;
}
export interface NetworkOverview {
  jobs_pending: number;
  jobs_active: number;
  workers_active: number;
  files_published_today: number;
  bytes_published_today: number;
  latest_worker_version: string | null;
  min_worker_version?: string | null;
}
/** Collaborators, ranking and catalog progress shared by the coordinator. */
export interface CommunityOverview {
  enabled: boolean;
  generated_at: number;
  upload_bytes_per_sec: number;
  total_bytes_uploaded: number;
  total_jobs_completed: number;
  catalog: { done: number; active: number; pending: number };
  online_count?: number;
  online: {
    nick: string | null;
    you: boolean;
    status: string;
    upload_bytes_per_sec: number;
    uploads: { title: string | null; bytes_total: number; bytes_confirmed: number }[];
  }[];
  ranking: { position: number; nick: string | null; you: boolean; bytes_uploaded: number; jobs_completed: number }[];
  recent: { title: string | null; nick: string | null; completed_at: number }[];
}
export type ErrorKind = "source_changed" | "source" | "usenet" | "account" | "coordinator" | "config" | "other";
export interface RuntimeStatus {
  last_error: { at: number; kind: ErrorKind; message: string; retrying: boolean } | null;
  coordinator_last_contact: number | null;
  coordinator_unreachable_since: number | null;
  lease_expires_at: number | null;
  network: NetworkOverview | null;
  network_at: number | null;
  premium: boolean | null;
  premium_until: number | null;
  premium_checked_at: number | null;
}
export type SourceKind = "alldebrid" | "usenet";
/** Why the worker may or may not work now (timestamps are RFC 3339). */
export type Availability =
  | { state: "available" }
  | { state: "paused" }
  | { state: "resting"; until: string }
  | { state: "outside_schedule"; next_start: string | null }
  | { state: "quota_reached"; resets_at: string }
  | { state: "upload_cap_reached"; limit: number };
export type Day = "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun";
export const DAYS: Day[] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/** Mirrors `SchedulePolicy` (crates/worker/src/schedule.rs). Sizes are bytes, times "HH:MM:SS". */
export interface SchedulePolicy {
  break_after_job_minutes?: number | null;
  break_after_bytes?: number | null;
  break_after_active_minutes?: number | null;
  break_minutes?: number | null;
  max_active_minutes_per_day?: number | null;
  daily_download_limit?: number | null;
  daily_upload_limit?: number | null;
  stop_after_upload?: number | null;
  allowed_windows?: { start: string; end: string }[];
  allowed_days?: Day[];
  timezone?: string | null;
}
export interface Overview {
  alldebrid_configured: boolean;
  source: SourceKind | null;
  source_configured: boolean;
  destination_configured: boolean;
  coordinator_joined: boolean;
  keyring_available: boolean;
  coordinator_url: string | null;
  default_coordinator_url: string | null;
  worker_running: boolean;
  worker_error: string | null;
  worker_job: Progress | null;
  current_file: string | null;
  availability: Availability;
  usage: { downloaded_today: number; uploaded_today: number; active_secs_today: number; break_until: string | null; manual_pause: boolean; uploaded_since_reset?: number };
  language: string;
  setup_complete: boolean;
  bytes_down_total: number;
  bytes_up_total: number;
  connections_open: number;
  connections_max: number;
  status: RuntimeStatus;
  app_version: string;
  update_available: string | null;
  update_required_version?: string | null;
  update_status?: UpdateStatus;
  /** Usenet accounts and what each is used for. */
  usenet_accounts?: AccountView[];
}
export type UsenetRole = "download" | "upload" | "both" | "checker";
export type UpdateState =
  | "idle"
  | "checking"
  | "up_to_date"
  | "available"
  | "downloading"
  | "ready_to_restart"
  | "restarting"
  | "error";

export interface UpdateStatus {
  current_version: string;
  latest_version: string | null;
  state: UpdateState;
  can_self_update: boolean;
  cannot_update_reason: string | null;
  auto_update_enabled: boolean;
  release_url: string | null;
  notes: string | null;
  error: string | null;
  checked_at: number | null;
  downloaded_bytes: number;
  total_bytes: number | null;
}

export interface AccountView {
  name: string;
  host: string;
  role: UsenetRole | null;
  connections: number;
  ready: boolean;
}
export const MAX_USENET_ACCOUNTS = 5;
export const roleUploads = (r: UsenetRole | null | undefined) => r === "upload" || r === "both";
export const roleDownloads = (r: UsenetRole | null | undefined) => r === "download" || r === "both";
export interface UsenetProfile {
  name: string;
  host: string;
  port: number;
  tls: boolean;
  username: string | null;
  /** Connections the account allows. */
  max_connections: number;
  /** Share of them the app may use (1–100). */
  usage_percent: number;
  newsgroups: string[];
  segment_size: number;
  ca_pem?: string | null;
  /** What the account is for (absent in configs from before roles). */
  role?: UsenetRole | null;
}
export interface WorkerConfig {
  version: number;
  language: string;
  usenet_profiles: UsenetProfile[];
  active_usenet_profile: string | null;
  limits: { download: number; upload: number; buffer_budget: number; max_concurrent_jobs: number };
  schedule: SchedulePolicy;
  coordinator: { enabled: boolean; url: string | null; worker_id: string | null; consent_at: number | null };
  output_dir: string | null;
  nick?: string | null;
  source?: SourceKind | null;
  source_usenet_profile?: string | null;
}
export interface UsenetCheck {
  connected: boolean;
  authenticated: boolean;
  posting_allowed: boolean | null;
}

export const ipc = {
  overview: () => call<Overview>("overview"),
  community: () => call<CommunityOverview | null>("network_community"),
  getConfig: () => call<WorkerConfig>("get_config"),
  saveConfig: (config: WorkerConfig, restart = false) => call<void>("save_config", { config, restart }),
  setSecret: (kind: "alldebrid" | "usenet", value: string, profile?: string) => call<void>("set_secret", { kind, value, profile }),
  checkAlldebrid: () => call<{ username: string; premium: boolean; premium_until: number | null }>("check_alldebrid"),
  checkUsenet: (role: "source" | "destination", profile?: string) => call<UsenetCheck>("check_usenet", { role, profile }),
  setManualPause: (paused: boolean) => call<void>("set_manual_pause", { paused }),
  resetUploadCap: () => call<void>("reset_upload_cap"),
  join: (url: string, token: string, name: string, consent: boolean) => call<string>("coordinator_join", { url, token, name, consent }),
  leave: () => call<void>("coordinator_leave"),
  workerStart: () => call<void>("worker_start"),
  workerStop: () => call<void>("worker_stop"),
  updateStatus: () => call<UpdateStatus>("update_status"),
  updateCheck: () => call<UpdateStatus>("update_check"),
  updateApply: () => call<UpdateStatus>("update_apply"),
};

/** Profile names the app uses. */
export const PROFILE = { source: "origen", destination: "destino", checker: "comprobador" } as const;
export const DEFAULT_GROUP = "alt.binaries.flowed";
export const DEFAULT_SEGMENT = 716800;
export const DEFAULT_PERCENT = 75;

/** Connections the app opens for an account (same rule as the backend). */
export function effectiveConnections(max: number, percent: number): number {
  return Math.max(1, Math.floor((Math.max(0, max) * Math.min(100, Math.max(0, percent))) / 100));
}

/**
 * Same rules as the backend (`reborn_protocol::normalize_nick`): spaces and
 * one leading "@" are dropped; only letters, digits, "_", "." and "-", at
 * most 32 characters. `null` = no nick; `undefined` = not valid.
 */
export function normalizeNick(raw: string): string | null | undefined {
  let s = raw.trim();
  if (s.startsWith("@")) s = s.slice(1);
  if (!s) return null;
  if ([...s].length > 32 || !/^[\p{Alphabetic}\p{N}_.-]+$/u.test(s)) return undefined;
  return s;
}

export function formatBytes(n: number): string {
  if (!n || n < 1) return "0 B";
  const u = ["B", "KB", "MB", "GB", "TB", "PB"];
  const i = Math.min(u.length - 1, Math.floor(Math.log10(n) / 3));
  const v = n / 10 ** (i * 3);
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
}

export function formatSpeed(bytesPerSec: number): string {
  return `${formatBytes(bytesPerSec)}/s`;
}

// ---------------------------------------------------------------------------
// «Renombrador multimedia» (src-tauri/src/media_renamer/commands.rs). Local
// renaming only: nothing here touches the worker or the coordinator.

export type MediaKind = "movie" | "tv";
export type ScanMode = "auto" | "movies" | "tv";
export type RenameStatus = "unidentified" | "needs_choice" | "ready" | "unchanged" | "conflict" | "error" | "renamed";
export interface Candidate {
  provider: "tmdb" | "tvdb";
  kind: MediaKind;
  id: string;
  title: string;
  original_title: string;
  year: number;
  overview: string;
  has_poster: boolean;
  score: number;
  tmdb_id: string;
  tvdb_id: string;
  release_date: string;
}
export interface FileMove {
  from: string;
  to: string;
  from_name: string;
  to_name: string;
}
export interface RenameItem {
  id: number;
  kind: MediaKind;
  folder: string;
  original: string;
  proposed: string | null;
  moves: FileMove[];
  title: string;
  year: number;
  season: number;
  episodes: number[];
  details: {
    source: "xml" | "library" | "native" | "none";
    video_format: string;
    resolution: string;
    video_codec: string;
    hdr: string;
    audio: { codec: string; channels: string; language: string }[];
    size: number;
    duration_secs?: number | null;
    container_title?: string;
  };
  candidates: Candidate[];
  chosen: Candidate | null;
  auto_chosen: boolean;
  match_source?: string;
  warnings?: string[];
  status: RenameStatus;
  problem: string | null;
}
export interface RenamerOptions {
  tv_organize: boolean;
  tv_root: string | null;
}
export interface RenamerState {
  items: RenameItem[];
  options: RenamerOptions;
  can_undo: boolean;
  keys: { tmdb: boolean; tvdb: boolean; tvdb_pin: boolean };
  mediainfo_library: string | null;
  mediainfo_version: string | null;
}
export interface RenameReport {
  renamed: number;
  skipped: number;
  failed: [number, string][];
}

export interface RenameHistoryEntry {
  timestamp: number;
  action: "rename" | "undo" | string;
  kind: MediaKind | string;
  from: string;
  to: string;
  tmdb_id?: string | null;
  tvdb_id?: string | null;
  match_source?: string | null;
  warnings: string[];
}

export const renamer = {
  state: () => call<RenamerState>("mr_state"),
  scan: (paths: string[], mode: ScanMode) => call<RenamerState>("mr_scan", { paths, mode }),
  clear: () => call<RenamerState>("mr_clear"),
  remove: (ids: number[]) => call<RenamerState>("mr_remove", { ids }),
  identify: (ids: number[]) => call<RenamerState>("mr_identify", { ids }),
  search: (id: number, kind: MediaKind, query: string, year: number | null) => call<RenamerState>("mr_search", { id, kind, query, year }),
  choose: (ids: number[], candidate: Candidate) => call<RenamerState>("mr_choose", { ids, candidate }),
  setEpisode: (id: number, season: number, episodes: number[]) => call<RenamerState>("mr_set_episode", { id, season, episodes }),
  setKind: (id: number, kind: MediaKind) => call<RenamerState>("mr_set_kind", { id, kind }),
  setOptions: (options: RenamerOptions) => call<RenamerState>("mr_set_options", { options }),
  rename: (ids: number[]) => call<{ report: RenameReport; state: RenamerState }>("mr_rename", { ids }),
  undo: () => call<{ report: RenameReport; state: RenamerState }>("mr_undo"),
  history: (limit = 100) => call<RenameHistoryEntry[]>("mr_history", { limit }),
  setKey: (kind: "tmdb" | "tvdb" | "tvdb_pin", value: string) => call<RenamerState>("mr_set_key", { kind, value }),
};

/** Native file/folder picker (tauri-plugin-dialog). `null` = cancelled. */
export async function pickPaths(directory: boolean, multiple = true): Promise<string[] | null> {
  if (isWeb()) return null;
  const r = await invoke<string | string[] | null>("plugin:dialog|open", { options: { directory, multiple, recursive: directory } });
  if (r == null) return null;
  return Array.isArray(r) ? r : [r];
}
