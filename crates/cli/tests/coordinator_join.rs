#![cfg(feature = "web")]

use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use reborn_core::Secret;
use reborn_protocol::{NetworkOverview, RegisterResponse};
use reborn_testkit::alldebrid_mock::MOCK_API_KEY;
use reborn_worker::secrets::{EnvSecretStore, LayeredStore, names};
use reborn_worker::{Paths, WorkerConfig, WorkerContext, coordinated};
use std::path::Path;
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::process::Command;

const TOKEN_ENV: &str = "REBORN_COORDINATOR_TOKEN";
const FILE_ENV: &str = "REBORN_COORDINATOR_TOKEN_FILE";

fn cli(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_reborn"));
    command
        .kill_on_drop(true)
        .env("REBORN_HOME", home)
        .env("NO_PROXY", "127.0.0.1")
        .env("REBORN_ALLDEBRID_API_KEY", MOCK_API_KEY)
        .env_remove(TOKEN_ENV)
        .env_remove(FILE_ENV);
    command
}

async fn run(mut command: Command) -> Output {
    tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .expect("reborn should exit after the mock replies")
        .unwrap()
}

#[tokio::test]
async fn cli_joins_with_existing_environment_worker_token_and_runs_without_worker_id() {
    let token = Secret::new("wkr_mock_cli_credential");
    let auth = Arc::new(Secret::new(format!("Bearer {}", token.expose())));
    let overviews = Arc::new(AtomicUsize::new(0));
    let registrations = Arc::new(AtomicUsize::new(0));
    let claims = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route(
            "/api/v1/worker/overview",
            get({
                let overviews = Arc::clone(&overviews);
                let auth = Arc::clone(&auth);
                move |headers: HeaderMap| async move {
                    if headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        != Some(auth.expose())
                    {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    overviews.fetch_add(1, Ordering::Relaxed);
                    Ok(Json(NetworkOverview::default()))
                }
            }),
        )
        .route(
            "/api/v1/worker/register",
            post({
                let registrations = Arc::clone(&registrations);
                move || async move {
                    registrations.fetch_add(1, Ordering::Relaxed);
                    StatusCode::BAD_REQUEST
                }
            }),
        )
        .route(
            "/api/v1/worker/claim",
            post({
                let claims = Arc::clone(&claims);
                move |headers: HeaderMap| async move {
                    if headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        == Some(auth.expose())
                    {
                        claims.fetch_add(1, Ordering::Relaxed);
                    }
                    // End the worker process as soon as it reaches the pull loop.
                    StatusCode::UNAUTHORIZED
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    for use_file in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let token_path = home.path().join("mock-token");
        let mut join = cli(home.path());
        join.args(["coordinator", "join", &url, "--i-consent"]);
        if use_file {
            std::fs::write(&token_path, format!("{}\n", token.expose())).unwrap();
            join.env(FILE_ENV, &token_path);
        } else {
            join.env(TOKEN_ENV, token.expose());
        }
        let result = run(join).await;
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!stdout.contains(token.expose()));
        assert!(!stderr.contains(token.expose()));
        assert!(result.status.success(), "{stderr}");
        assert!(!stderr.contains("Enrollment token"));
        let config = WorkerConfig::load(&Paths::under(home.path()).config_file).unwrap();
        assert!(config.coordinator.enabled);
        assert_eq!(config.coordinator.url.as_deref(), Some(url.as_str()));
        assert!(config.coordinator.consent_at.is_some());
        assert_eq!(config.coordinator.worker_id, None);

        let mut worker = cli(home.path());
        worker.arg("worker");
        if use_file {
            worker.env(FILE_ENV, &token_path);
        } else {
            worker.env(TOKEN_ENV, token.expose());
        }
        let result = run(worker).await;
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!stderr.contains(token.expose()));
        assert!(
            stderr.contains("coordinator rejected the credentials"),
            "{stderr}"
        );
    }
    assert!(overviews.load(Ordering::Relaxed) >= 2);
    assert_eq!(registrations.load(Ordering::Relaxed), 0);
    assert_eq!(claims.load(Ordering::Relaxed), 2);
    server.abort();
}

#[tokio::test]
async fn token_file_failure_after_registration_identifies_worker_without_showing_token() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(names::COORDINATOR_TOKEN);
    let token = Secret::new("wkr_mock_registration_credential");
    let worker_id = "mock-worker-id";
    let router = Router::new().route(
        "/api/v1/worker/register",
        post({
            let path = path.clone();
            let token = token.clone();
            move || async move {
                // Replace the destination with a directory after preflight, so
                // the atomic installation fails after a successful response.
                std::fs::create_dir(&path).unwrap();
                Json(RegisterResponse {
                    worker_id: worker_id.into(),
                    worker_token: token.expose().into(),
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let secrets = Arc::new(LayeredStore {
        env: EnvSecretStore,
        keyring: None,
        session: Default::default(),
    });
    let mut ctx =
        WorkerContext::open(Paths::under(home.path()), WorkerConfig::default(), secrets).unwrap();
    let enrollment = Secret::new("enr_mock_registration_credential");
    let error = coordinated::join_to_token_file(
        &mut ctx,
        &url,
        &enrollment,
        "mock-worker",
        true,
        &path,
        true,
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(!error.contains(token.expose()));
    assert!(!error.contains(enrollment.expose()));
    assert!(error.contains(worker_id));
    assert!(error.contains("enrollment token was spent"));
    assert!(error.contains("revoke this worker in the coordinator panel"));
    assert!(!ctx.config.coordinator.enabled);
    assert!(!path.with_extension("token.pending").exists());
    server.abort();
}
