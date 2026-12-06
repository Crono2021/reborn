//! Mock of the AllDebrid v4 API, following the documented request and
//! response formats (docs.alldebrid.com, checked 2026-11-29). It never
//! talks to AllDebrid; download URLs point at a local [`crate::http_origin`].

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

pub const MOCK_API_KEY: &str = "mock-test-key-not-real";

#[derive(Debug, Clone)]
pub struct MockLink {
    pub filename: String,
    pub size: u64,
    /// URLs returned by successive unlocks (the last one repeats).
    pub download_urls: Vec<String>,
    /// Number of `link/delayed` polls before the link is ready (0 = immediate).
    pub delayed_polls: u32,
    /// Error code returned by infos/unlock for this link.
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MockMagnet {
    pub id: u64,
    pub hash: String,
    pub name: String,
    pub size: u64,
    /// statusCode reported by magnet/status (4 = ready).
    pub status_code: u32,
    /// Documented file tree (`{n,s,l}` files / `{n,e}` folders).
    pub files: Value,
}

#[derive(Default)]
pub struct AdState {
    pub links: Mutex<HashMap<String, MockLink>>,
    pub unlock_counts: Mutex<HashMap<String, usize>>,
    /// `filename` returned by `link/unlock` when it differs from `link/infos`.
    pub unlock_filenames: Mutex<HashMap<String, String>>,
    pub redirectors: Mutex<HashMap<String, Vec<String>>>,
    /// Error code `link/infos` reports for a link that `link/unlock` still
    /// unlocks (AllDebrid's infos check can say `LINK_DOWN` for live links).
    pub infos_errors: Mutex<HashMap<String, String>>,
    infos_gates: Mutex<HashMap<String, InfoGate>>,
    pub magnets: Mutex<HashMap<String, MockMagnet>>,
    delayed: Mutex<HashMap<String, (String, u32)>>,
    pub requests: AtomicU64,
    /// Respond 429 to the next N requests.
    pub force_429: AtomicU32,
    /// Respond with a non-JSON body to the next request.
    pub invalid_json_next: AtomicBool,
    /// Error code to return for every authenticated call (e.g. AUTH_BLOCKED).
    pub account_error: Mutex<Option<String>>,
}

struct InfoGate {
    arrived: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
}

pub struct AllDebridMock {
    pub addr: SocketAddr,
    pub state: Arc<AdState>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for AllDebridMock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl AllDebridMock {
    pub async fn start() -> Self {
        let state = Arc::new(AdState::default());
        let app = Router::new()
            .route("/v4/user", get(user))
            .route("/v4/link/infos", post(infos))
            .route("/v4/link/redirector", post(redirector))
            .route("/v4/link/unlock", post(unlock))
            .route("/v4/link/delayed", post(delayed))
            .route("/v4/magnet/upload", post(magnet_upload))
            .route("/v4.1/magnet/status", post(magnet_status))
            .route("/v4/magnet/files", post(magnet_files))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { addr, state, task }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn add_link(&self, hoster_link: &str, link: MockLink) {
        self.state
            .links
            .lock()
            .unwrap()
            .insert(hoster_link.to_string(), link);
    }

    /// Makes `link/unlock` report a different file name than `link/infos`.
    pub fn set_unlock_filename(&self, hoster_link: &str, name: &str) {
        self.state
            .unlock_filenames
            .lock()
            .unwrap()
            .insert(hoster_link.to_string(), name.to_string());
    }

    /// Makes `link/infos` report `code` for a link that still unlocks.
    pub fn set_infos_error(&self, hoster_link: &str, code: &str) {
        self.state
            .infos_errors
            .lock()
            .unwrap()
            .insert(hoster_link.to_string(), code.to_string());
    }

    /// Blocks the next infos request for this link until the test releases it.
    pub fn block_infos(&self, hoster_link: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (arrived, wait_for_request) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        self.state
            .infos_gates
            .lock()
            .unwrap()
            .insert(hoster_link.to_string(), InfoGate { arrived, resume });
        (wait_for_request, release)
    }

    pub fn add_redirector(&self, link: &str, targets: Vec<String>) {
        self.state
            .redirectors
            .lock()
            .unwrap()
            .insert(link.to_string(), targets);
    }

    pub fn add_magnet(&self, m: MockMagnet) {
        self.state
            .magnets
            .lock()
            .unwrap()
            .insert(m.hash.to_ascii_lowercase(), m);
    }

    pub fn unlock_count(&self, hoster_link: &str) -> usize {
        self.state
            .unlock_counts
            .lock()
            .unwrap()
            .get(hoster_link)
            .copied()
            .unwrap_or(0)
    }
}

fn ok(data: Value) -> Response {
    axum::Json(json!({"status": "success", "data": data})).into_response()
}

fn err(code: &str, message: &str) -> Response {
    axum::Json(json!({"status": "error", "error": {"code": code, "message": message}}))
        .into_response()
}

fn form(body: &Bytes) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn values(f: &[(String, String)], key: &str) -> Vec<String> {
    f.iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .collect()
}

/// Common checks: rate limit / invalid JSON injection and Bearer auth.
fn guard(st: &AdState, headers: &HeaderMap) -> Option<Response> {
    st.requests.fetch_add(1, Ordering::SeqCst);
    if st.force_429.load(Ordering::SeqCst) > 0 {
        st.force_429.fetch_sub(1, Ordering::SeqCst);
        return Some(
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "1")],
                "Too many requests",
            )
                .into_response(),
        );
    }
    if st.invalid_json_next.swap(false, Ordering::SeqCst) {
        return Some((StatusCode::OK, "<html>maintenance</html>").into_response());
    }
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    match auth.strip_prefix("Bearer ") {
        None | Some("") => return Some(err("AUTH_MISSING_APIKEY", "The auth apikey was not sent")),
        Some(k) if k != MOCK_API_KEY => {
            return Some(err("AUTH_BAD_APIKEY", "The auth apikey is invalid"));
        }
        _ => {}
    }
    if let Some(code) = st.account_error.lock().unwrap().clone() {
        return Some(err(&code, "account problem"));
    }
    None
}

