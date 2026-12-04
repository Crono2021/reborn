//! Desktop shell: exposes the worker runtime to the UI as Tauri commands.
//!
//! The app only collaborates with a coordinator: the user configures where
//! content comes from (AllDebrid or a Usenet account), where it is published
//! (a Usenet account) and an uploader token; the worker then runs on its own.
//!
//! Security notes:
//! * Secrets flow UI → backend only (when the user types them). No command
//!   returns a secret; the UI only learns whether one is configured.
//! * The coordinator cannot reach this process except through the worker's
//!   own pull loop (no inbound ports, no remote commands).
//! * Capabilities restrict the webview to these commands.

mod media_renamer;

use reborn_core::Secret;
use reborn_transfer::ProgressSnapshot;
use reborn_worker::config::{Paths, SourceKind};
use reborn_worker::runner::{self, RunObserver};
use reborn_worker::secrets::{LayeredStore, SecretStore, names};
use reborn_worker::{WorkerConfig, WorkerContext, coordinated};
use serde::Serialize;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, State, WindowEvent};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

type Res<T> = Result<T, String>;

/// Coordinator offered by default in the setup (set at build time with
/// `REBORN_DEFAULT_COORDINATOR`); the user can change it under "Advanced".
const DEFAULT_COORDINATOR: Option<&str> = option_env!("REBORN_DEFAULT_COORDINATOR");

pub struct App {
    paths: Paths,
    secrets: Arc<LayeredStore>,
    ctx: RwLock<Arc<WorkerContext>>,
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

    /// What is configured, from the config and the secret store.
    fn readiness(&self, ctx: &WorkerContext) -> Res<Readiness> {
        let has = |name: &str| -> Res<bool> { Ok(ctx.secrets.get(name).map_err(err)?.is_some()) };
        let profile_ready = |p: Option<&reborn_worker::UsenetProfile>| -> Res<bool> {
            Ok(match p {
                Some(p) => p.username.is_none() || has(&names::usenet_password(&p.name))?,
                None => false,
            })
        };
        let alldebrid = has(names::ALLDEBRID_API_KEY)?;
        let destination = profile_ready(ctx.config.active_profile())?;
        let source_usenet = profile_ready(ctx.config.source_profile())?;
        let source = match ctx.config.source {
            Some(SourceKind::Alldebrid) => alldebrid,
            Some(SourceKind::Usenet) => source_usenet,
            None => alldebrid || source_usenet,
        };
        let joined = ctx.config.coordinator.enabled
            && ctx.config.coordinator.worker_id.is_some()
            && has(names::COORDINATOR_TOKEN)?;
        Ok(Readiness {
            alldebrid,
            source,
            destination,
            joined,
        })
    }

    /// Starts the coordinator pull loop if it is not running.
    async fn start_worker(self: &Arc<Self>) -> Res<()> {
        let mut guard = self.worker_stop.lock().await;
        if guard.is_some() {
            return Ok(());
        }
        let ctx = self.ctx.read().await.clone();
        let client = Arc::new(coordinated::client_for(&ctx).map_err(err)?);
        let stop = CancellationToken::new();
        *guard = Some(stop.clone());
        *self.worker_error.lock().await = None;
        let obs = Arc::clone(&self.worker_observer);
        let werr = Arc::clone(&self.worker_error);
        let app = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let r = coordinated::run_loop(ctx, client, stop, Default::default(), Some(obs)).await;
            if let Err(e) = r {
                *werr.lock().await = Some(err(e));
            }
            *app.worker_stop.lock().await = None;
        });
        Ok(())
    }

    async fn stop_worker(&self) {
        if let Some(t) = self.worker_stop.lock().await.take() {
            t.cancel();
        }
    }

    /// Restarts the loop so it uses a new configuration (accounts changed).
    async fn restart_worker(self: &Arc<Self>) -> Res<()> {
        let was_running = self.worker_stop.lock().await.is_some();
        self.stop_worker().await;
        let ctx = self.ctx.read().await.clone();
        let ready = self.readiness(&ctx)?;
        if was_running || ready.complete() {
            // give the old loop a moment to release its connections
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            self.start_worker().await?;
        }
        Ok(())
    }

    async fn set_paused(&self, paused: bool) -> Res<()> {
        let ctx = self.ctx.read().await.clone();
        let mut s = ctx.scheduler.lock().await;
        s.set_manual_pause(paused);
        if !paused {
            s.skip_break();
        }
        s.save(&ctx.paths.counters_file()).map_err(err)
    }
}

struct Readiness {
    alldebrid: bool,
    source: bool,
    destination: bool,
    joined: bool,
}

impl Readiness {
    fn complete(&self) -> bool {
        self.source && self.destination && self.joined
    }
}

