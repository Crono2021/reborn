// Typed wrappers over the Tauri commands (see src-tauri/src/lib.rs).
import { invoke } from "@tauri-apps/api/core";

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
}
/** Collaborators, ranking and catalog progress shared by the coordinator. */
export interface CommunityOverview {
  enabled: boolean;
  generated_at: number;
  upload_bytes_per_sec: number;
  total_bytes_uploaded: number;
  total_jobs_completed: number;
  catalog: { done: number; active: number; pending: number };
  /** Optional: older coordinators of this feature did not send it. */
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
export interface Overview {
  alldebrid_configured: boolean;
  usenet_configured: boolean;
  keyring_available: boolean;
  coordinator_enabled: boolean;
  coordinator_url: string | null;
  worker_running: boolean;
  worker_error: string | null;
  worker_job: Progress | null;
  availability: { state: string; until?: string; next_start?: string; resets_at?: string };
  usage: { downloaded_today: number; uploaded_today: number; active_secs_today: number; break_until: string | null; manual_pause: boolean };
  language: string;
  setup_complete: boolean;
  bytes_down_total: number;
  bytes_up_total: number;
  connections_open: number;
  connections_max: number;
  quota: { daily_download_limit: number | null; daily_upload_limit: number | null; max_active_minutes_per_day: number | null };
  status: RuntimeStatus;
  app_version: string;
  update_available: string | null;
}
export interface UsenetProfile {
  name: string;
  host: string;
  port: number;
  tls: boolean;
  username: string | null;
  max_connections: number;
  newsgroups: string[];
  segment_size: number;
  ca_pem?: string | null;
  poster: string;
  message_id_domain: string;
}
export interface TimeWindow {
  start: string;
  end: string;
}
export interface SchedulePolicy {
  break_after_job_minutes: number | null;
  break_after_bytes: number | null;
  break_after_active_minutes: number | null;
  break_minutes: number | null;
  max_active_minutes_per_day: number | null;
  daily_download_limit: number | null;
  daily_upload_limit: number | null;
  allowed_windows: TimeWindow[];
  allowed_days: string[];
  timezone: string | null;
}
export interface WorkerConfig {
  version: number;
  language: string;
  usenet_profiles: UsenetProfile[];
  active_usenet_profile: string | null;
  naming: "original" | "random";
  limits: { download: number; upload: number; buffer_budget: number; max_concurrent_jobs: number };
  schedule: SchedulePolicy;
  coordinator: { enabled: boolean; url: string | null; worker_id: string | null; consent_at: number | null };
  output_dir: string | null;
  /** Nick shown to the other collaborators; null = anonymous. */
  nick?: string | null;
}
export interface TransferView {
  id: string;
  link: string;
  files: [string, number | null][];
  state: "queued" | "running" | "paused" | "completed" | "failed" | "cancelled";
  error: string | null;
  nzb_path: string | null;
  warnings: string[];
  progress: Progress;
  started_at: number;
}
export interface NzbEntry {
  name: string;
  path: string;
  size: number;
  modified: number;
  has_manifest: boolean;
}

export const ipc = {
  overview: () => invoke<Overview>("overview"),
  community: () => invoke<CommunityOverview | null>("network_community"),
  getConfig: () => invoke<WorkerConfig>("get_config"),
  saveConfig: (config: WorkerConfig) => invoke<void>("save_config", { config }),
  setSecret: (kind: "alldebrid" | "usenet", value: string, profile?: string) => invoke<void>("set_secret", { kind, value, profile }),
  checkAlldebrid: () => invoke<{ username: string; premium: boolean; premium_until: number | null }>("check_alldebrid"),
  checkUsenet: () => invoke<{ connected: boolean; authenticated: boolean; posting_allowed: boolean | null }>("check_usenet"),
  startTransfer: (link: string, randomNames?: boolean) => invoke<string>("start_transfer", { link, randomNames }),
  listTransfers: () => invoke<TransferView[]>("list_transfers"),
  control: (id: string, action: "pause" | "resume" | "cancel") => invoke<void>("control_transfer", { id, action }),
  listNzbs: () => invoke<NzbEntry[]>("list_nzbs"),
  outputDir: () => invoke<string>("output_dir"),
  setManualPause: (paused: boolean) => invoke<void>("set_manual_pause", { paused }),
  join: (url: string, token: string, name: string, consent: boolean) => invoke<string>("coordinator_join", { url, token, name, consent }),
  leave: () => invoke<void>("coordinator_leave"),
  workerStart: () => invoke<void>("worker_start"),
  workerStop: () => invoke<void>("worker_stop"),
};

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

/** Speed units for the UI. Backend stores bytes/second; 0 = unlimited. */
export const units = {
  toBytesPerSec(v: number, unit: "KB/s" | "MB/s" | "Mbps"): number {
    if (!v || v <= 0) return 0;
    return Math.round(unit === "KB/s" ? v * 1e3 : unit === "MB/s" ? v * 1e6 : (v * 1e6) / 8);
  },
  fromBytesPerSec(b: number): { v: number; unit: "MB/s" } {
    return { v: b ? Math.round((b / 1e6) * 100) / 100 : 0, unit: "MB/s" };
  },
};
