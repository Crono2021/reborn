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

#[tokio::main]
async fn main() {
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
    let st =
        store::Store::open(&data.join("coordinator.db"), settings).map_err(|e| e.to_string())?;
    let state = api::state(
        st.clone(),
        api::AppConfig {
            nzb_dir: data.join("nzb"),
            admin_password_hash: api::hash_password(&salt, &pw),
            admin_salt: salt,
            secure_cookies: env_bool("REBORN_SECURE_COOKIES", true),
            trust_proxy: env_bool("REBORN_TRUST_PROXY", false),
            offline_after_secs: 300,
            recommended: Default::default(),
        },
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
