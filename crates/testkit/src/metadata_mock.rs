//! Mock of the two metadata APIs the desktop media renamer uses: TMDB v3
//! (`/3/...`, `api_key` query parameter or v4 bearer token) and TheTVDB v4
//! (`/v4/login` + bearer token). Response shapes follow the public API
//! references (developer.themoviedb.org, thetvdb.github.io/v4-api); only the
//! fields the renamer reads are filled. It never talks to the real services.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const MOCK_TMDB_KEY: &str = "0123456789abcdef0123456789abcdef";
pub const MOCK_TVDB_KEY: &str = "mock-tvdb-key-not-real";
const TVDB_TOKEN: &str = "mock-tvdb-token";

#[derive(Default)]
pub struct MetaState {
    /// Every request path with its query string, in arrival order.
    pub requests: Mutex<Vec<String>>,
    /// Respond 429 (with `Retry-After: 0`) to the next N requests.
    pub force_429: AtomicU32,
    /// TheTVDB logins seen.
    pub logins: AtomicU32,
    /// Reject the next N TheTVDB data requests with 401 (expired token).
    pub expire_tvdb_token: AtomicU32,
}

pub struct MetadataMock {
    pub addr: SocketAddr,
    pub state: Arc<MetaState>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MetadataMock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl MetadataMock {
    pub async fn start() -> Self {
        let state = Arc::new(MetaState::default());
        let app = Router::new()
            .route("/3/movie/{id}", get(tmdb_movie))
            .route("/3/find/{id}", get(tmdb_find))
            .route("/3/search/movie", get(tmdb_search_movie))
            .route("/3/search/tv", get(tmdb_search_tv))
            .route("/3/tv/{id}", get(tmdb_tv))
            .route("/3/tv/{id}/season/{n}", get(tmdb_season))
            .route("/v4/login", post(tvdb_login))
            .route("/v4/search", get(tvdb_search))
            .route("/v4/search/remoteid/{id}", get(tvdb_remoteid))
            .route("/v4/series/{id}", get(tvdb_series))
            .route("/v4/series/{id}/translations/{lang}", get(tvdb_translation))
            .route(
                "/v4/series/{id}/episodes/default/{lang}",
                get(tvdb_episodes),
            )
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { addr, state, task }
    }

    pub fn tmdb_base(&self) -> String {
        format!("http://{}/3", self.addr)
    }

    pub fn tvdb_base(&self) -> String {
        format!("http://{}/v4", self.addr)
    }

    pub fn requests(&self) -> Vec<String> {
        self.state
            .requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

type Q = Query<HashMap<String, String>>;

fn log(st: &MetaState, path: &str, q: &HashMap<String, String>) {
    let mut keys: Vec<_> = q.iter().filter(|(k, _)| k.as_str() != "api_key").collect();
    keys.sort();
    let qs = keys
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    st.requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(if qs.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{qs}")
        });
}

fn throttle(st: &MetaState) -> Option<Response> {
    st.force_429
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .ok()
        .map(|_| {
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "0")],
                "slow down",
            )
                .into_response()
        })
}

fn tmdb_guard(
    st: &MetaState,
    path: &str,
    q: &HashMap<String, String>,
    h: &HeaderMap,
) -> Option<Response> {
    log(st, path, q);
    if let Some(r) = throttle(st) {
        return Some(r);
    }
    let bearer = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let ok = q.get("api_key").map(String::as_str) == Some(MOCK_TMDB_KEY)
        || bearer.is_some_and(|b| b.starts_with("eyJmock"));
    (!ok).then(|| {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"status_code": 7, "status_message": "Invalid API key"})),
        )
            .into_response()
    })
}

fn tvdb_guard(
    st: &MetaState,
    path: &str,
    q: &HashMap<String, String>,
    h: &HeaderMap,
) -> Option<Response> {
    log(st, path, q);
    if let Some(r) = throttle(st) {
        return Some(r);
    }
    let expired = st
        .expire_tvdb_token
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok();
    let auth = h.get("authorization").and_then(|v| v.to_str().ok());
    (expired || auth != Some(&format!("Bearer {TVDB_TOKEN}"))).then(|| {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"status": "failure", "message": "Unauthorized"})),
        )
            .into_response()
    })
}

fn ok(v: Value) -> Response {
    axum::Json(v).into_response()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({"status_code": 34, "status_message": "not found"})),
    )
        .into_response()
}

// ------------------------------------------------------------------ TMDB --

