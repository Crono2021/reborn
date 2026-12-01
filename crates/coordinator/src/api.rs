//! HTTP API (Axum). Worker endpoints use Bearer tokens; admin endpoints use
//! a session cookie plus a CSRF header for every state-changing request.

use crate::store::{ExternalNzbBatch, Store, StoreError};
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use reborn_protocol as proto;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SESSION_COOKIE: &str = "reborn_session";
pub const SESSION_TTL: i64 = 12 * 3600;
/// How long a computed community view is reused for every requester: the
/// coordinator does the work at most once per period, whatever the number
/// of collaborators looking at it.
pub const COMMUNITY_CACHE: Duration = Duration::from_secs(15);

pub struct AppConfig {
    pub nzb_dir: PathBuf,
    /// SHA-256 of `salt || password`, salt random per process.
    pub admin_password_hash: [u8; 32],
    pub admin_salt: [u8; 16],
    /// Add `Secure` to cookies (enable when served over HTTPS).
    pub secure_cookies: bool,
    /// Honour `X-Forwarded-For` (only behind a trusted reverse proxy).
    pub trust_proxy: bool,
    pub offline_after_secs: i64,
    pub recommended: proto::RecommendedLimits,
    /// Telegram bot API endpoint for NZB backups (configured in the panel).
    pub telegram: crate::telegram::TelegramEndpoint,
}

pub struct AppState {
    pub store: Store,
    pub cfg: AppConfig,
    pub indexers: Vec<reborn_indexers::NewznabClient>,
    /// Last search results by (indexer, guid): the NZB URL (with API key)
    /// stays server-side.
    candidates: Mutex<HashMap<(String, String), reborn_indexers::Candidate>>,
    limiter: RateLimiter,
    login_failures: RateLimiter,
    /// Failed logins from all addresses (defence against IP rotation).
    login_failures_global: Mutex<(Instant, u32)>,
    complete_slots: Arc<tokio::sync::Semaphore>,
    pub(crate) telegram: Option<Arc<crate::telegram::TelegramClient>>,
    /// Last community view and when it was computed (see [`COMMUNITY_CACHE`]).
    community: tokio::sync::Mutex<Option<(Instant, Arc<crate::store::CommunitySnapshot>)>>,
}

pub type Shared = Arc<AppState>;

pub fn now() -> i64 {
    reborn_core::now_unix()
}

/// Fixed-window per-key counter.
struct RateLimiter {
    window: Duration,
    max: u32,
    map: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

impl RateLimiter {
    fn new(window: Duration, max: u32) -> Self {
        Self {
            window,
            max,
            map: Mutex::new(HashMap::new()),
        }
    }
    /// Counts a hit; returns false when over the limit.
    fn hit(&self, ip: IpAddr) -> bool {
        let mut m = self.map.lock().unwrap();
        if m.len() > 100_000 {
            let w = self.window;
            m.retain(|_, (t, _)| t.elapsed() < w);
        }
        let e = m.entry(ip).or_insert((Instant::now(), 0));
        if e.0.elapsed() >= self.window {
            *e = (Instant::now(), 0);
        }
        e.1 += 1;
        e.1 <= self.max
    }
    fn exceeded(&self, ip: IpAddr) -> bool {
        let m = self.map.lock().unwrap();
        m.get(&ip)
            .is_some_and(|(t, n)| t.elapsed() < self.window && *n >= self.max)
    }
}

pub fn hash_password(salt: &[u8; 16], pw: &str) -> [u8; 32] {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(salt);
    h.update(pw.as_bytes());
    h.finalize().into()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ───────────── errors ─────────────

pub struct ApiError(StatusCode, &'static str, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(proto::ApiErrorBody {
                error: self.2,
                code: self.1.into(),
            }),
        )
            .into_response()
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound => {
                ApiError(StatusCode::NOT_FOUND, "not_found", "not found".into())
            }
            StoreError::Unauthorized => ApiError(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "unauthorized".into(),
            ),
            StoreError::LeaseInvalid => ApiError(
                StatusCode::CONFLICT,
                "lease_invalid",
                "assignment is no longer valid; stop posting".into(),
            ),
            StoreError::Invalid(m) => ApiError(StatusCode::BAD_REQUEST, "invalid", m),
            other => {
                tracing::error!(error = %other, "internal error");
                ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "internal error".into(),
                )
            }
        }
    }
}

type ApiResult<T> = Result<T, ApiError>;

fn bad(m: &str) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, "invalid", m.into())
}

// ───────────── middleware ─────────────

fn client_ip(st: &AppState, headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    if st.cfg.trust_proxy
        && let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            // rightmost entry = address seen by our own reverse proxy;
            // leftmost entries are client-controlled
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| v.trim().parse().ok())
    {
        return ip;
    }
    peer.ip()
}

