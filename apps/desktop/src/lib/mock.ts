// Development-only IPC mock (VITE_MOCK=1) to preview and test the UI in a
// normal browser. Never included in production builds.
//
// URL flags: `?setup` starts in the setup; `?state=paused|problem|waiting|
// resting|stopped|outside|quota|cap` forces a dashboard state; `?fail=destination`
// makes the destination check fail with a login error; `?rank=low` puts you
// below the top 50 of the ranking.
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
  let sinceReset = forced === "cap" ? 500e9 : 120e9;
  const nicks = ["marta_ul", "kiko88", null, "n0va", "lince", "pixel", "otto", null, "rayo", "bea_up"];
  const ranking = Array.from({ length: 50 }, (_, i) => ({
    position: i + 1, nick: i === 1 && q.get("rank") !== "low" ? "zeta" : (nicks[i % nicks.length] && `${nicks[i % nicks.length]}${i >= 10 ? i : ""}`),
    you: i === 1 && q.get("rank") !== "low", bytes_uploaded: Math.round(42e12 / (i + 1)), jobs_completed: Math.max(1, 270 - i * 5),
  }));
  if (q.get("rank") === "low") ranking.push({ position: 63, nick: "zeta", you: true, bytes_uploaded: 0.4e12, jobs_completed: 4 });
  const inHours = (h: number) => new Date(Date.now() + h * 3600e3).toISOString();
  const availability = () =>
    forced === "resting" ? { state: "resting", until: inHours(0.5) }
      : forced === "outside" ? { state: "outside_schedule", next_start: inHours(5) }
      : forced === "quota" ? { state: "quota_reached", resets_at: inHours(7) }
      : forced === "cap" && sinceReset > 0 ? { state: "upload_cap_reached", limit: 500e9 }
      : { state: "available" };
  const cfg: Record<string, unknown> = {
    version: 1, language: "es",
    usenet_profiles: joined
      ? [{ name: "destino", host: "news.vipernews.com", port: 563, tls: true, username: "demo", max_connections: 40, usage_percent: 75, newsgroups: ["alt.binaries.flowed"], segment_size: 716800, ca_pem: null, role: "upload" },
         { name: "comprobador", host: "news.eweka.nl", port: 563, tls: true, username: "demo2", max_connections: 20, usage_percent: 50, newsgroups: [], segment_size: 716800, ca_pem: null, role: "checker" }]
      : [],
    active_usenet_profile: joined ? "destino" : null,
    limits: { download: 0, upload: 0, buffer_budget: 67108864, max_concurrent_jobs: 1 },
    schedule: forced === "cap" ? { stop_after_upload: 500e9 } : {}, coordinator: { enabled: joined, url: joined ? "https://coord.example" : null, worker_id: joined ? "w1" : null, consent_at: null },
    output_dir: null, nick: "zeta", source: joined ? "alldebrid" : null, source_usenet_profile: null,
  };
  // «Renombrador multimedia»: a small in-memory session with sample items.
  const mr = renamerMock();
  const t0 = Date.now();
  mockIPC((cmd, args) => {
    if (cmd.startsWith("mr_") || cmd === "plugin:dialog|open") return mr(cmd, args as Record<string, unknown>);
    const el = (Date.now() - t0) / 1000;
    const now = Math.floor(Date.now() / 1000);
    switch (cmd) {
      case "overview": {
        const active = running && !paused && (!forced || (forced === "cap" && sinceReset === 0));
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
          availability: availability(),
          usage: { downloaded_today: 31.2e9, uploaded_today: 32.9e9 + up, active_secs_today: 3600, break_until: null, manual_pause: paused, uploaded_since_reset: sinceReset + up },
          language: cfg.language, setup_complete: joined && sourceOk && destOk,
          bytes_down_total: down, bytes_up_total: up,
          connections_open: active ? 30 : 0, connections_max: 30,
          app_version: "0.1.21", update_available: null, update_required_version: null,
          usenet_accounts: (cfg.usenet_profiles as { name: string; host: string; role?: string; max_connections: number; usage_percent: number }[]).map((p) => ({
            name: p.name, host: p.host, role: p.role ?? null, connections: Math.max(1, Math.floor((p.max_connections * p.usage_percent) / 100)), ready: true,
          })),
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
              ranking,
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
      case "reset_upload_cap": sinceReset = 0; up = 0; return null;
      case "coordinator_join": joined = true; running = true; return "w1";
      case "coordinator_leave": joined = false; running = false; return null;
      case "worker_start": running = true; return null;
      case "worker_stop": running = false; return null;
      default: return null;
    }
  });
}