fn movies() -> Vec<Value> {
    vec![
        json!({"id": 438631, "title": "Dune", "original_title": "Dune", "release_date": "2021-09-15", "overview": "Paul Atreides…", "poster_path": "/d.jpg", "imdb_id": "tt1160419"}),
        json!({"id": 841, "title": "Dune", "original_title": "Dune", "release_date": "1984-12-14", "overview": "", "poster_path": "/d84.jpg", "imdb_id": "tt0087182"}),
        json!({"id": 348, "title": "Alien, el octavo pasajero", "original_title": "Alien", "release_date": "1979-05-25", "overview": "", "poster_path": "/a.jpg", "imdb_id": "tt0078748"}),
        json!({"id": 8077, "title": "Alien³", "original_title": "Alien³", "release_date": "1992-05-22", "overview": "", "poster_path": "/a3.jpg", "imdb_id": "tt0103644"}),
    ]
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Every word of the query starts a word of the title or original title
/// ("Alien" finds "Alien³").
fn matches(query: &str, titles: &[&str]) -> bool {
    let q = words(query);
    !q.is_empty()
        && titles.iter().any(|t| {
            q.iter()
                .all(|w| words(t).iter().any(|tw| tw.starts_with(w.as_str())))
        })
}

fn page(results: Vec<Value>, q: &HashMap<String, String>) -> Response {
    // two results per page, so the client's paging is exercised
    let per = 2usize;
    let total = results.len().div_ceil(per).max(1);
    let p: usize = q
        .get("page")
        .and_then(|p| p.parse().ok())
        .unwrap_or(1)
        .max(1);
    let slice: Vec<Value> = results.into_iter().skip((p - 1) * per).take(per).collect();
    ok(json!({"page": p, "results": slice, "total_pages": total, "total_results": slice.len()}))
}

async fn tmdb_movie(
    State(st): State<Arc<MetaState>>,
    Path(id): Path<String>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tmdb_guard(&st, &format!("/3/movie/{id}"), &q, &h) {
        return r;
    }
    movies()
        .into_iter()
        .find(|m| m["id"].as_u64() == id.parse().ok())
        .map(ok)
        .unwrap_or_else(not_found)
}

async fn tmdb_find(
    State(st): State<Arc<MetaState>>,
    Path(id): Path<String>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tmdb_guard(&st, &format!("/3/find/{id}"), &q, &h) {
        return r;
    }
    let hits: Vec<Value> = movies()
        .into_iter()
        .filter(|m| m["imdb_id"] == id.as_str())
        .collect();
    ok(json!({"movie_results": hits, "tv_results": []}))
}

async fn tmdb_search_movie(
    State(st): State<Arc<MetaState>>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tmdb_guard(&st, "/3/search/movie", &q, &h) {
        return r;
    }
    let query = q.get("query").cloned().unwrap_or_default();
    let hits = movies()
        .into_iter()
        .filter(|m| {
            matches(
                &query,
                &[
                    m["title"].as_str().unwrap_or(""),
                    m["original_title"].as_str().unwrap_or(""),
                ],
            )
        })
        .collect();
    page(hits, &q)
}

fn tmdb_shows() -> Vec<Value> {
    vec![
        json!({"id": 1396, "name": "Breaking Bad", "original_name": "Breaking Bad", "first_air_date": "2008-01-20", "overview": "", "poster_path": "/bb.jpg", "tvdb_id": 81189}),
    ]
}

async fn tmdb_search_tv(State(st): State<Arc<MetaState>>, Query(q): Q, h: HeaderMap) -> Response {
    if let Some(r) = tmdb_guard(&st, "/3/search/tv", &q, &h) {
        return r;
    }
    let query = q.get("query").cloned().unwrap_or_default();
    let hits = tmdb_shows()
        .into_iter()
        .filter(|s| matches(&query, &[s["name"].as_str().unwrap_or("")]))
        .collect();
    page(hits, &q)
}

async fn tmdb_tv(
    State(st): State<Arc<MetaState>>,
    Path(id): Path<String>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tmdb_guard(&st, &format!("/3/tv/{id}"), &q, &h) {
        return r;
    }
    match tmdb_shows()
        .into_iter()
        .find(|s| s["id"].as_u64() == id.parse().ok())
    {
        Some(mut s) => {
            let tvdb = s["tvdb_id"].take();
            s["external_ids"] = json!({"tvdb_id": tvdb, "imdb_id": "tt0903747"});
            ok(s)
        }
        None => not_found(),
    }
}

async fn tmdb_season(
    State(st): State<Arc<MetaState>>,
    Path((id, n)): Path<(String, i32)>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tmdb_guard(&st, &format!("/3/tv/{id}/season/{n}"), &q, &h) {
        return r;
    }
    if id != "1396" || n != 1 {
        return not_found();
    }
    ok(json!({"season_number": 1, "episodes": [
        {"episode_number": 1, "name": "Piloto", "air_date": "2008-01-20"},
        {"episode_number": 2, "name": "El gato está en la bolsa…", "air_date": "2008-01-27"},
    ]}))
}

// --------------------------------------------------------------- TheTVDB --

async fn tvdb_login(
    State(st): State<Arc<MetaState>>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    log(&st, "/v4/login", &HashMap::new());
    if let Some(r) = throttle(&st) {
        return r;
    }
    st.logins.fetch_add(1, Ordering::SeqCst);
    if body.get("apikey").and_then(Value::as_str) != Some(MOCK_TVDB_KEY) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"status": "failure", "message": "InvalidAPIKey"})),
        )
            .into_response();
    }
    ok(json!({"status": "success", "data": {"token": TVDB_TOKEN}}))
}

