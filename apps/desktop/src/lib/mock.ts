// Development-only IPC mock (VITE_MOCK=1) to preview and test the UI in a
// normal browser. Never included in production builds.
//
// URL flags: `?setup` starts in the setup; `?state=paused|problem|waiting|
// resting|stopped` forces a dashboard state; `?fail=destination` makes the
// destination check fail with a login error.
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";

export function installMocks() {
  mockWindows("main");
  const q = new URLSearchParams(location.search);
  const forced = q.get("state");
  let joined = !q.has("setup");
  let sourceOk = joined;
  let destOk = joined;
  let paused = forced === "paused";
  let running = forced !== "stopped" && forced !== "problem";
  let up = 0;
  let down = 0;
  const cfg: Record<string, unknown> = {
    version: 1, language: "es",
    usenet_profiles: joined
      ? [{ name: "destino", host: "news.vipernews.com", port: 563, tls: true, username: "demo", max_connections: 40, usage_percent: 75, newsgroups: ["alt.binaries.flowed"], segment_size: 716800, ca_pem: null }]
      : [],
    active_usenet_profile: joined ? "destino" : null,
    limits: { download: 0, upload: 0, buffer_budget: 67108864, max_concurrent_jobs: 1 },
    schedule: {}, coordinator: { enabled: joined, url: joined ? "https://coord.example" : null, worker_id: joined ? "w1" : null, consent_at: null },
    output_dir: null, nick: "zeta", source: joined ? "alldebrid" : null, source_usenet_profile: null,
  };
  const t0 = Date.now();
  mockIPC((cmd, args) => {
    const el = (Date.now() - t0) / 1000;
    const now = Math.floor(Date.now() / 1000);
    switch (cmd) {
      case "overview": {
        const active = running && !paused && !forced;
        if (active) {
          up += 38e6 * 2 + Math.sin(el) * 3e6;
          down += 40e6 * 2;
        }
        const total = 4.7e9;
        return {
          alldebrid_configured: sourceOk, source: cfg.source, source_configured: sourceOk, destination_configured: destOk, coordinator_joined: joined,
          keyring_available: true, coordinator_url: joined ? "https://coord.example" : null, default_coordinator_url: "https://coord.example",
          worker_running: running, worker_error: forced === "problem" ? "worker: usenet: authentication failed (481): Authentication failed" : null,
          worker_job: active ? { total_bytes: total, total_segments: 6556, bytes_downloaded: 0, bytes_uploaded: 0, bytes_confirmed: Math.min(total, 1.9e9 + el * 76e6), segments_confirmed: 0, segments_skipped: 0, post_retries: 0, connections_open: 30 } : null,
          current_file: active ? "Sintel.2010.2160p.mkv" : null,
          availability: { state: forced === "resting" ? "resting" : "available" },
          usage: { downloaded_today: 31.2e9, uploaded_today: 32.9e9 + up, active_secs_today: 3600, break_until: null, manual_pause: paused },
          language: cfg.language, setup_complete: joined && sourceOk && destOk,
          bytes_down_total: down, bytes_up_total: up,
          connections_open: active ? 30 : 0, connections_max: 30,
          app_version: "0.1.8", update_available: null,
          status: {
            last_error: null, coordinator_last_contact: now - 20, coordinator_unreachable_since: null, lease_expires_at: now + 240,
            network: null, network_at: null, premium: true, premium_until: now + 40 * 86400, premium_checked_at: now,
          },
        };
      }
      case "network_community":
        return joined
          ? {
              enabled: true, generated_at: now, upload_bytes_per_sec: 155e6 + Math.round(Math.sin(el / 5) * 4e6),
              total_bytes_uploaded: 151.5e12, total_jobs_completed: 1284, catalog: { done: 1284, active: 10, pending: 402 }, online_count: 6, online: [],
              ranking: [
                { position: 1, nick: "marta_ul", you: false, bytes_uploaded: 41.7e12, jobs_completed: 268 },
                { position: 2, nick: "zeta", you: true, bytes_uploaded: 38.2e12, jobs_completed: 245 },
                { position: 3, nick: "kiko88", you: false, bytes_uploaded: 22.9e12, jobs_completed: 147 },
                { position: 4, nick: null, you: false, bytes_uploaded: 14.1e12, jobs_completed: 91 },
                { position: 5, nick: "n0va", you: false, bytes_uploaded: 4.1e12, jobs_completed: 39 },
              ],
              recent: [],
            }
          : null;
      case "get_config": return structuredClone(cfg);
      case "save_config": Object.assign(cfg, (args as { config: object }).config); return null;
      case "set_secret": return null;
      case "check_alldebrid": sourceOk = true; return { username: "demo", premium: true, premium_until: now + 86400 * 40 };
      case "check_usenet": {
        const role = (args as { role?: string }).role;
        if (role === "destination" && q.get("fail") === "destination") throw "usenet: authentication failed (481): Authentication failed";
        if (role === "source") sourceOk = true;
        else destOk = true;
        return { connected: true, authenticated: true, posting_allowed: true };
      }
      case "set_manual_pause": paused = (args as { paused: boolean }).paused; return null;
      case "coordinator_join": joined = true; running = true; return "w1";
      case "coordinator_leave": joined = false; running = false; return null;
      case "worker_start": running = true; return null;
      case "worker_stop": running = false; return null;
      default: return null;
    }
  });
}
