//! `reborn-coordinator` — configuration via environment (see .env.example):
//!
//! * `REBORN_COORD_DATA` — data directory (database + NZB files), default `./data`
//! * `REBORN_COORD_BIND` — listen address, default `127.0.0.1:8080`
//! * `REBORN_ADMIN_PASSWORD` or `REBORN_ADMIN_PASSWORD_FILE` — required, ≥ 12 chars
//! * `REBORN_SECURE_COOKIES` — `true` (default) when served through HTTPS
//! * `REBORN_TRUST_PROXY` — `true` to honour X-Forwarded-For from the reverse proxy
//! * `REBORN_LEASE_SECS`, `REBORN_MAX_ATTEMPTS` — queue tuning

use reborn_coordinator::{api, serve, spawn_reaper, store};
use std::path::PathBuf;
use std::time::Duration;

fn env_bool(k: &str, default: bool) -> bool {
    std::env::var(k)
        .map(|v| matches!(v.as_str(), "1" | "true" | "yes"))
        .unwrap_or(default)
}

fn read_secret(name: &str) -> Option<String> {
    if let Ok(v) = std::env::var(name) {
        return Some(v);
    }
    let path = std::env::var(format!("{name}_FILE")).ok()?;
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim_end_matches(['\r', '\n']).to_string())
}

/// `reborn-coordinator healthcheck`: GET /healthz on the configured port
/// (the runtime image has no shell or curl).
async fn healthcheck() -> i32 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let bind = std::env::var("REBORN_COORD_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let port = bind.rsplit(':').next().unwrap_or("8080");
    let Ok(Ok(mut s)) = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::net::TcpStream::connect(format!("127.0.0.1:{port}")),
    )
    .await
    else {
        return 1;
    };
    if s.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .await
        .is_err()
    {
        return 1;
    }
    let mut buf = vec![0u8; 256];
    match tokio::time::timeout(std::time::Duration::from_secs(3), s.read(&mut buf)).await {
        Ok(Ok(n))
            if buf[..n].starts_with(b"HTTP/1.1 200") || buf[..n].starts_with(b"HTTP/1.0 200") =>
        {
            0
        }
        _ => 1,
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        std::process::exit(healthcheck().await);
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("REBORN_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .init();
    if let Err(e) = run().await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let data =
        PathBuf::from(std::env::var("REBORN_COORD_DATA").unwrap_or_else(|_| "./data".into()));
    std::fs::create_dir_all(&data).map_err(|e| format!("data dir: {e}"))?;
    let pw = read_secret("REBORN_ADMIN_PASSWORD")
        .ok_or("REBORN_ADMIN_PASSWORD (or _FILE) is required")?;
    if pw.chars().count() < 12 {
        return Err("admin password must have at least 12 characters".into());
    }
    let salt = reborn_core::ids::random_bytes::<16>();
    let settings = store::QueueSettings {
        lease_secs: std::env::var("REBORN_LEASE_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300),
        heartbeat_secs: 60,
        max_attempts: std::env::var("REBORN_MAX_ATTEMPTS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5),
    };
    if settings.lease_secs < (settings.heartbeat_secs as i64) * 3 {
        return Err(format!(
            "REBORN_LEASE_SECS must be at least {} (3 × the {} s heartbeat)",
            settings.heartbeat_secs * 3,
            settings.heartbeat_secs
        ));
    }
    let st =
        store::Store::open(&data.join("coordinator.db"), settings).map_err(|e| e.to_string())?;
    // Indexers (optional): JSON array in a mounted secret file, kept apart
    // from the database. [{"name","api_url","api_key","priority",...}]
    let indexers = match std::env::var("REBORN_INDEXERS_FILE") {
        Ok(path) => {
            let raw = std::fs::read(&path).map_err(|e| format!("REBORN_INDEXERS_FILE: {e}"))?;
            let cfgs: Vec<reborn_indexers::IndexerConfig> =
                serde_json::from_slice(&raw).map_err(|e| format!("REBORN_INDEXERS_FILE: {e}"))?;
            cfgs.into_iter()
                .map(|c| {
                    reborn_indexers::NewznabClient::new(
                        c,
                        reborn_providers::net_guard::NetPolicy::STRICT,
                    )
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        }
        Err(_) => vec![],
    };
    tracing::info!(indexers = indexers.len(), "search providers configured");
    let state = api::state_with_indexers(
        st.clone(),
        api::AppConfig {
            nzb_dir: data.join("nzb"),
            admin_password_hash: api::hash_password(&salt, &pw),
            admin_salt: salt,
            secure_cookies: env_bool("REBORN_SECURE_COOKIES", true),
            trust_proxy: env_bool("REBORN_TRUST_PROXY", false),
            offline_after_secs: 300,
            recommended: Default::default(),
            telegram: Default::default(),
        },
        indexers,
    );
    drop(pw);
    spawn_reaper(st, Duration::from_secs(15));
    let bind = std::env::var("REBORN_COORD_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .map_err(|e| format!("bind {bind}: {e}"))?;
    tracing::info!(%bind, "coordinator listening");
    serve(listener, state).await.map_err(|e| e.to_string())
}