async fn tvdb_search(State(st): State<Arc<MetaState>>, Query(q): Q, h: HeaderMap) -> Response {
    if let Some(r) = tvdb_guard(&st, "/v4/search", &q, &h) {
        return r;
    }
    let query = q.get("query").cloned().unwrap_or_default();
    let all = vec![
        json!({"tvdb_id": "81189", "name": "Breaking Bad", "year": "2008", "first_air_time": "2008-01-20", "image_url": "https://example.invalid/bb.jpg",
               "translations": {"eng": "Breaking Bad", "spa": "Breaking Bad"}, "overviews": {"spa": "Un profesor de química…"}}),
        json!({"tvdb_id": "273181", "name": "Metástasis (2014)", "year": "2014", "first_air_time": "2014-03-01",
               "translations": {"eng": "Metástasis (2014)"}}),
        json!({"tvdb_id": "121361", "name": "Game of Thrones", "year": "2011", "image_url": "https://example.invalid/got.jpg",
               "translations": {"spa": "Juego de tronos", "eng": "Game of Thrones"}}),
    ];
    let hits: Vec<Value> = all
        .into_iter()
        .filter(|s| matches(&query, &[s["name"].as_str().unwrap_or("")]))
        .collect();
    ok(json!({"status": "success", "data": hits}))
}

async fn tvdb_remoteid(
    State(st): State<Arc<MetaState>>,
    Path(id): Path<String>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tvdb_guard(&st, &format!("/v4/search/remoteid/{id}"), &q, &h) {
        return r;
    }
    let data = if id == "tt0903747" {
        json!([{"series": {"id": 81189, "name": "Breaking Bad", "year": "2008", "firstAired": "2008-01-20", "image": "https://example.invalid/bb.jpg"}}])
    } else {
        json!([])
    };
    ok(json!({"status": "success", "data": data}))
}

async fn tvdb_series(
    State(st): State<Arc<MetaState>>,
    Path(id): Path<String>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tvdb_guard(&st, &format!("/v4/series/{id}"), &q, &h) {
        return r;
    }
    match id.as_str() {
        "81189" => ok(
            json!({"status": "success", "data": {"id": 81189, "name": "Breaking Bad", "year": "2008", "firstAired": "2008-01-20", "image": "x"}}),
        ),
        "121361" => ok(
            json!({"status": "success", "data": {"id": 121361, "name": "Game of Thrones", "year": "2011", "firstAired": "2011-04-17"}}),
        ),
        _ => not_found(),
    }
}

async fn tvdb_translation(
    State(st): State<Arc<MetaState>>,
    Path((id, lang)): Path<(String, String)>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tvdb_guard(&st, &format!("/v4/series/{id}/translations/{lang}"), &q, &h) {
        return r;
    }
    match (id.as_str(), lang.as_str()) {
        ("81189", "spa") => {
            ok(json!({"status": "success", "data": {"name": "Breaking Bad", "language": "spa"}}))
        }
        ("121361", "spa") => {
            ok(json!({"status": "success", "data": {"name": "Juego de tronos", "language": "spa"}}))
        }
        ("121361", "eng") => {
            ok(json!({"status": "success", "data": {"name": "Game of Thrones", "language": "eng"}}))
        }
        _ => not_found(),
    }
}

async fn tvdb_episodes(
    State(st): State<Arc<MetaState>>,
    Path((id, lang)): Path<(String, String)>,
    Query(q): Q,
    h: HeaderMap,
) -> Response {
    if let Some(r) = tvdb_guard(
        &st,
        &format!("/v4/series/{id}/episodes/default/{lang}"),
        &q,
        &h,
    ) {
        return r;
    }
    if id != "81189" {
        return not_found();
    }
    let p: u32 = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(0);
    // Spanish has a gap (1x03 untitled) that English fills; two pages.
    let (eps, next) = match (lang.as_str(), p) {
        ("spa", 0) => (
            json!([
                {"seasonNumber": 1, "number": 1, "name": "Piloto", "aired": "2008-01-20"},
                {"seasonNumber": 1, "number": 2, "name": "El gato está en la bolsa…", "aired": "2008-01-27"},
                {"seasonNumber": 1, "number": 3, "name": "", "aired": "2008-02-10"},
            ]),
            json!("https://example.invalid/next"),
        ),
        ("spa", 1) => (
            json!([{"seasonNumber": 0, "number": 1, "name": "Especial", "aired": "2009-02-17"}]),
            Value::Null,
        ),
        ("eng", 0) => (
            json!([
                {"seasonNumber": 1, "number": 1, "name": "Pilot", "aired": "2008-01-20"},
                {"seasonNumber": 1, "number": 3, "name": "...And the Bag's in the River", "aired": "2008-02-10"},
            ]),
            Value::Null,
        ),
        _ => (json!([]), Value::Null),
    };
    ok(
        json!({"status": "success", "data": {"series": {"id": 81189}, "episodes": eps}, "links": {"prev": null, "self": "x", "next": next}}),
    )
}
