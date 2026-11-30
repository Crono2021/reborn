// Admin API client. The session lives in an HttpOnly cookie; the CSRF token
// is kept in memory only (never in localStorage) and sent on every write.
let csrf: string | null = null;

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message);
  }
}

async function req<T>(method: string, path: string, body?: unknown, raw = false): Promise<T> {
  const headers: Record<string, string> = {};
  if (body !== undefined && !raw) headers["content-type"] = "application/json";
  if (method !== "GET" && csrf) headers["x-csrf-token"] = csrf;
  const r = await fetch(`/api/v1/admin${path}`, {
    method,
    headers,
    credentials: "same-origin",
    body: body === undefined ? undefined : raw ? (body as string) : JSON.stringify(body),
  });
  if (r.status === 204) return undefined as T;
  const text = await r.text();
  const data = text ? JSON.parse(text) : undefined;
  if (!r.ok) throw new ApiError(r.status, data?.error ?? r.statusText);
  return data as T;
}

export const api = {
  async restore(): Promise<boolean> {
    try {
      csrf = (await req<{ csrf: string }>("GET", "/session")).csrf;
      return true;
    } catch {
      return false;
    }
  },
  async login(password: string) {
    csrf = (await req<{ csrf: string }>("POST", "/login", { password })).csrf;
  },
  async logout() {
    await req("POST", "/logout");
    csrf = null;
  },
  stats: () => req<Stats>("GET", "/stats"),
  jobs: (state?: string, search?: string, kind?: Kind) => {
    const q = new URLSearchParams();
    if (state) q.set("state", state);
    if (kind) q.set("kind", kind);
    if (search) q.set("search", search);
    return req<{ jobs: Job[] }>("GET", `/jobs?${q}`);
  },
  importLinks: (text: string, kind: Kind) => req<ImportReport>("POST", "/jobs/import", { text, kind }),
  setJobMeta: (id: string, meta: MediaMeta) => req("POST", `/jobs/${encodeURIComponent(id)}/meta`, meta),
  setCatalogMeta: (id: number, meta: MediaMeta) => req("POST", `/catalog/${id}/meta`, meta),
  cancel: (id: string) => req("POST", `/jobs/${encodeURIComponent(id)}/cancel`),
  retry: (id: string) => req("POST", `/jobs/${encodeURIComponent(id)}/retry`),
  deleteJob: (id: string) => req("DELETE", `/jobs/${encodeURIComponent(id)}`),
  priority: (id: string, priority: number) => req("POST", `/jobs/${encodeURIComponent(id)}/priority`, { priority }),
  pauseQueue: () => req("POST", "/queue/pause"),
  resumeQueue: () => req("POST", "/queue/resume"),
  workers: () => req<{ workers: Worker[] }>("GET", "/workers"),
  revoke: (id: string) => req("POST", `/workers/${encodeURIComponent(id)}/revoke`),
  enroll: (label: string, ttl_hours: number) =>
    req<{ enrollment_token: string; expires_in_secs: number }>("POST", "/enrollment-tokens", { label, ttl_hours }),
  catalog: (search?: string, confidence?: string, kind?: Kind) => {
    const q = new URLSearchParams();
    if (kind) q.set("kind", kind);
    if (search) q.set("search", search);
    if (confidence) q.set("confidence", confidence);
    return req<{ files: CatalogRow[] }>("GET", `/catalog?${q}`);
  },
  review: (id: number, confirm: boolean, sha256?: string) => req("POST", `/catalog/${id}/review`, { confirm, sha256 }),
  deleteCatalog: (id: number) => req("DELETE", `/catalog/${id}`),
  importNzb: (xml: string) => req<{ nzb_id: string }>("POST", "/nzbs/import", xml, true),
  search: (q: string) => req<SearchResult>("GET", `/search?q=${encodeURIComponent(q)}`),
  importCandidate: (indexer: string, guid: string) => req<{ nzb_id: string }>("POST", "/search/import", { indexer, guid }),
  nzbUrl: (id: string) => `/api/v1/admin/nzbs/${encodeURIComponent(id)}`,
  exportUrl: () => `/api/v1/admin/export`,
  settings: () => req<Settings>("GET", "/settings"),
  saveSettings: (b: { telegram_bot_token?: string; telegram_chat_id?: string; latest_worker_version?: string }) => req("POST", "/settings", b),
  telegramTest: () => req("POST", "/telegram/test"),
};

export interface Settings {
  telegram_chat_id: string | null;
  telegram_token_set: boolean;
  latest_worker_version: string | null;
}

export interface Stats {
  workers_registered: number;
  workers_connected: number;
  workers_available: number;
  workers_resting: number;
  jobs_pending: number;
  jobs_active: number;
  jobs_completed: number;
  jobs_failed: number;
  jobs_reused: number;
  files_processed: number;
  bytes_downloaded: number;
  bytes_uploaded: number;
  nzbs_generated: number;
  nzbs_imported: number;
  matches_pending_verification: number;
  estimated_bytes_saved: number;
}
export interface Job {
  id: string;
  link: string;
  normalized_link: string;
  source_id: string | null;
  priority: number;
  state: string;
  attempts: number;
  max_attempts: number;
  last_error: string | null;
  worker_id: string | null;
  nzb_id: string | null;
  bytes_total: number;
  bytes_confirmed: number;
  created_at: number;
  updated_at: number;
  completed_at: number | null;
  kind: Kind | null;
  tmdb_id: number | null;
  season: number | null;
  episode: number | null;
  quality: string | null;
  audio: string | null;
}
export interface Worker {
  id: string;
  name: string;
  platform: string;
  app_version: string;
  status: string;
  status_detail: string | null;
  revoked: boolean;
  last_seen: number;
  bytes_downloaded: number;
  bytes_uploaded: number;
  jobs_completed: number;
  jobs_failed: number;
}
export interface CatalogRow {
  id: number;
  job_id: string | null;
  nzb_id: string;
  original_name: string;
  publish_name: string;
  size: number;
  sha256: string | null;
  provenance: string;
  confidence: string;
  worker_id: string | null;
  published_at: number;
  kind: Kind | null;
  tmdb_id: number | null;
  season: number | null;
  episode: number | null;
  quality: string | null;
  audio: string | null;
}
export type Kind = "movie" | "series";
/** What a link is. Every field is required (season/episode only for series). */
export interface MediaMeta {
  kind: Kind;
  tmdb_id: number;
  season: number | null;
  episode: number | null;
  quality: string;
  audio: string;
}
/** Fields as stored on a row (empty for links imported before metadata existed). */
export type RowMeta = { [K in keyof MediaMeta]: MediaMeta[K] | null };
export interface ImportReport {
  added: number;
  duplicates: number;
  invalid: number;
  rejected?: { line: number; problem: string }[];
}
export interface SearchResult {
  internal: CatalogRow[];
  external: { indexer: string; guid: string; title: string; size: number | null; category: string | null; pub_date: string | null }[];
  errors: string[];
  indexers_configured: number;
}
