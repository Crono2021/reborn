//! Browser authentication and request origin checks for the web interface.
//!
//! The module deliberately keeps only password digests, random session ids, and
//! CSRF tokens in memory. It trusts the TCP peer address supplied by Axum and
//! never uses forwarded client IP headers for rate limiting.

use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, http};
use reborn_core::Secret;
use reborn_core::ids::{random_bytes, random_token};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

const SESSION_COOKIE: &str = "reborn_web_session";
const SESSION_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const BOOTSTRAP_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_SESSIONS: usize = 1024;
const MAX_FAILURES_PER_IP: usize = 5;
const IP_WINDOW: Duration = Duration::from_secs(60);
const MAX_GLOBAL_FAILURES: usize = 50;
const GLOBAL_WINDOW: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
pub struct AuthState(Arc<Inner>);

struct Inner {
    password_digest: Option<[u8; 32]>,
    password_salt: [u8; 32],
    secure_cookie: bool,
    accepted_hosts: Vec<String>,
    sessions: Mutex<HashMap<String, Session>>,
    failures: Mutex<Failures>,
}

#[derive(Clone)]
struct Session {
    csrf: String,
    authenticated: bool,
    expires: Instant,
}

#[derive(Default)]
struct Failures {
    by_ip: HashMap<IpAddr, VecDeque<Instant>>,
    blocked_until: HashMap<IpAddr, Instant>,
    global: VecDeque<Instant>,
}

impl AuthState {
    /// `accepted_hosts` contains exact host authorities (hostname and optional
    /// port), normalized to lowercase. Include the listener authority and
    /// localhost aliases explicitly; wildcard patterns are not supported.
    pub fn new(
        password: Option<&Secret>,
        require_password: bool,
        secure_cookie: bool,
        accepted_hosts: impl IntoIterator<Item = String>,
    ) -> Result<Self, String> {
        if require_password && password.filter(|p| !p.is_empty()).is_none() {
            return Err(
                "a non-empty web password is required for non-loopback listen addresses".into(),
            );
        }
        let salt: [u8; 32] = random_bytes();
        let password_digest = password
            .filter(|p| !p.is_empty())
            .map(|p| digest(&salt, p.expose().as_bytes()));
        let accepted_hosts = accepted_hosts
            .into_iter()
            .map(|h| h.to_ascii_lowercase())
            .collect();
        Ok(Self(Arc::new(Inner {
            password_digest,
            password_salt: salt,
            secure_cookie,
            accepted_hosts,
            sessions: Mutex::new(HashMap::new()),
            failures: Mutex::new(Failures::default()),
        })))
    }

    pub fn password_required(&self) -> bool {
        self.0.password_digest.is_some()
    }

    fn secure_for(&self, headers: &HeaderMap) -> bool {
        self.0.secure_cookie
            || headers
                .get("x-forwarded-proto")
                .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"))
    }

    fn host_allowed(&self, headers: &HeaderMap) -> bool {
        if headers.get_all(header::HOST).iter().count() != 1 {
            return false;
        }
        let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        self.0.accepted_hosts.iter().any(|allowed| allowed == &host)
    }