async fn user(State(st): State<Arc<AdState>>, headers: HeaderMap) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    ok(json!({"user": {
        "username": "mockuser", "email": "user@example.invalid", "isPremium": true, "isSubscribed": false,
        "isTrial": false, "premiumUntil": "1999999999", "lang": "en", "preferedDomain": "com",
        "fidelityPoints": 0, "limitedHostersQuotas": {}, "notifications": []
    }}))
}

async fn infos(State(st): State<Arc<AdState>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    let f = form(&body);
    let links = values(&f, "link[]");
    if links.is_empty() {
        return err("LINK_IS_MISSING", "No link was sent");
    }
    for link in &links {
        let gate = st.infos_gates.lock().unwrap().remove(link);
        if let Some(gate) = gate {
            let _ = gate.arrived.send(());
            let _ = gate.resume.await;
        }
    }
    let map = st.links.lock().unwrap();
    let infos_errors = st.infos_errors.lock().unwrap();
    let infos: Vec<Value> = links
        .iter()
        .map(|l| match map.get(l) {
            Some(_) if infos_errors.contains_key(l) => {
                json!({"link": l, "error": {"code": infos_errors[l], "message": "error"}})
            }
            Some(m) if m.error.is_none() => {
                json!({"link": l, "filename": m.filename, "size": m.size, "host": "mockhost", "hostDomain": "mockhost.example"})
            }
            Some(m) => json!({"link": l, "error": {"code": m.error.clone().unwrap(), "message": "error"}}),
            None => json!({"link": l, "error": {"code": "LINK_HOST_NOT_SUPPORTED", "message": "This host or link is not supported"}}),
        })
        .collect();
    ok(json!({"infos": infos}))
}

async fn redirector(State(st): State<Arc<AdState>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    let f = form(&body);
    let link = values(&f, "link").pop().unwrap_or_default();
    match st.redirectors.lock().unwrap().get(&link) {
        Some(t) => ok(json!({"links": t})),
        None => err("REDIRECTOR_NOT_SUPPORTED", "Redirector not supported"),
    }
}