#[derive(Serialize)]
struct Overview {
    alldebrid_configured: bool,
    source: Option<SourceKind>,
    source_configured: bool,
    destination_configured: bool,
    coordinator_joined: bool,
    keyring_available: bool,
    coordinator_url: Option<String>,
    default_coordinator_url: Option<&'static str>,
    worker_running: bool,
    worker_error: Option<String>,
    worker_job: Option<ProgressSnapshot>,
    /// Name of the file being transferred (local only, never sent).
    current_file: Option<String>,
    availability: serde_json::Value,
    usage: serde_json::Value,
    language: String,
    setup_complete: bool,
    /// Bytes ever moved by this process (the UI derives speeds from deltas).
    bytes_down_total: u64,
    bytes_up_total: u64,
    connections_open: u64,
    connections_max: usize,
    status: reborn_worker::status::StatusSnapshot,
    app_version: &'static str,
    update_available: Option<String>,
    /// Usenet accounts with what each is used for.
    usenet_accounts: Vec<AccountView>,
    /// Download account uploads are checked on (`None`: no check).
    upload_check: Option<String>,
}

#[derive(Serialize)]
struct AccountView {
    name: String,
    host: String,
    role: Option<reborn_worker::config::UsenetRole>,
    /// Connections the app opens on it.
    connections: usize,
    /// Password stored (or not needed).
    ready: bool,
}

/// How often the AllDebrid premium expiry is re-checked.
const PREMIUM_REFRESH_SECS: i64 = 6 * 3600;

#[tauri::command]
async fn overview(app: State<'_, Arc<App>>) -> Res<Overview> {
    let ctx = app.ctx.read().await.clone();
    let ready = app.readiness(&ctx)?;
    let avail = ctx.availability().await;
    let usage = serde_json::to_value(&ctx.scheduler.lock().await.counters).map_err(err)?;
    let running = app.worker_stop.lock().await.is_some();
    let observer = app.worker_observer.lock().await.clone();
    let job = observer.as_ref().map(|o| o.totals());
    let current_file = observer
        .as_ref()
        .and_then(|o| o.files.lock().unwrap().first().map(|(n, _)| n.clone()));
    let status = ctx.status.snapshot();
    // Refresh the premium expiry in the background, at most every 6 h.
    let stale = status
        .premium_checked_at
        .is_none_or(|t| reborn_core::now_unix() - t > PREMIUM_REFRESH_SECS);
    if ready.alldebrid && ctx.config.accepts_hoster_links() && stale {
        // mark as checked now so concurrent polls do not start more checks
        ctx.status
            .set_premium(status.premium.unwrap_or(false), status.premium_until);
        let c = Arc::clone(&ctx);
        tauri::async_runtime::spawn(async move {
            if let Ok(a) = runner::check_alldebrid(&c).await {
                c.status.set_premium(a.is_premium, a.premium_until);
            }
        });
    }
    Ok(Overview {
        alldebrid_configured: ready.alldebrid,
        source: ctx.config.source,
        source_configured: ready.source,
        destination_configured: ready.destination,
        coordinator_joined: ready.joined,
        keyring_available: app.secrets.keyring_available(),
        coordinator_url: ctx.config.coordinator.url.clone(),
        default_coordinator_url: DEFAULT_COORDINATOR,
        worker_running: running,
        worker_error: app.worker_error.lock().await.clone(),
        connections_open: job.map_or(0, |j| j.connections_open),
        worker_job: job,
        current_file,
        availability: serde_json::to_value(&avail).map_err(err)?,
        usage,
        language: ctx.config.language.clone(),
        setup_complete: ready.complete(),
        bytes_down_total: ctx.limits.download.total(),
        bytes_up_total: ctx.limits.upload.total(),
        connections_max: ctx
            .config
            .upload_profiles()
            .iter()
            .map(|p| p.connections())
            .sum(),
        usenet_accounts: ctx
            .config
            .usenet_profiles
            .iter()
            .map(|p| AccountView {
                name: p.name.clone(),
                host: p.host.clone(),
                role: ctx.config.role_of(p),
                connections: p.connections(),
                ready: p.username.is_none()
                    || matches!(
                        ctx.secrets.get(&names::usenet_password(&p.name)),
                        Ok(Some(_))
                    ),
            })
            .collect(),
        upload_check: {
            let uploads = ctx.config.upload_profiles();
            let downloads = ctx.config.download_profiles();
            downloads
                .iter()
                .find(|d| !uploads.iter().any(|u| u.same_account(d)))
                .or(downloads.first())
                .map(|d| d.name.clone())
        },
        update_available: reborn_worker::status::update_available(status.network.as_ref()),
        status,
        app_version: reborn_worker::status::APP_VERSION,
    })
}

/// Collaborators, ranking and catalog progress. `None` when not joined to a
/// coordinator or when the coordinator is older. The nick is shared first
/// if the coordinator does not have it yet.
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