    fn origin_allowed(&self, headers: &HeaderMap) -> bool {
        if headers.get_all(header::ORIGIN).iter().count() > 1 {
            return false;
        }
        let Some(origin) = headers.get(header::ORIGIN) else {
            return true;
        };
        let Ok(origin) = origin.to_str() else {
            return false;
        };
        let Some((scheme, authority)) = origin.split_once("://") else {
            return false;
        };
        if !matches!(scheme, "http" | "https") || authority.is_empty() || authority.contains('/') {
            return false;
        }
        if (scheme == "https") != self.secure_for(headers) {
            return false;
        }
        let allowed = self
            .0
            .accepted_hosts
            .iter()
            .any(|h| h == &authority.to_ascii_lowercase());
        let host_matches = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|h| h.eq_ignore_ascii_case(authority));
        allowed && host_matches
    }

    fn find_session(&self, headers: &HeaderMap) -> Option<(String, Session)> {
        let id = cookie_value(headers, SESSION_COOKIE)?;
        let mut sessions = self.0.sessions.lock().ok()?;
        sessions.retain(|_, s| s.expires > Instant::now());
        sessions.get(&id).cloned().map(|s| (id, s))
    }

    fn issue_session(&self, authenticated: bool) -> Result<(String, Session), String> {
        let id = random_token();
        let session = Session {
            csrf: random_token(),
            authenticated,
            expires: Instant::now()
                + if authenticated {
                    SESSION_TTL
                } else {
                    BOOTSTRAP_TTL
                },
        };
        let mut sessions = self
            .0
            .sessions
            .lock()
            .map_err(|_| "web session store unavailable")?;
        sessions.retain(|_, s| s.expires > Instant::now());
        if sessions.len() >= MAX_SESSIONS {
            if let Some(oldest) = sessions
                .iter()
                .filter(|(_, s)| !s.authenticated)
                .min_by_key(|(_, s)| s.expires)
                .map(|(k, _)| k.clone())
            {
                sessions.remove(&oldest);
            } else {
                return Err("web session limit reached".into());
            }
        }
        sessions.insert(id.clone(), session.clone());
        Ok((id, session))
    }

    fn try_login(&self, ip: IpAddr, candidate: &str) -> Option<bool> {
        let mut f = self.0.failures.lock().ok()?;
        let now = Instant::now();
        prune(&mut f.global, now, GLOBAL_WINDOW);
        f.by_ip.retain(|_, events| {
            prune(events, now, IP_WINDOW);
            !events.is_empty()
        });
        f.blocked_until.retain(|_, until| *until > now);
        if let Some(until) = f
            .blocked_until
            .get(&ip)
            .copied()
            .filter(|until| *until > now)
        {
            let remaining = until.duration_since(now).as_secs().max(60);
            f.blocked_until.insert(
                ip,
                now + Duration::from_secs(remaining.saturating_mul(2).min(60 * 60)),
            );
            return None;
        }
        let count = f.by_ip.get(&ip).map_or(0, VecDeque::len);
        if count >= MAX_FAILURES_PER_IP || f.global.len() >= MAX_GLOBAL_FAILURES {
            return None;
        }
        let valid = self.verify_password(candidate);
        if !valid {
            f.global.push_back(now);
            let entry = f.by_ip.entry(ip).or_default();
            entry.push_back(now);
            if entry.len() >= MAX_FAILURES_PER_IP {
                f.blocked_until.insert(ip, now + IP_WINDOW);
            }
        }
        Some(valid)
    }

    fn verify_password(&self, candidate: &str) -> bool {
        let Some(expected) = self.0.password_digest else {
            return false;
        };
        expected
            .ct_eq(&digest(&self.0.password_salt, candidate.as_bytes()))
            .into()
    }
}

/// Apply to the entire router before body extractors. All POSTs are checked
/// before their JSON body is consumed; login requires a pre-session CSRF token.
pub async fn security_middleware(
    State(auth): State<AuthState>,
    request: Request<Body>,
    next: Next,
) -> Response {
    if !auth.host_allowed(request.headers()) || !auth.origin_allowed(request.headers()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"invalid Host or Origin"})),
        )
            .into_response();
    }
    if request.method() == http::Method::POST {
        let is_login = request.uri().path() == "/api/login";
        let Some((_, session)) = auth.find_session(request.headers()) else {
            let status = if is_login {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::UNAUTHORIZED
            };
            let message = if is_login {
                "CSRF validation failed"
            } else {
                "authentication required"
            };
            return (status, Json(json!({"error":message}))).into_response();
        };
        if auth.password_required() && !is_login && !session.authenticated {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error":"authentication required"})),
            )
                .into_response();
        }
        let csrf = request
            .headers()
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok());
        if csrf.is_none_or(|v| !constant_time_eq(v.as_bytes(), session.csrf.as_bytes())) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error":"CSRF validation failed"})),
            )
                .into_response();
        }
    }
    next.run(request).await
}