function renamerMock() {
  type Item = Record<string, unknown> & { id: number; status: string; proposed: string | null; original: string };
  const det = (v: string, a: string) => ({ source: "native", video_format: v, resolution: v === "2160p" ? "3840x2160" : "1920x1080", video_codec: "h265", hdr: v === "2160p" ? "HDR10" : "", audio: [{ codec: a, channels: "6ch", language: "spa" }], size: 4.2e9 });
  const cand = (id: string, title: string, year: number, score: number, kind = "movie") => ({ provider: kind === "tv" ? "tvdb" : "tmdb", kind, id, title, original_title: title, year, overview: "", has_poster: true, score, tmdb_id: kind === "tv" ? "" : id, tvdb_id: kind === "tv" ? id : "", release_date: `${year}-01-01` });
  const sample = (): Item[] => [
    { id: 1, kind: "movie", folder: "/Users/demo/Descargas", original: "Dune.Part.Two.2024.2160p.UHD.mkv", proposed: "Dune Parte dos (2024)/Dune Parte dos (2024) 2160p HDR10 EAC3.mkv", moves: [{ from: "/a/1", to: "/b/1", from_name: "Dune.Part.Two.2024.2160p.UHD.mkv", to_name: "Dune Parte dos (2024)/Dune Parte dos (2024) 2160p HDR10 EAC3.mkv" }], title: "Dune Part Two", year: 2024, season: -1, episodes: [], details: det("2160p", "EAC3"), candidates: [cand("693134", "Dune: Parte dos", 2024, 1)], chosen: cand("693134", "Dune: Parte dos", 2024, 1), auto_chosen: true, status: "ready", problem: null },
    { id: 2, kind: "movie", folder: "/Users/demo/Descargas", original: "Alien.mkv", proposed: null, moves: [], title: "Alien", year: 0, season: -1, episodes: [], details: det("1080p", "DTS"), candidates: [cand("348", "Alien, el octavo pasajero", 1979, 0.89), cand("8077", "Alien³", 1992, 0.85)], chosen: null, auto_chosen: false, status: "needs_choice", problem: null },
    { id: 3, kind: "tv", folder: "/Users/demo/Series/The Bear", original: "The.Bear.S02E03.1080p.mkv", proposed: "The Bear - S02E03 - Sundae.mkv", moves: [{ from: "/a/3", to: "/b/3", from_name: "The.Bear.S02E03.1080p.mkv", to_name: "The Bear - S02E03 - Sundae.mkv" }], title: "The Bear", year: 0, season: 2, episodes: [3], details: det("1080p", "EAC3"), candidates: [cand("412", "The Bear", 2022, 1, "tv")], chosen: cand("412", "The Bear", 2022, 1, "tv"), auto_chosen: true, status: "ready", problem: null },
    { id: 4, kind: "movie", folder: "/Users/demo/Descargas", original: "Alien.1979.mkv", proposed: "Alien, el octavo pasajero (1979)/Alien, el octavo pasajero (1979) 1080p DTS.mkv", moves: [], title: "Alien", year: 1979, season: -1, episodes: [], details: det("1080p", "DTS"), candidates: [], chosen: cand("348", "Alien, el octavo pasajero", 1979, 1), auto_chosen: true, status: "conflict", problem: "exists" },
  ];
  let items: Item[] = [];
  const options = { tv_organize: false, tv_root: null as string | null };
  const keys = { tmdb: true, tvdb: false, tvdb_pin: false };
  let undo: Item[] = [];
  const history: Record<string, unknown>[] = [
    {
      timestamp: Math.floor(Date.now() / 1000) - 3600,
      action: "rename",
      kind: "movie",
      from: "/Users/demo/Descargas/Interstellar.2014.2160p.mkv",
      to: "/Users/demo/Descargas/Interstellar (2014) 2160p HDR10 DTS.mkv",
      tmdb_id: "157336",
      tvdb_id: null,
      match_source: "filename",
      warnings: [],
    },
  ];
  const state = () => structuredClone({ items, options, can_undo: undo.length > 0, keys, mediainfo_library: null, mediainfo_version: null });
  return (cmd: string, a: Record<string, unknown>) => {
    switch (cmd) {
      case "plugin:dialog|open": return ["/Users/demo/Descargas"];
      case "mr_scan": if (!items.length) items = sample(); return state();
      case "mr_clear": items = []; undo = []; return state();
      case "mr_remove": items = items.filter((i) => !(a.ids as number[]).includes(i.id)); return state();
      case "mr_choose": {
        const c = a.candidate as Record<string, unknown>;
        for (const i of items) if ((a.ids as number[]).includes(i.id)) Object.assign(i, { chosen: c, auto_chosen: false, status: "ready", proposed: `${c.title} (${c.year})/${c.title} (${c.year}) 1080p DTS.mkv` });
        return state();
      }
      case "mr_set_kind": { const i = items.find((x) => x.id === a.id); if (i) Object.assign(i, { kind: a.kind, chosen: null, status: "unidentified", proposed: null }); return state(); }
      case "mr_set_options": Object.assign(options, a.options); return state();
      case "mr_set_key": (keys as Record<string, boolean>)[a.kind as string] = !!(a.value as string).trim(); return state();
      case "mr_rename": {
        const ids = a.ids as number[];
        const now = Math.floor(Date.now() / 1000);
        undo = structuredClone(items.filter((i) => ids.includes(i.id) && i.status === "ready"));
        for (const i of items) {
          if (ids.includes(i.id) && i.status === "ready") {
            const toName = (i.proposed ?? "").split("/").pop() ?? i.original;
            history.unshift({
              timestamp: now,
              action: "rename",
              kind: i.kind,
              from: `${i.folder}/${i.original}`,
              to: `${i.folder}/${toName}`,
              tmdb_id: (i.chosen as { tmdb_id?: string } | null)?.tmdb_id || null,
              tvdb_id: (i.chosen as { tvdb_id?: string } | null)?.tvdb_id || null,
              match_source: "filename",
              warnings: [],
            });
            Object.assign(i, { status: "renamed", original: toName });
          }
        }
        return { report: { renamed: undo.length, skipped: 0, failed: [] }, state: state() };
      }
      case "mr_undo": {
        const n = undo.length;
        const now = Math.floor(Date.now() / 1000);
        for (const u of undo) {
          const cur = items.find((i) => i.id === u.id);
          if (cur) {
            history.unshift({
              timestamp: now,
              action: "undo",
              kind: u.kind,
              from: `${u.folder}/${cur.original}`,
              to: `${u.folder}/${u.original}`,
              tmdb_id: (u.chosen as { tmdb_id?: string } | null)?.tmdb_id || null,
              tvdb_id: (u.chosen as { tvdb_id?: string } | null)?.tvdb_id || null,
              match_source: null,
              warnings: [],
            });
          }
        }
        items = items.map((i) => undo.find((u) => i.id === u.id) ?? i);
        undo = [];
        return { report: { renamed: n, skipped: 0, failed: [] }, state: state() };
      }
      case "mr_history": return structuredClone(history.slice(0, Number(a?.limit ?? 100)));
      default: return state();
    }
  };
}
