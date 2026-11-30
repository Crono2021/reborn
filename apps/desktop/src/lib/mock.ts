// Development-only IPC mock (VITE_MOCK=1) to preview and test the UI in a
// normal browser. Never included in production builds.
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";

let mockBytes = 0;

export function installMocks() {
  mockWindows("main");
  let setup = new URLSearchParams(location.search).has("setup");
  const cfg = {
    version: 1, language: "es", usenet_profiles: [], active_usenet_profile: null, naming: "original",
    limits: { download: 0, upload: 5_000_000, buffer_budget: 67108864, max_concurrent_jobs: 1 },
    schedule: { break_after_job_minutes: 5, break_after_bytes: null, break_after_active_minutes: null, break_minutes: null, max_active_minutes_per_day: null, daily_download_limit: 200e9, daily_upload_limit: null, allowed_windows: [{ start: "01:00:00", end: "08:00:00" }], allowed_days: [], timezone: "Europe/Madrid" },
    coordinator: { enabled: false, url: null, worker_id: null, consent_at: null }, output_dir: null, nick: "zeta",
  };
  const t0 = Date.now();
  mockIPC((cmd) => {
    const el = (Date.now() - t0) / 1000;
    switch (cmd) {
      case "overview":
        return {
          alldebrid_configured: !setup, usenet_configured: !setup, keyring_available: true, coordinator_enabled: true, coordinator_url: "https://coord.example",
          worker_running: false, worker_error: null, worker_job: null, availability: { state: "available" },
          usage: { downloaded_today: 12.4e9, uploaded_today: 12.9e9, active_secs_today: 3600, break_until: null, manual_pause: false },
          language: "es", setup_complete: !setup,
          bytes_down_total: (mockBytes += 9.2e6), bytes_up_total: mockBytes * 0.97,
          connections_open: 47, connections_max: 50,
          quota: { daily_download_limit: 200e9, daily_upload_limit: null, max_active_minutes_per_day: 600 },
          app_version: "0.1.1", update_available: "0.1.2",
          status: {
            last_error: { at: Math.floor(Date.now() / 1000) - 300, kind: "source_changed", message: "source content changed: size is 5210277942, expected 42", retrying: true },
            coordinator_last_contact: Math.floor(Date.now() / 1000) - 20, coordinator_unreachable_since: null,
            lease_expires_at: Math.floor(Date.now() / 1000) + 240,
            network: { jobs_pending: 12, jobs_active: 3, workers_active: 4, files_published_today: 9, bytes_published_today: 41.7e9, latest_worker_version: "0.1.2" },
            network_at: Math.floor(Date.now() / 1000), premium: true, premium_until: Math.floor(Date.now() / 1000) + 40 * 86400, premium_checked_at: Math.floor(Date.now() / 1000),
          },
        };
      case "network_community": {
        const now = Math.floor(Date.now() / 1000);
        const up = (title: string | null, total: number, frac: number) => ({ title, bytes_total: total, bytes_confirmed: Math.min(total, Math.round(total * frac + el * 20e6)) });
        return {
          enabled: true, generated_at: now, upload_bytes_per_sec: 155e6 + Math.round(Math.sin(el / 5) * 4e6),
          total_bytes_uploaded: 151.5e12, total_jobs_completed: 1284,
          catalog: { done: 1284, active: 10, pending: 402 }, online_count: 6,
          online: [
            { nick: "zeta", you: true, status: "transferring", upload_bytes_per_sec: 46.9e6, uploads: [up("Sintel.2010.2160p.mkv", 4.5e9, 0.64), up("Spring.2019.1080p.mkv", 1.2e9, 0.2)] },
            { nick: "marta_ul", you: false, status: "transferring", upload_bytes_per_sec: 36.2e6, uploads: [up("Tears.of.Steel.2012.1080p.mkv", 6.1e9, 0.31)] },
            { nick: "kiko88", you: false, status: "transferring", upload_bytes_per_sec: 26.3e6, uploads: [up("Big.Buck.Bunny.2008.1080p.mkv", 0.9e9, 0.92)] },
            { nick: "lauraNZ", you: false, status: "transferring", upload_bytes_per_sec: 21.2e6, uploads: [up(null, 0, 0)] },
            { nick: "n0va", you: false, status: "resting", upload_bytes_per_sec: 0, uploads: [] },
            { nick: null, you: false, status: "available", upload_bytes_per_sec: 0, uploads: [] },
          ],
          ranking: [
            { position: 1, nick: "zeta", you: true, bytes_uploaded: 41.7e12, jobs_completed: 268 },
            { position: 2, nick: "marta_ul", you: false, bytes_uploaded: 38.2e12, jobs_completed: 245 },
            { position: 3, nick: "kiko88", you: false, bytes_uploaded: 22.9e12, jobs_completed: 147 },
            { position: 4, nick: "pepeloco", you: false, bytes_uploaded: 18.5e12, jobs_completed: 120 },
            { position: 5, nick: null, you: false, bytes_uploaded: 14.1e12, jobs_completed: 91 },
            { position: 6, nick: "lauraNZ", you: false, bytes_uploaded: 12.0e12, jobs_completed: 77 },
            { position: 7, nick: "n0va", you: false, bytes_uploaded: 4.1e12, jobs_completed: 39 },
          ],
          recent: [
            { title: "Coffee.Run.2020.1080p.mkv", nick: "kiko88", completed_at: now - 240 },
            { title: "Sprite.Fright.2021.2160p.mkv", nick: "marta_ul", completed_at: now - 720 },
            { title: "Wing.It.2023.1080p.mkv", nick: "zeta", completed_at: now - 1500 },
            { title: "Charge.2022.1080p.mkv", nick: null, completed_at: now - 1860 },
            { title: "Caminandes.Llamigos.2016.1080p.mkv", nick: "n0va", completed_at: now - 2880 },
          ],
        };
      }
      case "get_config": return cfg;
      case "save_config": return null;
      case "set_secret": return null;
      case "check_alldebrid": return { username: "demo", premium: true, premium_until: 1999999999 };
      case "check_usenet": return { connected: true, authenticated: true, posting_allowed: true };
      case "list_transfers": {
        const total = 4.7e9;
        const done = Math.min(total, 1.2e9 + el * 40e6);
        return [
          { id: "a", link: "https://hoster.example/f/1", files: [["Vacaciones 2024.mkv", total]], state: "running", error: null, nzb_path: null, warnings: [], started_at: 2,
            progress: { total_bytes: total, total_segments: 6556, bytes_downloaded: done + 20e6, bytes_uploaded: done * 1.03, bytes_confirmed: done, segments_confirmed: Math.floor(done / 716800), segments_skipped: 0, post_retries: 1 } },
          { id: "b", link: "magnet:?xt=urn:btih:…", files: [["backup.part1.rar", 1e9], ["backup.part2.rar", 3e8]], state: "completed", error: null, warnings: ["random_names_same_type"], nzb_path: "/Users/demo/reborn/nzb/backup.part1.rar-1a2b3c4d.nzb", started_at: 1,
            progress: { total_bytes: 1.3e9, total_segments: 1814, bytes_downloaded: 1.3e9, bytes_uploaded: 1.34e9, bytes_confirmed: 1.3e9, segments_confirmed: 1814, segments_skipped: 0, post_retries: 0 } },
        ];
      }
      case "list_nzbs": return [{ name: "backup.part1.rar-1a2b3c4d.nzb", path: "/x/a.nzb", size: 412000, modified: Math.floor(Date.now() / 1000) - 3600, has_manifest: true }];
      case "output_dir": return "/Users/demo/Library/Application Support/org.reborn.reborn/nzb";
      default: return null;
    }
  });
  (window as unknown as { __finishSetup: () => void }).__finishSetup = () => (setup = false);
}