/// GET /api/session: create a short-lived anonymous session to bootstrap CSRF.
pub async fn session(State(auth): State<AuthState>, headers: HeaderMap) -> Response {
    if let Some((_, s)) = auth.find_session(&headers) {
        return Json(json!({"csrf":s.csrf,"authenticated":s.authenticated,"passwordRequired":auth.password_required()})).into_response();
    }
    match auth.issue_session(!auth.password_required()) {
        Ok((id, s)) => with_cookie(Json(json!({"csrf":s.csrf,"authenticated":s.authenticated,"passwordRequired":auth.password_required()})).into_response(), &id, auth.secure_for(&headers), false),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[derive(Deserialize)]
pub struct LoginRequest {
    password: Secret,
}

/// POST /api/login. Middleware verifies the bootstrap CSRF token first.
pub async fn login(
    State(auth): State<AuthState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"request body must contain a password"})),
        )
            .into_response();
    };
    match auth.try_login(peer.ip(), body.password.expose()) {
        None => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error":"too many login attempts"})),
            )
                .into_response();
        }
        Some(false) => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error":"invalid password"})),
            )
                .into_response();
        }
        Some(true) => {}
    }
    if let Some(id) = cookie_value(&headers, SESSION_COOKIE)
        && let Ok(mut sessions) = auth.0.sessions.lock()
        && sessions.remove(&id).is_none()
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"CSRF validation failed"})),
        )
            .into_response();
    }
    match auth.issue_session(true) {
        Ok((id, s)) => with_cookie(
            Json(json!({"csrf":s.csrf})).into_response(),
            &id,
            auth.secure_for(&headers),
            false,
        ),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// POST /api/logout. Middleware verifies auth and CSRF before this handler.
pub async fn logout(State(auth): State<AuthState>, headers: HeaderMap) -> Response {
    if let Some(id) = cookie_value(&headers, SESSION_COOKIE)
        && let Ok(mut sessions) = auth.0.sessions.lock()
    {
        sessions.remove(&id);
    }
    let mut response = Json(json!({"ok":true})).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie_header("", auth.secure_for(&headers), true),
    );
    response
}

fn with_cookie(mut response: Response, id: &str, secure: bool, expired: bool) -> Response {
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie_header(id, secure, expired));
    response
}

fn cookie_header(value: &str, secure: bool, expired: bool) -> http::HeaderValue {
    let mut v = format!("{SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/");
    if secure {
        v.push_str("; Secure");
    }
    if expired {
        v.push_str("; Max-Age=0");
    }
    http::HeaderValue::from_str(&v).unwrap_or_else(|_| {
        http::HeaderValue::from_static("reborn_web_session=; Path=/; Max-Age=0")
    })
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(k, v)| {
            (k == name && v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| v.to_string())
        })
}

