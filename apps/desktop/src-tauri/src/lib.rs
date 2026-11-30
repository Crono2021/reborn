//! Desktop shell: exposes the worker runtime to the UI as Tauri commands.
//!
//! Security notes:
//! * Secrets flow UI → backend only (when the user types them). No command
//!   returns a secret; the UI only learns whether one is configured.
//! * The coordinator cannot reach this process except through the worker's
//!   own pull loop (no inbound ports, no remote commands).
//! * Capabilities restrict the webview to these commands plus revealing the
//!   NZB folder.

use reborn_core::Secret;
use reborn_transfer::{NamingMode, ProgressSnapshot, TransferControl};
use reborn_worker::config::Paths;
use reborn_worker::runner::{self, RunObserver};
use reborn_worker::secrets::{LayeredStore, SecretStore, names};
use reborn_worker::{WorkerConfig, WorkerContext, coordinated};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, State, WindowEvent};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

type Res<T> = Result<T, String>;

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
enum TState {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

struct Transfer {
    id: String,
    link: String,
    control: TransferControl,
    observer: Arc<RunObserver>,
    state: TState,
    error: Option<String>,
    nzb_path: Option<String>,
    warnings: Vec<String>,
    started_at: i64,
}

#[derive(Serialize)]
struct TransferView {
    id: String,
    link: String,
    files: Vec<(String, Option<u64>)>,
    state: TState,
    error: Option<String>,
    nzb_path: Option<String>,
    warnings: Vec<String>,
    progress: ProgressSnapshot,
    started_at: i64,
}

pub struct App {
    paths: Paths,
    secrets: Arc<LayeredStore>,
    ctx: RwLock<Arc<WorkerContext>>,
    transfers: Mutex<HashMap<String, Transfer>>,
    worker_stop: Mutex<Option<CancellationToken>>,
    worker_observer: Arc<Mutex<Option<Arc<RunObserver>>>>,
    worker_error: Arc<Mutex<Option<String>>>,
}

fn err<E: std::fmt::Display>(e: E) -> String {
    reborn_core::redact(&e.to_string())
}

impl App {
    fn new() -> Res<Self> {
        let paths = Paths::resolve().map_err(err)?;
        let config = WorkerConfig::load(&paths.config_file).map_err(err)?;
        let secrets = Arc::new(LayeredStore::system());
        let ctx = WorkerContext::open(paths.clone(), config, secrets.clone()).map_err(err)?;
        ctx.status.want_nick(ctx.config.nick.clone());
        Ok(Self {
            paths,
            secrets,
            ctx: RwLock::new(Arc::new(ctx)),
            transfers: Mutex::new(HashMap::new()),
            worker_stop: Mutex::new(None),
            worker_observer: Arc::new(Mutex::new(None)),
            worker_error: Arc::new(Mutex::new(None)),
        })
    }

