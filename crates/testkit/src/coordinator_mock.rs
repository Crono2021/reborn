//! In-process coordinator for worker and CLI tests.
//!
//! The real coordinator lives in its own repository (`sl13-dev/reborn-coordinator`),
//! which runs the worker end to end against it. This double speaks the same
//! worker protocol (`reborn-protocol`) with just enough behaviour for the
//! tool's own tests: single-use enrollment tokens, bearer worker tokens, a
//! FIFO of links, fenced leases and counters of finished jobs.
//!
//! Endpoints it does not model answer the way an older coordinator does
//! (`404` for duplicate checks and the community overview, no replica work).

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use reborn_protocol as proto;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

/// Lease length handed out with each assignment, in seconds.
pub const LEASE_SECS: i64 = 30;

#[derive(Default)]
struct Inner {
    next_id: u64,
    enrollment: HashSet<String>,
    /// worker token → (worker id, name)
    workers: HashMap<String, (String, String)>,
    queue: VecDeque<(String, String)>,
    /// assignment id → (lease token, worker id, job id)
    active: HashMap<String, (String, String, String)>,
    completed: Vec<proto::CompleteRequest>,
    failed: Vec<proto::FailRequest>,
}

impl Inner {
    fn id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}{:06}", self.next_id)
    }

    /// A worker-token-shaped secret (`wkr_` + 64 hex chars), unique per call.
    fn token(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        let mut bytes = [0u8; 32];
        bytes[..8].copy_from_slice(&self.next_id.to_le_bytes());
        bytes[8..16].copy_from_slice(
            &std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
                .to_le_bytes()[..8],
        );
        format!("{prefix}{}", data_encoding::HEXLOWER.encode(&bytes))
    }
}

type Shared = Arc<Mutex<Inner>>;

/// A running mock coordinator; stops when dropped.
pub struct CoordinatorMock {
    pub url: String,
    state: Shared,
    task: JoinHandle<()>,
}

impl Drop for CoordinatorMock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

impl CoordinatorMock {
    pub async fn start() -> Self {
        let state: Shared = Arc::default();
        let worker = Router::new()
            .route("/register", post(register))
            .route("/status", post(ok_empty))
            .route("/profile", post(ok_empty))
            .route("/claim", post(claim))
            .route("/heartbeat", post(heartbeat))
            .route("/complete", post(complete))
            .route("/fail", post(fail))
            .route("/check-duplicate", post(not_offered))
            .route("/replica/poll", post(replica_poll))
            .route("/replica/report", post(ok_empty))
            .route("/overview", get(overview))
            .route("/community", get(not_offered));
        let app = Router::new()
            .nest("/api/v1/worker", worker)
            .route("/healthz", get(|| async { "ok" }))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { url, state, task }
    }

    /// A new single-use enrollment token.
    pub fn enrollment_token(&self) -> String {
        let mut s = self.state.lock().unwrap();
        let t = s.token("enr_");
        s.enrollment.insert(t.clone());
        t
    }

    /// Registers a worker directly: `(worker id, worker token)`.
    pub fn register_worker(&self, name: &str) -> (String, String) {
        let mut s = self.state.lock().unwrap();
        let id = s.id("w");
        let token = s.token("wkr_");
        s.workers.insert(token.clone(), (id.clone(), name.into()));
        (id, token)
    }

    /// The worker id a token belongs to.
    pub fn authenticate(&self, token: &str) -> Option<String> {
        let s = self.state.lock().unwrap();
        s.workers.get(token).map(|(id, _)| id.clone())
    }

    pub fn worker_count(&self) -> usize {
        self.state.lock().unwrap().workers.len()
    }

    /// Queues a link; returns its job id.
    pub fn enqueue(&self, link: &str) -> String {
        let mut s = self.state.lock().unwrap();
        let id = s.id("j");
        s.queue.push_back((id.clone(), link.into()));
        id
    }

    /// Jobs completed with a valid lease.
    pub fn completed(&self) -> Vec<proto::CompleteRequest> {
        self.state.lock().unwrap().completed.clone()
    }