async fn rate_limit(
    State(st): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let ip = client_ip(&st, req.headers(), peer);
    if !st.limiter.hit(ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "30")],
            "too many requests",
        )
            .into_response();
    }
    next.run(req).await
}

async fn security_headers(req: Request<Body>, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "content-security-policy",
        HeaderValue::from_static("default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// Authenticated worker id, inserted by [`worker_guard`].
#[derive(Clone)]
pub struct WorkerId(pub String);

/// Authenticates worker requests *before* their body is read, so
/// unauthenticated clients cannot make the server buffer large bodies.
/// Result submissions (large NZBs) are additionally limited in concurrency.
async fn worker_guard(State(st): State<Shared>, mut req: Request<Body>, next: Next) -> Response {
    // Reading the community view or sharing a nick is not activity: an app
    // left open on Home must not keep an idle computer "online" (D31).
    let path = req.uri().path();
    let activity = !(path.ends_with("/community") || path.ends_with("/profile"));
    let id = match worker_auth(&st, req.headers(), activity).await {
        Ok(id) => id,
        Err(e) => return e.into_response(),
    };
    let _permit = if req.uri().path().ends_with("/complete") {
        match Arc::clone(&st.complete_slots).try_acquire_owned() {
            Ok(p) => Some(p),
            Err(_) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::RETRY_AFTER, "10")],
                    "busy",
                )
                    .into_response();
            }
        }
    } else {
        None
    };
    req.extensions_mut().insert(WorkerId(id));
    next.run(req).await
}

async fn worker_auth(st: &Shared, headers: &HeaderMap, activity: bool) -> ApiResult<String> {
    let token = bearer(headers).ok_or(StoreError::Unauthorized)?.to_string();
    if token.len() > 200 {
        return Err(StoreError::Unauthorized.into());
    }
    let n = activity.then(now);
    Ok(st
        .store
        .run(move |s| s.authenticate_worker_touch(&token, n))
        .await?)
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| {
            let (k, v) = kv.trim().split_once('=')?;
            (k == name).then(|| v.to_string())
        })
}

async fn admin_guard(State(st): State<Shared>, req: Request<Body>, next: Next) -> Response {
    let Some(token) = cookie(req.headers(), SESSION_COOKIE) else {
        return ApiError::from(StoreError::Unauthorized).into_response();
    };
    let n = now();
    let csrf = match st.store.run(move |s| s.session_csrf(&token, n)).await {
        Ok(c) => c,
        Err(e) => return ApiError::from(e).into_response(),
    };
    if req.method() != Method::GET && req.method() != Method::HEAD {
        let sent = req
            .headers()
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !ct_eq(sent.as_bytes(), csrf.as_bytes()) {
            return ApiError(
                StatusCode::FORBIDDEN,
                "csrf",
                "missing or invalid CSRF token".into(),
            )
            .into_response();
        }
    }
    next.run(req).await
}

// ───────────── worker endpoints ─────────────

async fn register(
    State(st): State<Shared>,
    Json(r): Json<proto::RegisterRequest>,
) -> ApiResult<Json<proto::RegisterResponse>> {
    if r.protocol_version != proto::PROTOCOL_VERSION {
        return Err(bad("unsupported protocol version"));
    }
    if r.enrollment_token.len() > 200 || r.worker_name.trim().is_empty() {
        return Err(bad("invalid registration"));
    }
    let n = now();
    let (id, token) = st
        .store
        .run(move |s| {
            s.register_worker(
                &r.enrollment_token,
                &r.worker_name,
                &r.platform,
                &r.app_version,
                n,
            )
        })
        .await?;
    Ok(Json(proto::RegisterResponse {
        worker_id: id,
        worker_token: token,
    }))
}