/// Saves the configuration. With `restart`, the worker is restarted so it
/// uses new accounts right away (it only reads them when it starts).
#[tauri::command]
async fn save_config(
    app: State<'_, Arc<App>>,
    config: WorkerConfig,
    restart: Option<bool>,
) -> Res<()> {
    config.validate().map_err(err)?;
    app.reload(config).await?;
    if restart.unwrap_or(false) {
        app.restart_worker().await?;
    }
    Ok(())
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

/// Checks a Usenet account: the one named `profile`, or the main one of
/// `role`: "destination" (default) or "source".
#[tauri::command]
async fn check_usenet(
    app: State<'_, Arc<App>>,
    role: Option<String>,
    profile: Option<String>,
) -> Res<reborn_nntp::ConnectionCheck> {
    let ctx = app.ctx.read().await.clone();
    let profile = match (profile.as_deref(), role.as_deref()) {
        (Some(name), _) => ctx
            .config
            .usenet_profiles
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| format!("unknown Usenet profile '{name}'"))?,
        (None, Some("source")) => ctx.source_profile().map_err(err)?,
        (None, _) => ctx.profile().map_err(err)?,
    };
    runner::check_usenet_profile(&ctx, profile)
        .await
        .map_err(err)
}

#[tauri::command]
async fn set_manual_pause(app: State<'_, Arc<App>>, paused: bool) -> Res<()> {
    app.set_paused(paused).await
}

/// Joins the coordinator with an uploader token and starts working.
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
    app.restart_worker().await?;
    Ok(id)
}

#[tauri::command]
async fn coordinator_leave(app: State<'_, Arc<App>>) -> Res<()> {
    app.stop_worker().await;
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
    app.start_worker().await
}

#[tauri::command]
async fn worker_stop(app: State<'_, Arc<App>>) -> Res<()> {
    app.stop_worker().await;
    Ok(())
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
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
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("cannot start: {e}");
            std::process::exit(1);
        }
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_window(app)
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(Arc::clone(&state))
        .manage(media_renamer::commands::RenamerState::new(
            Arc::clone(&state.secrets),
            state.paths.data_dir.join("renamer-history.jsonl"),
        ))
        .setup(move |app| {
            // the renamer's bundled libmediainfo (absent in dev builds)
            if let Ok(dir) = app.path().resource_dir() {
                media_renamer::mediainfo::ffi::set_bundled_dir(dir.join("mediainfo"));
            }
            let english = tauri::async_runtime::block_on(state.ctx.read())
                .config
                .language
                == "en";
            let label = |es: &'static str, en: &'static str| if english { en } else { es };
            let show = MenuItem::with_id(
                app,
                "show",
                label("Abrir reborn", "Open reborn"),
                true,
                None::<&str>,
            )?;
            let pause =
                MenuItem::with_id(app, "pause", label("Pausar", "Pause"), true, None::<&str>)?;
            let resume = MenuItem::with_id(
                app,
                "resume",
                label("Reanudar", "Resume"),
                true,
                None::<&str>,
            )?;
            let quit = MenuItem::with_id(app, "quit", label("Salir", "Quit"), true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &pause, &resume, &quit])?;
            let tray_state = Arc::clone(&state);
            let mut tray = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("reborn")
                .on_menu_event(move |app, e| match e.id.as_ref() {
                    "show" => show_window(app),
                    "pause" | "resume" => {
                        let paused = e.id.as_ref() == "pause";
                        let s = Arc::clone(&tray_state);
                        tauri::async_runtime::spawn(async move {
                            let _ = s.set_paused(paused).await;
                        });
                    }
                    "quit" => app.exit(0),
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            // Everything configured: start working right away.
            let s = Arc::clone(&state);
            tauri::async_runtime::spawn(async move {
                let ctx = s.ctx.read().await.clone();
                if s.readiness(&ctx).is_ok_and(|r| r.complete())
                    && let Err(e) = s.start_worker().await
                {
                    tracing::warn!(error = %e, "worker did not start");
                }
            });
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
            set_manual_pause,
            coordinator_join,
            coordinator_leave,
            worker_start,
            worker_stop,
            media_renamer::commands::mr_state,
            media_renamer::commands::mr_scan,
            media_renamer::commands::mr_clear,
            media_renamer::commands::mr_remove,
            media_renamer::commands::mr_identify,
            media_renamer::commands::mr_search,
            media_renamer::commands::mr_choose,
            media_renamer::commands::mr_set_episode,
            media_renamer::commands::mr_set_kind,
            media_renamer::commands::mr_set_options,
            media_renamer::commands::mr_rename,
            media_renamer::commands::mr_undo,
            media_renamer::commands::mr_history,
            media_renamer::commands::mr_set_key
        ])
        .run(tauri::generate_context!())
        .expect("error while running reborn");
}