    /// Failures reported with a valid lease.
    pub fn failed(&self) -> Vec<proto::FailRequest> {
        self.state.lock().unwrap().failed.clone()
    }
}

fn worker_of(s: &Inner, headers: &HeaderMap) -> Option<String> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    s.workers.get(token).map(|(id, _)| id.clone())
}

async fn register(State(st): State<Shared>, Json(req): Json<proto::RegisterRequest>) -> Response {
    let mut s = st.lock().unwrap();
    if req.protocol_version != proto::PROTOCOL_VERSION {
        return StatusCode::CONFLICT.into_response();
    }
    if !s.enrollment.remove(&req.enrollment_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = s.id("w");
    let token = s.token("wkr_");
    s.workers
        .insert(token.clone(), (id.clone(), req.worker_name));
    Json(proto::RegisterResponse {
        worker_id: id,
        worker_token: token,
    })
    .into_response()
}

async fn ok_empty(State(st): State<Shared>, headers: HeaderMap) -> StatusCode {
    match worker_of(&st.lock().unwrap(), &headers) {
        Some(_) => StatusCode::NO_CONTENT,
        None => StatusCode::UNAUTHORIZED,
    }
}

async fn not_offered() -> StatusCode {
    StatusCode::NOT_FOUND
}

async fn overview(State(st): State<Shared>, headers: HeaderMap) -> Response {
    let s = st.lock().unwrap();
    if worker_of(&s, &headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(proto::NetworkOverview {
        jobs_pending: s.queue.len() as u64,
        jobs_active: s.active.len() as u64,
        workers_active: s.workers.len() as u64,
        ..Default::default()
    })
    .into_response()
}

async fn replica_poll(State(st): State<Shared>, headers: HeaderMap) -> Response {
    if worker_of(&st.lock().unwrap(), &headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(proto::ReplicaPollResponse {
        assignment: None,
        next_poll_secs: Some(3600),
    })
    .into_response()
}

async fn claim(
    State(st): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<proto::ClaimRequest>,
) -> Response {
    let mut s = st.lock().unwrap();
    let Some(worker) = worker_of(&s, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let job = if req.supports_hoster_source || req.supports_nzb_source {
        s.queue.pop_front()
    } else {
        None
    };
    let assignment = job.map(|(job_id, link)| {
        let assignment_id = s.id("a");
        let lease_token = s.token("lease_");
        s.active.insert(
            assignment_id.clone(),
            (lease_token.clone(), worker, job_id.clone()),
        );
        proto::Assignment {
            job_id,
            assignment_id,
            lease_token,
            attempt: 1,
            link,
            assigned_at: now(),
            lease_expires_at: now() + LEASE_SECS,
            heartbeat_interval_secs: 1,
            replica_generation: 0,
        }
    });
    Json(proto::ClaimResponse {
        assignment,
        recommended_limits: Default::default(),
        retry_after_secs: 1,
        accepts_par2_companions: true,
        update_required: false,
        min_worker_version: None,
    })
    .into_response()
}

/// Checks the bearer token and the assignment's fencing token.
fn lease_ok(s: &Inner, headers: &HeaderMap, assignment_id: &str, lease_token: &str) -> bool {
    let Some(worker) = worker_of(s, headers) else {
        return false;
    };
    s.active
        .get(assignment_id)
        .is_some_and(|(lease, owner, _)| lease == lease_token && *owner == worker)
}

async fn heartbeat(
    State(st): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<proto::HeartbeatRequest>,
) -> Response {
    let s = st.lock().unwrap();
    if worker_of(&s, &headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let stop = (!lease_ok(&s, &headers, &req.assignment_id, &req.lease_token))
        .then_some(proto::StopReason::LeaseLost);
    Json(proto::HeartbeatResponse {
        lease_expires_at: now() + LEASE_SECS,
        stop,
    })
    .into_response()
}

async fn complete(
    State(st): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<proto::CompleteRequest>,
) -> StatusCode {
    let mut s = st.lock().unwrap();
    if worker_of(&s, &headers).is_none() {
        return StatusCode::UNAUTHORIZED;
    }
    if !lease_ok(&s, &headers, &req.assignment_id, &req.lease_token) {
        return StatusCode::CONFLICT;
    }
    s.active.remove(&req.assignment_id);
    s.completed.push(req);
    StatusCode::NO_CONTENT
}

async fn fail(
    State(st): State<Shared>,
    headers: HeaderMap,
    Json(req): Json<proto::FailRequest>,
) -> StatusCode {
    let mut s = st.lock().unwrap();
    if worker_of(&s, &headers).is_none() {
        return StatusCode::UNAUTHORIZED;
    }
    if !lease_ok(&s, &headers, &req.assignment_id, &req.lease_token) {
        return StatusCode::CONFLICT;
    }
    s.active.remove(&req.assignment_id);
    s.failed.push(req);
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn enrollment_is_single_use_and_leases_are_fenced() {
        let c = CoordinatorMock::start().await;
        let http = reqwest_like::Client::new();
        let enr = c.enrollment_token();
        let reg = proto::RegisterRequest {
            protocol_version: proto::PROTOCOL_VERSION,
            enrollment_token: enr,
            worker_name: "t".into(),
            platform: "test".into(),
            app_version: "0".into(),
        };
        let (status, body) = http.post(&c.url, "register", None, &reg).await;
        assert_eq!(status, 200);
        let r: proto::RegisterResponse = serde_json::from_str(&body).unwrap();
        assert!(r.worker_token.starts_with("wkr_"));
        assert_eq!(c.authenticate(&r.worker_token), Some(r.worker_id));
        assert_eq!(
            http.post(&c.url, "register", None, &reg).await.0,
            401,
            "spent"
        );

        c.enqueue("https://hoster.example/x");
        let claim = proto::ClaimRequest {
            protocol_version: proto::PROTOCOL_VERSION,
            supports_nzb_source: false,
            supports_hoster_source: true,
            supports_replica_generation: true,
            prefetch: false,
            source_account: None,
        };
        assert_eq!(http.post(&c.url, "claim", None, &claim).await.0, 401);
        let (_, body) = http
            .post(&c.url, "claim", Some(&r.worker_token), &claim)
            .await;
        let a = serde_json::from_str::<proto::ClaimResponse>(&body)
            .unwrap()
            .assignment
            .unwrap();
        let fail = |lease_token: String| proto::FailRequest {
            assignment_id: a.assignment_id.clone(),
            lease_token,
            error: "x".into(),
            retryable: true,
            retry_after_secs: None,
            source_account: None,
            release: false,
        };
        let wrong = http
            .post(&c.url, "fail", Some(&r.worker_token), &fail("nope".into()))
            .await;
        assert_eq!(wrong.0, 409);
        let ok = http
            .post(
                &c.url,
                "fail",
                Some(&r.worker_token),
                &fail(a.lease_token.clone()),
            )
            .await;
        assert_eq!(ok.0, 204);
        assert_eq!(c.failed().len(), 1);
        assert!(c.completed().is_empty());
    }

    /// Minimal HTTP/1.1 client over a TCP stream (testkit has no HTTP client).
    mod reqwest_like {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        pub struct Client;

        impl Client {
            pub fn new() -> Self {
                Self
            }

            pub async fn post<B: serde::Serialize>(
                &self,
                base: &str,
                path: &str,
                token: Option<&str>,
                body: &B,
            ) -> (u16, String) {
                let host = base.trim_start_matches("http://");
                let body = serde_json::to_string(body).unwrap();
                let auth = token
                    .map(|t| format!("Authorization: Bearer {t}\r\n"))
                    .unwrap_or_default();
                let req = format!(
                    "POST /api/v1/worker/{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
                s.write_all(req.as_bytes()).await.unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).await.unwrap();
                let status = out[9..12].parse().unwrap();
                let body = out.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
                (status, body)
            }
        }
    }
}