    /// Rebuilds the context after a configuration change; live limits are
    /// applied to the shared limiters so running transfers pick them up.
    async fn reload(&self, config: WorkerConfig) -> Res<()> {
        config.save(&self.paths.config_file).map_err(err)?;
        let old = self.ctx.read().await.clone();
        old.limits.download.set_rate(config.limits.download);
        old.limits.upload.set_rate(config.limits.upload);
        let mut ctx =
            WorkerContext::open(self.paths.clone(), config, self.secrets.clone()).map_err(err)?;
        // keep the same limiter objects so running transfers follow changes
        ctx.limits = Arc::clone(&old.limits);
        ctx.scheduler = Arc::clone(&old.scheduler);
        ctx.job_slots = Arc::clone(&old.job_slots); // takes effect on restart
        ctx.status = Arc::clone(&old.status);
        ctx.scheduler.lock().await.policy = ctx.config.schedule.clone();
        // a new nick is shared with the coordinator on the next contact
        ctx.status.want_nick(ctx.config.nick.clone());
        *self.ctx.write().await = Arc::new(ctx);
        Ok(())
    }
}

#[derive(Serialize)]
struct Overview {
    alldebrid_configured: bool,
    usenet_configured: bool,
    keyring_available: bool,
    coordinator_enabled: bool,
    coordinator_url: Option<String>,
    worker_running: bool,
    worker_error: Option<String>,
    worker_job: Option<ProgressSnapshot>,
    availability: serde_json::Value,
    usage: serde_json::Value,
    language: String,
    setup_complete: bool,
    /// Bytes ever moved by this process (the UI derives speeds from deltas).
    bytes_down_total: u64,
    bytes_up_total: u64,
    connections_open: u64,
    connections_max: usize,
    quota: Quota,
    status: reborn_worker::status::StatusSnapshot,
    app_version: &'static str,
    update_available: Option<String>,
}

#[derive(Serialize)]
struct Quota {
    daily_download_limit: Option<u64>,
    daily_upload_limit: Option<u64>,
    max_active_minutes_per_day: Option<u32>,
}

/// How often the AllDebrid premium expiry is re-checked.
const PREMIUM_REFRESH_SECS: i64 = 6 * 3600;

#[tauri::command]
async fn overview(app: State<'_, Arc<App>>) -> Res<Overview> {
    let ctx = app.ctx.read().await.clone();
    let ad = ctx
        .secrets
        .get(names::ALLDEBRID_API_KEY)
        .map_err(err)?
        .is_some();
    let us = match ctx.config.active_profile() {
        Some(p) => {
            p.username.is_none()
                || ctx
                    .secrets
                    .get(&names::usenet_password(&p.name))
                    .map_err(err)?
                    .is_some()
        }
        None => false,
    };
    let avail = ctx.availability().await;
    let usage = serde_json::to_value(&ctx.scheduler.lock().await.counters).map_err(err)?;
    let running = app.worker_stop.lock().await.is_some();
    let job = app
        .worker_observer
        .lock()
        .await
        .as_ref()
        .map(|o| o.totals());
    let connections_open = job.map_or(0, |j| j.connections_open)
        + app
            .transfers
            .lock()
            .await
            .values()
            .map(|t| t.observer.totals().connections_open)
            .sum::<u64>();
    let status = ctx.status.snapshot();
    // Refresh the premium expiry in the background, at most every 6 h.
    let stale = status
        .premium_checked_at
        .is_none_or(|t| reborn_core::now_unix() - t > PREMIUM_REFRESH_SECS);
    if ad && stale {
        // mark as checked now so concurrent polls do not start more checks
        ctx.status.set_premium(status.premium.unwrap_or(false), status.premium_until);
        let c = Arc::clone(&ctx);
        tauri::async_runtime::spawn(async move {
            if let Ok(a) = runner::check_alldebrid(&c).await {
                c.status.set_premium(a.is_premium, a.premium_until);
            }
        });
    }
    let sched = &ctx.config.schedule;
    Ok(Overview {
        alldebrid_configured: ad,
        usenet_configured: us,
        keyring_available: app.secrets.keyring_available(),
        coordinator_enabled: ctx.config.coordinator.enabled,
        coordinator_url: ctx.config.coordinator.url.clone(),
        worker_running: running,
        worker_error: app.worker_error.lock().await.clone(),
        worker_job: job,
        availability: serde_json::to_value(&avail).map_err(err)?,
        usage,
        language: ctx.config.language.clone(),
        setup_complete: ad && us,
        bytes_down_total: ctx.limits.download.total(),
        bytes_up_total: ctx.limits.upload.total(),
        connections_open,
        connections_max: ctx.config.active_profile().map_or(0, |p| p.max_connections),
        quota: Quota {
            daily_download_limit: sched.daily_download_limit.map(|b| b.0),
            daily_upload_limit: sched.daily_upload_limit.map(|b| b.0),
            max_active_minutes_per_day: sched.max_active_minutes_per_day,
        },
        update_available: reborn_worker::status::update_available(status.network.as_ref()),
        status,
        app_version: reborn_worker::status::APP_VERSION,
    })
}

/// Collaborators, ranking and catalog progress for Home. `None` when not
/// joined to a coordinator or when the coordinator is older. The nick is
/// shared first if the coordinator does not have it yet.
#[tauri::command]
async fn network_community(
    app: State<'_, Arc<App>>,
) -> Res<Option<reborn_protocol::CommunityOverview>> {
    let ctx = app.ctx.read().await.clone();
    if !ctx.config.coordinator.enabled {
        return Ok(None);
    }
    let client = coordinated::client_for(&ctx).map_err(err)?;
    if let Some(id) = &ctx.config.coordinator.worker_id
        && let Err(e) = coordinated::sync_nick(&client, &ctx.status, id).await
    {
        tracing::debug!(error = %e, "nick not shared yet");
    }
    client.community().await.map_err(err)
}

#[tauri::command]
async fn get_config(app: State<'_, Arc<App>>) -> Res<WorkerConfig> {
    Ok(app.ctx.read().await.config.clone())
}

#[tauri::command]
async fn save_config(app: State<'_, Arc<App>>, config: WorkerConfig) -> Res<()> {
    config.validate().map_err(err)?;
    app.reload(config).await
}

/// Stores a secret typed by the user. `kind`: "alldebrid" | "usenet".
#[tauri::command]
async fn set_secret(
    app: State<'_, Arc<App>>,
    kind: String,
    profile: Option<String>,
    value: String,
) -> Res<()> {
    let name = match kind.as_str() {
        "alldebrid" => names::ALLDEBRID_API_KEY.to_string(),
        "usenet" => names::usenet_password(profile.as_deref().ok_or("profile required")?),
        _ => return Err("unknown secret kind".into()),
    };
    let v = Secret::new(value.trim());
    if v.is_empty() {
        return Err("empty value".into());
    }
    match app.secrets.set(&name, &v) {
        Ok(()) => Ok(()),
        Err(_) => {
            // No keyring: keep it for this session only, never on disk.
            app.secrets.session.set(&name, &v).map_err(err)?;
            Err("no_keyring".into())
        }
    }
}

#[tauri::command]
async fn check_alldebrid(app: State<'_, Arc<App>>) -> Res<serde_json::Value> {
    let ctx = app.ctx.read().await.clone();
    let a = runner::check_alldebrid(&ctx).await.map_err(err)?;
    Ok(
        serde_json::json!({ "username": a.username, "premium": a.is_premium, "premium_until": a.premium_until }),
    )
}

#[tauri::command]
async fn check_usenet(app: State<'_, Arc<App>>) -> Res<reborn_nntp::ConnectionCheck> {
    let ctx = app.ctx.read().await.clone();
    runner::check_usenet(&ctx).await.map_err(err)
}

#[tauri::command]
async fn start_transfer(
    app: State<'_, Arc<App>>,
    link: String,
    random_names: Option<bool>,
) -> Res<String> {
    let mut ctx = app.ctx.read().await.clone();
    if let Some(r) = random_names {
        let mut cfg = ctx.config.clone();
        cfg.naming = if r {
            NamingMode::Random
        } else {
            NamingMode::Original
        };
        let mut c =
            WorkerContext::open(app.paths.clone(), cfg, app.secrets.clone()).map_err(err)?;
        c.limits = Arc::clone(&ctx.limits);
        c.scheduler = Arc::clone(&ctx.scheduler);
        c.job_slots = Arc::clone(&ctx.job_slots);
        c.status = Arc::clone(&ctx.status);
        ctx = Arc::new(c);
    }
    let id = reborn_core::ids::random_name_id();
    let control = TransferControl::new();
    let observer = Arc::new(RunObserver::default());
    app.transfers.lock().await.insert(
        id.clone(),
        Transfer {
            id: id.clone(),
            link: link.clone(),
            control: control.clone(),
            observer: Arc::clone(&observer),
            state: TState::Running,
            error: None,
            nzb_path: None,
            warnings: vec![],
            started_at: reborn_core::now_unix(),
        },
    );
    let app2 = Arc::clone(app.inner());
    let tid = id.clone();
    tauri::async_runtime::spawn(async move {
        let r = ctx.run_link(&link, &control, Some(observer), 5).await;
        let mut map = app2.transfers.lock().await;
        if let Some(t) = map.get_mut(&tid) {
            match r {
                Ok(res) => {
                    t.state = TState::Completed;
                    t.nzb_path = Some(res.nzb_path.display().to_string());
                    t.warnings = res.outcome.warnings.clone();
                }
                Err(e) if t.control.is_cancelled() => {
                    t.state = TState::Cancelled;
                    t.error = Some(err(e));
                }
                Err(e) => {
                    t.state = TState::Failed;
                    t.error = Some(err(e));
                }
            }
        }
    });
    Ok(id)
}

#[tauri::command]
async fn list_transfers(app: State<'_, Arc<App>>) -> Res<Vec<TransferView>> {
    let map = app.transfers.lock().await;
    let mut v: Vec<TransferView> = map
        .values()
        .map(|t| TransferView {
            id: t.id.clone(),
            link: t.link.clone(),
            files: t.observer.files.lock().unwrap().clone(),
            state: match t.state {
                TState::Running if t.observer.queued.load(std::sync::atomic::Ordering::Relaxed) => {
                    TState::Queued
                }
                TState::Running if t.control.is_paused() => TState::Paused,
                ref s => s.clone(),
            },
            error: t.error.clone(),
            nzb_path: t.nzb_path.clone(),
            warnings: t.warnings.clone(),
            progress: t.observer.totals(),
            started_at: t.started_at,
        })
        .collect();
    v.sort_by_key(|t| -t.started_at);
    Ok(v)
}

#[tauri::command]
async fn control_transfer(app: State<'_, Arc<App>>, id: String, action: String) -> Res<()> {
    let map = app.transfers.lock().await;
    let t = map.get(&id).ok_or("unknown transfer")?;
    match action.as_str() {
        "pause" => t.control.pause(),
        "resume" => t.control.resume(),
        "cancel" => t.control.cancel(),
        _ => return Err("unknown action".into()),
    }
    Ok(())
}

#[derive(Serialize)]
struct NzbEntry {
    name: String,
    path: String,
    size: u64,
    modified: i64,
    has_manifest: bool,
}

#[tauri::command]
async fn list_nzbs(app: State<'_, Arc<App>>) -> Res<Vec<NzbEntry>> {
    let dir = app.ctx.read().await.output_dir();
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("nzb") {
                continue;
            }
            let md = e.metadata().map_err(err)?;
            let manifest = p.with_extension("manifest.json");
            out.push(NzbEntry {
                name: p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string(),
                path: p.display().to_string(),
                size: md.len(),
                modified: md
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0),
                has_manifest: manifest.exists(),
            });
        }
    }
    out.sort_by_key(|e| -e.modified);
    Ok(out)
}

