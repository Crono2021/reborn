//! Local browser interface for the same worker service used by the desktop shell.
//! Phase 4 adds the session, password, CSRF, and Host/Origin checks. Until then,
//! this server refuses non-loopback binds so its temporary API cannot be exposed.

use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use reborn_worker::service::LocalService;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

#[derive(Clone)]
struct AppState {
    service: Arc<LocalService>,
}

pub async fn serve(listen: SocketAddr, password_file: Option<PathBuf>) -> Result<(), String> {
    let loopback = match listen.ip() {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback(),
    };
    if !loopback {
        return Err("`reborn web` currently accepts loopback addresses only; remote access requires the phase 4 password/session protection. Use `127.0.0.1:8484` and an SSH tunnel.".into());
    }
    if password_file.is_some() || std::env::var_os("REBORN_WEB_PASSWORD_FILE").is_some() {
        return Err("web password authentication is not available in this phase; remove --password-file / REBORN_WEB_PASSWORD_FILE and bind to loopback".into());
    }
    if Assets::get("index.html").is_none() {
        return Err("the desktop frontend is not embedded; run `pnpm --dir apps/desktop build` and rebuild with `cargo build -p reborn-cli --features web`".into());
    }

    let listener = TcpListener::bind(listen)
        .await
        .map_err(|e| format!("could not listen on {listen}: {e}"))?;
    let actual = listener.local_addr().unwrap_or(listen);
    let service = Arc::new(LocalService::web().map_err(|e| reborn_core::redact(&e))?);
    if let Err(error) = service.auto_start().await {
        eprintln!("worker could not start: {}", reborn_core::redact(&error));
    }
    let app = Router::new()
        .route("/api/session", get(session))
        .route("/api/{command}", post(command))
        .fallback(static_asset)
        .layer(middleware::from_fn(security_headers))
        .with_state(AppState {
            service: Arc::clone(&service),
        });
    println!("reborn web listening at http://{actual}/");
    let shutdown = tokio_util::sync::CancellationToken::new();
    let service_shutdown = Arc::clone(&service);
    let service_shutdown_token = shutdown.clone();
    let shutdown_task = tokio::spawn(async move {
        service_shutdown_token.cancelled().await;
        service_shutdown.shutdown().await;
    });
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown.clone()))
        .await
        .map_err(|e| format!("web server failed: {e}"));
    shutdown.cancel();
    let _ = shutdown_task.await;
    result
}

async fn shutdown_signal(shutdown: tokio_util::sync::CancellationToken) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
    shutdown.cancel();
}

async fn session() -> Json<Value> {
    Json(json!({"csrf": null}))
}

async fn security_headers(request: Request<Body>, next: Next) -> Response {
    let mut response = next.run(request).await;
    apply_security_headers(response.headers_mut());
    response
}

async fn command(
    State(state): State<AppState>,
    Path(command): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(args) = body.map_err(|_| ApiError::bad_request("request body must be valid JSON"))?;
    let result = match command.as_str() {
        "overview" => call::<Empty, _, _, _>(args, |_| state.service.overview()).await,
        "network_community" => {
            call::<Empty, _, _, _>(args, |_| state.service.network_community()).await
        }
        "get_config" => call::<Empty, _, _, _>(args, |_| state.service.get_config()).await,
        "save_config" => {
            call::<SaveConfig, _, _, _>(args, |a| state.service.save_config(a.config, a.restart))
                .await
        }
        "set_secret" => {
            call::<SetSecret, _, _, _>(args, |a| {
                state.service.set_secret(a.kind, a.profile, a.value)
            })
            .await
        }
        "check_alldebrid" => {
            call::<Empty, _, _, _>(args, |_| state.service.check_alldebrid()).await
        }
        "check_usenet" => call::<Role, _, _, _>(args, |a| state.service.check_usenet(a.role)).await,
        "set_manual_pause" => {
            call::<Pause, _, _, _>(args, |a| state.service.set_manual_pause(a.paused)).await
        }
        "coordinator_join" => {
            call::<Join, _, _, _>(args, |a| {
                state
                    .service
                    .coordinator_join(a.url, a.token, a.name, a.consent)
            })
            .await
        }
        "coordinator_leave" => {
            call::<Empty, _, _, _>(args, |_| state.service.coordinator_leave()).await
        }
        "worker_start" => call::<Empty, _, _, _>(args, |_| state.service.worker_start()).await,
        "worker_stop" => call::<Empty, _, _, _>(args, |_| state.service.worker_stop()).await,
        _ => return Err(ApiError::bad_request("unknown command")),
    };
    result.map(Json)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveConfig {
    config: reborn_worker::WorkerConfig,
    #[serde(default)]
    restart: Option<bool>,
}
#[derive(serde::Deserialize)]
struct Empty {}
#[derive(serde::Deserialize)]
struct SetSecret {
    kind: String,
    profile: Option<String>,
    value: String,
}
#[derive(serde::Deserialize)]
struct Role {
    role: Option<String>,
}
#[derive(serde::Deserialize)]
struct Pause {
    paused: bool,
}
#[derive(serde::Deserialize)]
struct Join {
    url: String,
    token: String,
    name: String,
    consent: bool,
}

async fn call<A: DeserializeOwned, F, Fut, T>(args: Value, invoke: F) -> Result<Value, ApiError>
where
    F: FnOnce(A) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
    T: serde::Serialize,
{
    let args = serde_json::from_value::<A>(args)
        .map_err(|_| ApiError::bad_request("invalid arguments"))?;
    let value = invoke(args).await.map_err(ApiError::internal)?;
    serde_json::to_value(value)
        .map_err(|e| ApiError::internal(format!("could not serialize response: {e}")))
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}
impl ApiError {
    fn bad_request(message: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }
    fn internal(message: String) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: reborn_core::redact(&message),
        }
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({"error": self.message}))).into_response()
    }
}

async fn static_asset(request: Request<Body>) -> Response {
    if request.uri().path() == "/api" || request.uri().path().starts_with("/api/") {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "unknown API route"})),
        )
            .into_response();
    }
    if request.method() != axum::http::Method::GET && request.method() != axum::http::Method::HEAD {
        return (StatusCode::METHOD_NOT_ALLOWED, "method not allowed").into_response();
    }
    let uri_path = request.uri().path().trim_start_matches('/');
    let wanted = if uri_path.is_empty() {
        "index.html"
    } else {
        uri_path
    };
    let (path, file) = if let Some(file) = Assets::get(wanted) {
        (wanted, file)
    } else if let Some(file) = Assets::get("index.html") {
        ("index.html", file)
    } else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let body = if request.method() == axum::http::Method::HEAD {
        Body::empty()
    } else {
        Body::from(file.data.into_owned())
    };
    let mut response = Response::new(body);
    let mime = mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&mime)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    response
}

fn apply_security_headers(h: &mut axum::http::HeaderMap) {
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; base-uri 'self'; object-src 'none'; frame-ancestors 'none'; form-action 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
}