async fn worker_status(
    State(st): State<Shared>,
    Extension(WorkerId(id)): Extension<WorkerId>,
    Json(r): Json<proto::StatusRequest>,
) -> ApiResult<StatusCode> {
    let n = now();
    st.store
        .run(move |s| s.set_worker_status(&id, r.status.as_str(), r.detail.as_deref(), n))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn claim(
    State(st): State<Shared>,
    Extension(WorkerId(id)): Extension<WorkerId>,
    Json(r): Json<proto::ClaimRequest>,
) -> ApiResult<Json<proto::ClaimResponse>> {
    if r.protocol_version != proto::PROTOCOL_VERSION {
        return Err(bad("unsupported protocol version"));
    }
    let n = now();
    let supports_nzb_source = r.supports_nzb_source;
    let a = st
        .store
        .run(move |s| s.claim_with_nzb_source(&id, n, supports_nzb_source))
        .await?;
    Ok(Json(proto::ClaimResponse {
        retry_after_secs: if a.is_some() { 0 } else { 60 },
        assignment: a.map(|c| c.assignment),
        recommended_limits: st.cfg.recommended.clone(),
    }))
}

async fn heartbeat(
    State(st): State<Shared>,
    Extension(WorkerId(id)): Extension<WorkerId>,
    Json(r): Json<proto::HeartbeatRequest>,
) -> ApiResult<Json<proto::HeartbeatResponse>> {
    let n = now();
    let res = st
        .store
        .run(move |s| {
            // A paused queue stops new assignments; running jobs may finish.
            let sid = r.resolved.as_ref().and_then(|x| x.source_id.clone());
            // Display title: the main (largest) file of the link.
            let title = r
                .resolved
                .as_ref()
                .and_then(|x| x.files.iter().max_by_key(|f| f.size.unwrap_or(0)))
                .map(|f| f.name.clone());
            s.heartbeat_titled(
                &id,
                &r.assignment_id,
                &r.lease_token,
                &r.progress,
                sid.as_deref(),
                title.as_deref(),
                n,
            )
        })
        .await;
    match res {
        Ok((exp, stop)) => Ok(Json(proto::HeartbeatResponse {
            lease_expires_at: exp,
            stop,
        })),
        Err(StoreError::LeaseInvalid) => Ok(Json(proto::HeartbeatResponse {
            lease_expires_at: 0,
            stop: Some(proto::StopReason::LeaseLost),
        })),
        Err(e) => Err(e.into()),
    }
}

async fn complete(
    State(st): State<Shared>,
    Extension(WorkerId(id)): Extension<WorkerId>,
    Json(r): Json<proto::CompleteRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    if r.nzb_xml.len() > proto::MAX_NZB_BYTES {
        return Err(bad("NZB too large"));
    }
    let n = now();
    let dir = st.cfg.nzb_dir.clone();
    let backup = (
        r.files
            .iter()
            .map(|f| crate::telegram::BackupFile {
                name: f.original_name.clone(),
                size: f.size,
                sha256: f.sha256.to_ascii_lowercase(),
            })
            .collect::<Vec<_>>(),
        r.nzb_xml.clone().into_bytes(),
    );
    let (nzb_id, newly) = st
        .store
        .run(move |s| s.complete_once(&id, &r, &dir, n))
        .await?;
    if newly {
        spawn_telegram_backup(&st, nzb_id.clone(), backup.0, backup.1, n);
    }
    Ok(Json(serde_json::json!({ "nzb_id": nzb_id })))
}

/// Telegram settings, if both are configured.
pub(crate) fn telegram_config(
    s: &Store,
) -> Result<Option<crate::telegram::TelegramConfig>, StoreError> {
    use crate::telegram::{KEY_CHAT, KEY_TOKEN, TelegramConfig};
    Ok(match (s.setting(KEY_TOKEN)?, s.setting(KEY_CHAT)?) {
        (Some(t), Some(c)) => Some(TelegramConfig {
            bot_token: reborn_core::Secret::new(t),
            chat_id: c,
        }),
        _ => None,
    })
}

/// Sends the NZB to Telegram in the background; failures are only logged
/// and recorded as events (the NZB is safe in the coordinator anyway).
fn spawn_telegram_backup(
    st: &Shared,
    nzb_id: String,
    files: Vec<crate::telegram::BackupFile>,
    xml: Vec<u8>,
    published_at: i64,
) {
    let Some(client) = st.telegram.clone() else {
        return;
    };
    let store = st.store.clone();
    tokio::spawn(async move {
        let cfg = match store.run(telegram_config).await {
            Ok(Some(c)) => c,
            Ok(None) => return,
            Err(e) => {
                tracing::error!(error = %e, "cannot read Telegram settings");
                return;
            }
        };
        let title = files
            .first()
            .map(|f| f.name.clone())
            .unwrap_or_else(|| nzb_id.clone());
        let caption = crate::telegram::caption(&title, &files, published_at);
        let r = client.backup_nzb(&cfg, &title, xml, &caption).await;
        let (kind, detail) = match &r {
            Ok(()) => ("telegram_sent", nzb_id.clone()),
            Err(e) => {
                tracing::warn!(error = %e, nzb = %nzb_id, "Telegram backup failed");
                ("telegram_failed", format!("{nzb_id}: {e}"))
            }
        };
        let _ = store
            .run(move |s| {
                s.log_event(None, kind, Some(&detail), now());
                Ok(())
            })
            .await;
    });
}

async fn network_overview(State(st): State<Shared>) -> ApiResult<Json<proto::NetworkOverview>> {
    let (n, off) = (now(), st.cfg.offline_after_secs);
    let day_start = n - n.rem_euclid(86_400);
    Ok(Json(
        st.store
            .run(move |s| s.network_overview(n, off, day_start))
            .await?,
    ))
}

/// The nick this worker shows to other collaborators (empty = none).
async fn profile(
    State(st): State<Shared>,
    Extension(WorkerId(id)): Extension<WorkerId>,
    Json(r): Json<proto::ProfileRequest>,
) -> ApiResult<StatusCode> {
    st.store
        .run(move |s| s.set_worker_nick(&id, r.nick.as_deref()))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Collaborators, ranking and catalog progress (see
/// [`proto::CommunityOverview`]), computed at most once per
/// [`COMMUNITY_CACHE`] for everyone.
async fn community(
    State(st): State<Shared>,
    Extension(WorkerId(id)): Extension<WorkerId>,
) -> ApiResult<Json<proto::CommunityOverview>> {
    let snapshot = {
        let mut cached = st.community.lock().await;
        match cached.as_ref() {
            Some((at, s)) if at.elapsed() < COMMUNITY_CACHE => Arc::clone(s),
            _ => {
                let (n, off) = (now(), st.cfg.offline_after_secs);
                let s = Arc::new(st.store.run(move |s| s.community(n, off)).await?);
                *cached = Some((Instant::now(), Arc::clone(&s)));
                s
            }
        }
    };
    Ok(Json(snapshot.view(&id)))
}

async fn fail(
    State(st): State<Shared>,
    Extension(WorkerId(id)): Extension<WorkerId>,
    Json(r): Json<proto::FailRequest>,
) -> ApiResult<StatusCode> {
    let n = now();
    st.store.run(move |s| s.fail(&id, &r, n)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ───────────── admin endpoints ─────────────

#[derive(Deserialize)]
struct Login {
    password: String,
}

async fn login(
    State(st): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(l): Json<Login>,
) -> ApiResult<Response> {
    let ip = client_ip(&st, &headers, peer);
    const GLOBAL_WINDOW: Duration = Duration::from_secs(900);
    const GLOBAL_MAX: u32 = 50;
    let global_locked = {
        let mut g = st.login_failures_global.lock().unwrap();
        if g.0.elapsed() >= GLOBAL_WINDOW {
            *g = (Instant::now(), 0);
        }
        g.1 >= GLOBAL_MAX
    };
    if global_locked || st.login_failures.exceeded(ip) {
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "locked",
            "too many failed logins; try again later".into(),
        ));
    }
    let ok = l.password.len() <= 1024
        && ct_eq(
            &hash_password(&st.cfg.admin_salt, &l.password),
            &st.cfg.admin_password_hash,
        );
    if !ok {
        st.login_failures.hit(ip);
        st.login_failures_global.lock().unwrap().1 += 1;
        tokio::time::sleep(Duration::from_millis(500)).await;
        return Err(StoreError::Unauthorized.into());
    }
    let n = now();
    let (token, csrf) = st
        .store
        .run(move |s| s.create_session(SESSION_TTL, n))
        .await?;
    let secure = if st.cfg.secure_cookies {
        "; Secure"
    } else {
        ""
    };
    let c = format!(
        "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_TTL}{secure}"
    );
    let mut r = Json(serde_json::json!({ "csrf": csrf })).into_response();
    r.headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&c).unwrap());
    Ok(r)
}

async fn logout(State(st): State<Shared>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(t) = cookie(&headers, SESSION_COOKIE) {
        st.store.run(move |s| s.delete_session(&t)).await?;
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_static("reborn_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"),
    );
    Ok(r)
}

async fn session(
    State(st): State<Shared>,
    headers: HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    let t = cookie(&headers, SESSION_COOKIE).ok_or(StoreError::Unauthorized)?;
    let n = now();
    let csrf = st.store.run(move |s| s.session_csrf(&t, n)).await?;
    Ok(Json(serde_json::json!({ "csrf": csrf })))
}

#[derive(Deserialize)]
struct JobsQuery {
    state: Option<String>,
    kind: Option<crate::media::Kind>,
    search: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn list_jobs(
    State(st): State<Shared>,
    Query(q): Query<JobsQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let f = crate::store::JobFilter {
        state: q.state.filter(|v| !v.is_empty()),
        search: q.search.filter(|v| !v.is_empty()),
        kind: q.kind,
    };
    let (jobs, total) = st
        .store
        .run(move |s| s.jobs_page(&f, q.limit.unwrap_or(100), q.offset.unwrap_or(0)))
        .await?;
    Ok(Json(serde_json::json!({ "jobs": jobs, "total": total })))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum BulkActionBody {
    Delete,
    Cancel,
    Retry,
    Priority,
}

/// Either `ids`, or `all: true` with the list filter (`state`, `search`, `kind`).
#[derive(Deserialize)]
struct BulkBody {
    action: BulkActionBody,
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    all: bool,
    state: Option<String>,
    search: Option<String>,
    kind: Option<crate::media::Kind>,
    priority: Option<i64>,
}

async fn bulk_jobs(
    State(st): State<Shared>,
    Json(b): Json<BulkBody>,
) -> ApiResult<Json<crate::store::BulkReport>> {
    use crate::store::{BulkAction, JobFilter, JobSelection};
    let action = match b.action {
        BulkActionBody::Delete => BulkAction::Delete,
        BulkActionBody::Cancel => BulkAction::Cancel,
        BulkActionBody::Retry => BulkAction::Retry,
        BulkActionBody::Priority => {
            BulkAction::Priority(b.priority.ok_or_else(|| bad("priority required"))?)
        }
    };
    let selection = match (b.all, b.ids.is_empty()) {
        (true, true) => JobSelection::Filter(JobFilter {
            state: b.state.filter(|v| !v.is_empty()),
            search: b.search.filter(|v| !v.is_empty()),
            kind: b.kind,
        }),
        (false, false) => JobSelection::Ids(b.ids),
        _ => return Err(bad("give either ids or all")),
    };
    let n = now();
    Ok(Json(
        st.store
            .run(move |s| s.bulk_jobs(&selection, action, n))
            .await?,
    ))
}

#[derive(Deserialize)]
struct ImportBody {
    text: String,
    /// Films or series: decides the column format (see `media`).
    kind: crate::media::Kind,
}

async fn import_links(
    State(st): State<Shared>,
    Json(b): Json<ImportBody>,
) -> ApiResult<Json<crate::store::ImportReport>> {
    let n = now();
    Ok(Json(
        st.store
            .run(move |s| s.import_typed(&b.text, b.kind, n))
            .await?,
    ))
}

async fn cancel_job(State(st): State<Shared>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let n = now();
    st.store.run(move |s| s.cancel_job(&id, n)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_job_meta(
    State(st): State<Shared>,
    Path(id): Path<String>,
    Json(m): Json<crate::media::MediaMeta>,
) -> ApiResult<StatusCode> {
    let n = now();
    st.store.run(move |s| s.set_job_meta(&id, m, n)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_catalog_meta(
    State(st): State<Shared>,
    Path(id): Path<i64>,
    Json(m): Json<crate::media::MediaMeta>,
) -> ApiResult<StatusCode> {
    st.store.run(move |s| s.set_catalog_meta(id, m)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_job(State(st): State<Shared>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let n = now();
    st.store.run(move |s| s.delete_job(&id, n)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn retry_job(State(st): State<Shared>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let n = now();
    st.store.run(move |s| s.retry_job(&id, n)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct PriorityBody {
    priority: i64,
}

async fn set_priority(
    State(st): State<Shared>,
    Path(id): Path<String>,
    Json(b): Json<PriorityBody>,
) -> ApiResult<StatusCode> {
    let n = now();
    st.store
        .run(move |s| s.set_priority(&id, b.priority, n))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn pause_queue(State(st): State<Shared>) -> ApiResult<StatusCode> {
    st.store.run(|s| s.set_queue_paused(true)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn resume_queue(State(st): State<Shared>) -> ApiResult<StatusCode> {
    st.store.run(|s| s.set_queue_paused(false)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_workers(State(st): State<Shared>) -> ApiResult<Json<serde_json::Value>> {
    let (n, off) = (now(), st.cfg.offline_after_secs);
    let w = st.store.run(move |s| s.list_workers(n, off)).await?;
    Ok(Json(serde_json::json!({ "workers": w })))
}

async fn revoke_worker(State(st): State<Shared>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let n = now();
    st.store.run(move |s| s.revoke_worker(&id, n)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct EnrollBody {
    label: String,
    #[serde(default = "default_ttl_hours")]
    ttl_hours: i64,
}
fn default_ttl_hours() -> i64 {
    24
}

async fn create_enrollment(
    State(st): State<Shared>,
    Json(b): Json<EnrollBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let n = now();
    let ttl = b.ttl_hours.clamp(1, 24 * 30) * 3600;
    let t = st
        .store
        .run(move |s| s.create_enrollment_token(&b.label, ttl, n))
        .await?;
    Ok(Json(
        serde_json::json!({ "enrollment_token": t, "expires_in_secs": ttl }),
    ))
}

#[derive(Deserialize)]
struct CatalogQuery {
    search: Option<String>,
    confidence: Option<String>,
    kind: Option<crate::media::Kind>,
    limit: Option<i64>,
}

async fn catalog(
    State(st): State<Shared>,
    Query(q): Query<CatalogQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let c = st
        .store
        .run(move |s| {
            s.catalog_in(
                q.search.as_deref(),
                q.confidence.as_deref(),
                q.kind,
                q.limit.unwrap_or(100),
            )
        })
        .await?;
    Ok(Json(serde_json::json!({ "files": c })))
}

async fn download_nzb(State(st): State<Shared>, Path(id): Path<String>) -> ApiResult<Response> {
    if !id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
        || id.len() > 64
    {
        return Err(StoreError::NotFound.into());
    }
    let dir = st.cfg.nzb_dir.clone();
    let name = format!("{id}.nzb");
    let path = st.store.run(move |s| s.nzb_path(&dir, &id)).await?;
    let stored = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::from(StoreError::NotFound))?;
    // Stored compressed (zstd); clients always get plain XML.
    let bytes = tokio::task::spawn_blocking(move || {
        crate::nzb_storage::decode(&stored, proto::MAX_NZB_BYTES)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "storage", e.to_string()))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-nzb".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn import_nzb(State(st): State<Shared>, body: String) -> ApiResult<Json<serde_json::Value>> {
    let n = now();
    let dir = st.cfg.nzb_dir.clone();
    let id = st
        .store
        .run(move |s| s.import_nzb(&body, "manual_import", None, "unverified", &dir, n))
        .await?;
    Ok(Json(serde_json::json!({ "nzb_id": id })))
}

#[derive(Deserialize)]
struct ExternalNzbListQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

async fn external_nzbs(
    State(st): State<Shared>,
    Query(query): Query<ExternalNzbListQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let (jobs, counts) = st
        .store
        .run(move |s| {
            let jobs = s.external_nzb_jobs(
                query.limit.unwrap_or(50).clamp(1, 200),
                query.offset.unwrap_or_default().max(0),
            )?;
            Ok((jobs, s.external_nzb_counts()?))
        })
        .await?;
    Ok(Json(serde_json::json!({ "jobs": jobs, "counts": counts })))
}

async fn enqueue_external_nzbs(
    State(st): State<Shared>,
    Json(body): Json<ExternalNzbBatch>,
) -> ApiResult<Json<serde_json::Value>> {
    let jobs = st
        .store
        .run(move |s| s.enqueue_external_nzbs(&body.items, now()))
        .await?;
    Ok(Json(serde_json::json!({ "jobs": jobs })))
}

async fn external_nzb_job(
    State(st): State<Shared>,
    Path(guid): Path<String>,
) -> ApiResult<Json<crate::store::ExternalNzbJob>> {
    Ok(Json(
        st.store.run(move |s| s.external_nzb_job(&guid)).await?,
    ))
}

async fn retry_external_nzb(
    State(st): State<Shared>,
    Path(guid): Path<String>,
) -> ApiResult<StatusCode> {
    st.store
        .run(move |s| s.retry_external_nzb(&guid, now()))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stats(State(st): State<Shared>) -> ApiResult<Json<crate::store::Stats>> {
    let (n, off) = (now(), st.cfg.offline_after_secs);
    Ok(Json(st.store.run(move |s| s.stats(n, off)).await?))
}

async fn export(State(st): State<Shared>) -> ApiResult<Json<serde_json::Value>> {
    let (jobs, files) = st
        .store
        .run(|s| {
            Ok((
                s.list_jobs(None, None, 1000, 0)?,
                s.catalog(None, None, 1000)?,
            ))
        })
        .await?;
    Ok(Json(serde_json::json!({ "jobs": jobs, "catalog": files })))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
}

async fn search(
    State(st): State<Shared>,
    Query(q): Query<SearchQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let query = q.q.trim().to_string();
    if query.is_empty() || query.len() > 200 {
        return Err(bad("invalid query"));
    }
    // 1. internal catalog
    let qq = query.clone();
    let internal = st
        .store
        .run(move |s| s.catalog(Some(&qq), None, 50))
        .await?;
    // 2. external indexers (optional)
    let (cands, errs) = reborn_indexers::search_all(&st.indexers, &query).await;
    {
        let mut m = st.candidates.lock().unwrap();
        if m.len() > 5000 {
            m.clear();
        }
        for c in &cands {
            m.insert((c.indexer.clone(), c.guid.clone()), c.clone());
        }
    }
    let external: Vec<_> = cands
        .iter()
        .map(|c| serde_json::json!({ "indexer": c.indexer, "guid": c.guid, "title": c.title, "size": c.size,
            "category": c.category, "pub_date": c.pub_date, "match": "unverified" }))
        .collect();
    Ok(Json(serde_json::json!({
        "internal": internal,
        "external": external,
        "errors": errs.iter().map(|e| e.to_string()).collect::<Vec<_>>(),
        "indexers_configured": st.indexers.len(),
    })))
}

#[derive(Deserialize)]
struct ImportCandidate {
    indexer: String,
    guid: String,
}

async fn import_candidate(
    State(st): State<Shared>,
    Json(b): Json<ImportCandidate>,
) -> ApiResult<Json<serde_json::Value>> {
    let cand = st
        .candidates
        .lock()
        .unwrap()
        .get(&(b.indexer.clone(), b.guid.clone()))
        .cloned()
        .ok_or(StoreError::NotFound)?;
    let client = st
        .indexers
        .iter()
        .find(|c| c.cfg.name == b.indexer)
        .ok_or(StoreError::NotFound)?;
    let nzb = client
        .fetch_nzb(&cand)
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, "indexer", e.to_string()))?;
    let xml = nzb.to_xml().map_err(|e| bad(&e.to_string()))?;
    let (n, dir, name) = (now(), st.cfg.nzb_dir.clone(), b.indexer.clone());
    // Name/size similarity is not identity: imported as `probable` for review.
    let id = st
        .store
        .run(move |s| s.import_nzb(&xml, "indexer", Some(&name), "probable", &dir, n))
        .await?;
    Ok(Json(
        serde_json::json!({ "nzb_id": id, "confidence": "probable" }),
    ))
}

#[derive(Deserialize)]
struct Review {
    confirm: bool,
    sha256: Option<String>,
}

async fn review(
    State(st): State<Shared>,
    Path(id): Path<i64>,
    Json(r): Json<Review>,
) -> ApiResult<StatusCode> {
    let n = now();
    st.store
        .run(move |s| s.review_catalog(id, r.confirm, r.sha256.as_deref(), n))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_catalog(State(st): State<Shared>, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    let n = now();
    let removed = st.store.run(move |s| s.delete_catalog(id, n)).await?;
    if let Some(nzb) = removed {
        // Current compressed file, or a plain one stored by older versions.
        for name in [crate::nzb_storage::file_name(&nzb), format!("{nzb}.nzb")] {
            let path = st.cfg.nzb_dir.join(name);
            if let Err(e) = tokio::fs::remove_file(&path).await
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(error = %e, nzb = %nzb, "cannot delete NZB file");
            }
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

const KEY_LATEST_VERSION: &str = "latest_worker_version";

#[derive(serde::Serialize)]
struct SettingsView {
    telegram_chat_id: Option<String>,
    /// Whether a bot token is stored (the token itself is never returned).
    telegram_token_set: bool,
    latest_worker_version: Option<String>,
    /// Whether collaborators see each other on the app's Home (D31).
    community_visible: bool,
}

async fn get_settings(State(st): State<Shared>) -> ApiResult<Json<SettingsView>> {
    use crate::telegram::{KEY_CHAT, KEY_TOKEN};
    Ok(Json(
        st.store
            .run(|s| {
                Ok(SettingsView {
                    telegram_chat_id: s.setting(KEY_CHAT)?,
                    telegram_token_set: s.setting(KEY_TOKEN)?.is_some(),
                    latest_worker_version: s.setting(KEY_LATEST_VERSION)?,
                    community_visible: s.setting(crate::store::KEY_COMMUNITY_HIDDEN)?.as_deref()
                        != Some("1"),
                })
            })
            .await?,
    ))
}

#[derive(Deserialize)]
struct SettingsBody {
    /// Absent = keep; empty = remove.
    telegram_bot_token: Option<String>,
    telegram_chat_id: Option<String>,
    latest_worker_version: Option<String>,
    /// Absent = keep.
    community_visible: Option<bool>,
}

async fn save_settings(
    State(st): State<Shared>,
    Json(b): Json<SettingsBody>,
) -> ApiResult<StatusCode> {
    use crate::telegram::{KEY_CHAT, KEY_TOKEN, valid_bot_token, valid_chat_id};
    let norm = |v: Option<String>| v.map(|v| v.trim().to_string());
    let (token, chat, ver) = (
        norm(b.telegram_bot_token),
        norm(b.telegram_chat_id),
        norm(b.latest_worker_version),
    );
    if let Some(t) = &token
        && !t.is_empty()
        && !valid_bot_token(t)
    {
        return Err(bad("invalid Telegram bot token"));
    }
    if let Some(c) = &chat
        && !c.is_empty()
        && !valid_chat_id(c)
    {
        return Err(bad("invalid Telegram chat id"));
    }
    if let Some(v) = &ver
        && !v.is_empty()
        && proto::parse_version(v).is_none()
    {
        return Err(bad("version must look like 0.1.2"));
    }
    let community = b.community_visible;
    st.store
        .run(move |s| {
            for (k, v) in [
                (KEY_TOKEN, token),
                (KEY_CHAT, chat),
                (KEY_LATEST_VERSION, ver),
            ] {
                if let Some(v) = v {
                    s.set_setting(k, (!v.is_empty()).then_some(v.as_str()))?;
                }
            }
            if let Some(visible) = community {
                s.set_setting(
                    crate::store::KEY_COMMUNITY_HIDDEN,
                    (!visible).then_some("1"),
                )?;
            }
            Ok(())
        })
        .await?;
    // show or hide the community view at once, not after the cache expires
    if community.is_some() {
        *st.community.lock().await = None;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Sends a short test message with the stored Telegram settings.
async fn telegram_test(State(st): State<Shared>) -> ApiResult<StatusCode> {
    let client = st
        .telegram
        .clone()
        .ok_or_else(|| bad("Telegram client unavailable"))?;
    let cfg = st
        .store
        .run(telegram_config)
        .await?
        .ok_or_else(|| bad("configure the bot token and chat id first"))?;
    client
        .send_message(&cfg, "✅ reborn: prueba de respaldo de NZB")
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, "telegram", e.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn index() -> Response {
    crate::admin_ui::index()
}

pub fn router(state: Shared) -> Router {
    let worker = Router::new()
        .route("/status", post(worker_status))
        .route("/claim", post(claim))
        .route("/heartbeat", post(heartbeat))
        .route("/fail", post(fail))
        .route("/overview", get(network_overview))
        .route("/profile", post(profile))
        .route("/community", get(community))
        .route(
            "/complete",
            post(complete).layer(DefaultBodyLimit::max(proto::MAX_NZB_BYTES * 2)),
        )
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            worker_guard,
        ))
        .route("/register", post(register));
    let admin = Router::new()
        .route("/jobs", get(list_jobs))
        .route(
            "/jobs/import",
            post(import_links).layer(DefaultBodyLimit::max(17 * 1024 * 1024)),
        )
        .route("/jobs/bulk", post(bulk_jobs))
        .route("/jobs/{id}", delete(delete_job))
        .route("/jobs/{id}/cancel", post(cancel_job))
        .route("/jobs/{id}/meta", post(set_job_meta))
        .route("/jobs/{id}/retry", post(retry_job))
        .route("/jobs/{id}/priority", post(set_priority))
        .route("/queue/pause", post(pause_queue))
        .route("/queue/resume", post(resume_queue))
        .route("/workers", get(list_workers))
        .route("/workers/{id}/revoke", post(revoke_worker))
        .route("/enrollment-tokens", post(create_enrollment))
        .route("/catalog", get(catalog))
        .route("/nzbs/{id}", get(download_nzb))
        .route(
            "/nzbs/import",
            post(import_nzb).layer(DefaultBodyLimit::max(proto::MAX_NZB_BYTES)),
        )
        .route(
            "/external-nzbs",
            get(external_nzbs).post(enqueue_external_nzbs),
        )
        .route("/external-nzbs/{guid}", get(external_nzb_job))
        .route("/external-nzbs/{guid}/retry", post(retry_external_nzb))
        .route("/stats", get(stats))
        .route("/search", get(search))
        .route("/search/import", post(import_candidate))
        .route("/catalog/{id}", delete(delete_catalog))
        .route("/catalog/{id}/review", post(review))
        .route("/catalog/{id}/meta", post(set_catalog_meta))
        .route("/export", get(export))
        .route("/settings", get(get_settings).post(save_settings))
        .route("/telegram/test", post(telegram_test))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            admin_guard,
        ));
    let auth = Router::new()
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/session", get(session));
    Router::new()
        .route("/healthz", get(healthz))
        .route("/", get(index))
        .nest("/api/v1/worker", worker)
        .nest("/api/v1/admin", admin.merge(auth))
        .fallback(crate::admin_ui::static_or_index)
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            rate_limit,
        ))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

pub fn state(store: Store, cfg: AppConfig) -> Shared {
    state_with_indexers(store, cfg, vec![])
}

pub fn state_with_indexers(
    store: Store,
    cfg: AppConfig,
    indexers: Vec<reborn_indexers::NewznabClient>,
) -> Shared {
    let cfg_telegram = cfg.telegram.clone();
    Arc::new(AppState {
        store,
        cfg,
        indexers,
        candidates: Mutex::new(HashMap::new()),
        limiter: RateLimiter::new(Duration::from_secs(60), 600),
        login_failures: RateLimiter::new(Duration::from_secs(900), 5),
        login_failures_global: Mutex::new((Instant::now(), 0)),
        complete_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        telegram: crate::telegram::TelegramClient::new(cfg_telegram)
            .map_err(|e| tracing::error!(error = %e, "Telegram client unavailable"))
            .ok()
            .map(Arc::new),
        community: tokio::sync::Mutex::new(None),
    })
}