async fn unlock(State(st): State<Arc<AdState>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    let f = form(&body);
    let link = values(&f, "link").pop().unwrap_or_default();
    let Some(m) = st.links.lock().unwrap().get(&link).cloned() else {
        return err(
            "LINK_HOST_NOT_SUPPORTED",
            "This host or link is not supported",
        );
    };
    if let Some(e) = &m.error {
        return err(e, "error");
    }
    let mut m = m;
    if let Some(n) = st.unlock_filenames.lock().unwrap().get(&link) {
        m.filename = n.clone();
    }
    let n = {
        let mut c = st.unlock_counts.lock().unwrap();
        let e = c.entry(link.clone()).or_insert(0);
        *e += 1;
        *e - 1
    };
    let url = m
        .download_urls
        .get(n)
        .or_else(|| m.download_urls.last())
        .cloned()
        .unwrap_or_default();
    if m.delayed_polls > 0 {
        let id = format!("{}", 1000 + n);
        st.delayed
            .lock()
            .unwrap()
            .insert(id.clone(), (url, m.delayed_polls));
        return ok(
            json!({"link": "", "host": "mockhost", "filename": m.filename, "paws": false,
            "filesize": m.size, "streams": [], "id": "gen1", "hostDomain": "mockhost.example", "delayed": id.parse::<u64>().unwrap()}),
        );
    }
    ok(
        json!({"link": url, "host": "mockhost", "filename": m.filename, "paws": false, "filesize": m.size,
        "streams": [], "id": "abcdefgh12", "hostDomain": "mockhost.example"}),
    )
}

async fn delayed(State(st): State<Arc<AdState>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    let f = form(&body);
    let id = values(&f, "id").pop().unwrap_or_default();
    let mut d = st.delayed.lock().unwrap();
    match d.get_mut(&id) {
        None => err("DELAYED_INVALID_ID", "This delayed link id is invalid"),
        Some((url, polls)) => {
            if *polls > 1 {
                *polls -= 1;
                ok(json!({"status": 1, "time_left": 45}))
            } else {
                ok(json!({"status": 2, "time_left": 0, "link": url.clone()}))
            }
        }
    }
}

fn magnet_hash(m: &str) -> String {
    let lower = m.to_ascii_lowercase();
    lower
        .split("urn:btih:")
        .nth(1)
        .map(|r| r.split('&').next().unwrap_or("").to_string())
        .unwrap_or(lower)
}

async fn magnet_upload(
    State(st): State<Arc<AdState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    let f = form(&body);
    let mags = values(&f, "magnets[]");
    if mags.is_empty() {
        return err("MAGNET_NO_URI", "No magnet sent");
    }
    let map = st.magnets.lock().unwrap();
    let out: Vec<Value> = mags
        .iter()
        .map(|m| match map.get(&magnet_hash(m)) {
            Some(x) => json!({"magnet": m, "hash": x.hash, "name": x.name, "size": x.size, "ready": x.status_code == 4, "id": x.id}),
            None => json!({"magnet": m, "error": {"code": "MAGNET_INVALID_URI", "message": "Magnet is not valid"}}),
        })
        .collect();
    ok(json!({"magnets": out}))
}

async fn magnet_status(
    State(st): State<Arc<AdState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    let f = form(&body);
    let id: u64 = values(&f, "id")
        .pop()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let map = st.magnets.lock().unwrap();
    match map.values().find(|m| m.id == id) {
        Some(m) => {
            let status = match m.status_code {
                0 => "In Queue",
                1 => "Downloading",
                4 => "Ready",
                _ => "Error",
            };
            ok(
                json!({"magnets": [{"id": m.id, "filename": m.name, "size": m.size, "status": status,
                "statusCode": m.status_code, "downloaded": 0, "uploaded": 0, "seeders": 0,
                "downloadSpeed": 0, "uploadSpeed": 0, "uploadDate": 1557133868, "completionDate": 0}]}),
            )
        }
        None => err("MAGNET_INVALID_ID", "Magnet is not valid"),
    }
}

async fn magnet_files(State(st): State<Arc<AdState>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = guard(&st, &headers) {
        return r;
    }
    let f = form(&body);
    let ids: Vec<u64> = values(&f, "id[]")
        .iter()
        .filter_map(|v| v.parse().ok())
        .collect();
    let map = st.magnets.lock().unwrap();
    let out: Vec<Value> = ids
        .iter()
        .map(|id| match map.values().find(|m| m.id == *id) {
            Some(m) => json!({"id": id.to_string(), "files": m.files}),
            None => json!({"id": id.to_string(), "error": {"code": "MAGNET_INVALID_ID", "message": "Magnet is not valid"}}),
        })
        .collect();
    ok(json!({"magnets": out}))
}