#[tauri::command]
async fn output_dir(app: State<'_, Arc<App>>) -> Res<String> {
    Ok(app.ctx.read().await.output_dir().display().to_string())
}

#[tauri::command]
async fn set_manual_pause(app: State<'_, Arc<App>>, paused: bool) -> Res<()> {
    let ctx = app.ctx.read().await.clone();
    let mut s = ctx.scheduler.lock().await;
    s.set_manual_pause(paused);
    if !paused {
        s.skip_break();
    }
    s.save(&ctx.paths.counters_file()).map_err(err)
}

#[tauri::command]
async fn coordinator_join(
    app: State<'_, Arc<App>>,
    url: String,
    token: String,
    name: String,
    consent: bool,
) -> Res<String> {
    let mut ctx = WorkerContext::open(
        app.paths.clone(),
        app.ctx.read().await.config.clone(),
        app.secrets.clone(),
    )
    .map_err(err)?;
    let id = coordinated::join(&mut ctx, &url, &Secret::new(token), &name, consent)
        .await
        .map_err(err)?;
    app.reload(ctx.config.clone()).await?;
    Ok(id)
}

#[tauri::command]
async fn coordinator_leave(app: State<'_, Arc<App>>) -> Res<()> {
    if let Some(t) = app.worker_stop.lock().await.take() {
        t.cancel();
    }
    let mut ctx = WorkerContext::open(
        app.paths.clone(),
        app.ctx.read().await.config.clone(),
        app.secrets.clone(),
    )
    .map_err(err)?;
    coordinated::leave(&mut ctx).map_err(err)?;
    app.reload(ctx.config.clone()).await
}