fn digest(salt: &[u8; 32], password: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(password);
    h.finalize().into()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

fn prune(events: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while events
        .front()
        .is_some_and(|t| now.duration_since(*t) >= window)
    {
        events.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::to_bytes;
    use axum::middleware::from_fn_with_state;
    use axum::routing::{get, post};
    use serde_json::Value;
    use tower::ServiceExt;

    fn request(method: &str, path: &str, ip: &str) -> http::request::Builder {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost:8484")
            .extension(ConnectInfo(ip.parse::<SocketAddr>().unwrap()))
    }

    async fn credentials(response: Response) -> (String, String) {
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Strict"));
        assert!(cookie.contains("Path=/"));
        let cookie = cookie.split(';').next().unwrap().to_owned();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        (cookie, body["csrf"].as_str().unwrap().to_owned())
    }

    #[test]
    fn digest_comparison_checks_full_fixed_digest() {
        assert!(constant_time_eq(&[7; 32], &[7; 32]));
        assert!(!constant_time_eq(&[7; 32], &[7; 31]));
        assert!(!constant_time_eq(
            &[7; 32],
            &[7; 31].iter().copied().chain([8]).collect::<Vec<_>>()
        ));
    }

    #[test]
    fn remote_bind_requires_nonempty_password() {
        assert!(AuthState::new(None, true, false, ["example.test".into()]).is_err());
        assert!(
            AuthState::new(
                Some(&reborn_core::Secret::new("secret")),
                true,
                false,
                ["example.test".into()]
            )
            .is_ok()
        );
    }

    #[test]
    fn host_and_origin_are_exact_authority_matches() {
        let auth = AuthState::new(
            None,
            false,
            false,
            ["127.0.0.1:8484".into(), "localhost:8484".into()],
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "localhost:8484".parse().unwrap());
        headers.insert(header::ORIGIN, "http://localhost:8484".parse().unwrap());
        assert!(auth.host_allowed(&headers) && auth.origin_allowed(&headers));
        headers.insert(header::HOST, "evil.localhost:8484".parse().unwrap());
        assert!(!auth.host_allowed(&headers) && !auth.origin_allowed(&headers));
    }

    #[tokio::test]
    async fn password_login_rotates_session_and_limits_failures() {
        let auth = AuthState::new(
            Some(&Secret::new("mock-web-password")),
            false,
            false,
            ["localhost:8484".into()],
        )
        .unwrap();
        let app = Router::new()
            .route("/api/session", get(session))
            .route("/api/login", post(login))
            .route("/api/logout", post(logout))
            .route("/api/private", post(|| async { StatusCode::NO_CONTENT }))
            .with_state(auth.clone())
            .layer(from_fn_with_state(auth, security_middleware));
        let ip = "127.0.0.1:12345";
        let send = |req| app.clone().oneshot(req);
        let private = request("POST", "/api/private", ip);
        assert_eq!(
            send(private.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let bootstrap = request("GET", "/api/session", ip);
        let (cookie, csrf) =
            credentials(send(bootstrap.body(Body::empty()).unwrap()).await.unwrap()).await;
        let login = |ip, password| {
            request("POST", "/api/login", ip)
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-csrf-token", &csrf)
                .body(Body::from(json!({"password":password}).to_string()))
                .unwrap()
        };
        for _ in 0..MAX_FAILURES_PER_IP {
            let response = send(login(ip, "test-incorrect")).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(
            send(login(ip, "mock-web-password")).await.unwrap().status(),
            StatusCode::TOO_MANY_REQUESTS
        );

        let ip = "127.0.0.2:12345";
        let (authenticated, csrf_authenticated) =
            credentials(send(login(ip, "mock-web-password")).await.unwrap()).await;
        assert_ne!(cookie, authenticated);
        assert_ne!(csrf, csrf_authenticated);
        let private = || request("POST", "/api/private", ip);
        let expired = private().header(header::COOKIE, &cookie);
        assert_eq!(
            send(expired.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let no_csrf = private().header(header::COOKIE, &authenticated);
        assert_eq!(
            send(no_csrf.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let wrong_origin = private().header(header::ORIGIN, "http://example.test");
        assert_eq!(
            send(wrong_origin.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let valid = private()
            .header(header::COOKIE, &authenticated)
            .header("x-csrf-token", &csrf_authenticated)
            .header(header::ORIGIN, "http://localhost:8484");
        assert_eq!(
            send(valid.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let logout = request("POST", "/api/logout", ip)
            .header(header::COOKIE, &authenticated)
            .header("x-csrf-token", &csrf_authenticated);
        let response = send(logout.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );
        let logged_out = private().header(header::COOKIE, &authenticated);
        assert_eq!(
            send(logged_out.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn forwarded_https_sets_secure_cookie() {
        let auth = AuthState::new(None, false, false, ["localhost:8484".into()]).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        let response = session(State(auth), headers).await;
        assert!(
            response.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .contains("Secure")
        );
    }
}