#[tauri::command]
async fn worker_start(app: State<'_, Arc<App>>) -> Res<()> {
    let mut guard = app.worker_stop.lock().await;
    if guard.is_some() {
        return Ok(());
    }
    let ctx = app.ctx.read().await.clone();
    let client = Arc::new(coordinated::client_for(&ctx).map_err(err)?);
    let stop = CancellationToken::new();
    *guard = Some(stop.clone());
    *app.worker_error.lock().await = None;
    let obs = Arc::clone(&app.worker_observer);
    let werr = Arc::clone(&app.worker_error);
    let app2 = Arc::clone(app.inner());
    tauri::async_runtime::spawn(async move {
        let r = coordinated::run_loop(ctx, client, stop, Default::default(), Some(obs)).await;
        if let Err(e) = r {
            *werr.lock().await = Some(err(e));
        }
        *app2.worker_stop.lock().await = None;
    });
    Ok(())
}

#[tauri::command]
async fn worker_stop(app: State<'_, Arc<App>>) -> Res<()> {
    if let Some(t) = app.worker_stop.lock().await.take() {
        t.cancel();
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("REBORN_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .try_init();
    let state = match App::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot start: {e}");
            std::process::exit(1);
        }
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .manage(Arc::new(state))
        .setup(|app| {
            let show = MenuItem::with_id(app, "show", "Mostrar / Show", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Salir / Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            let mut tray = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("reborn")
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps the worker running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .invoke_handler(tauri::generate_handler![
            overview,
            network_community,
            get_config,
            save_config,
            set_secret,
            check_alldebrid,
            check_usenet,
            start_transfer,
            list_transfers,
            control_transfer,
            list_nzbs,
            output_dir,
            set_manual_pause,
            coordinator_join,
            coordinator_leave,
            worker_start,
            worker_stop
        ])
        .run(tauri::generate_context!())
        .expect("error while running reborn");
}
