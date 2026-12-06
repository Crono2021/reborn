//! Signed, atomic self-updater shared by CLI, Web, Desktop App and Coordinator.
//!
//! All components consume the same `latest.json` manifest published on GitHub
//! Releases (`sl13-dev/reborn`), verified with SHA-256 + Ed25519 (`ring`) and
//! fetched through `reborn_providers::net_guard` (SSRF protection).

pub mod crypto;
pub mod install;

use futures::StreamExt;
pub use install::{Component, InstallInfo, InstallStrategy, cleanup_old_binary};
use reborn_providers::net_guard::{NetPolicy, check_url, guarded_client};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Default release manifest published on GitHub Releases.
pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/sl13-dev/reborn/releases/latest/download/latest.json";

/// Optional build-time Ed25519 public key (hex, 64 chars).
/// Set `REBORN_UPDATE_PUBKEY` at compile time or runtime to enforce Ed25519 signatures.
pub const BUILTIN_PUBLIC_KEY_HEX: Option<&str> = option_env!("REBORN_UPDATE_PUBKEY");

const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_BINARY_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
    #[serde(default)]
    pub targets: BTreeMap<String, TargetArtifact>,
    /// Archive-packaged binaries (`.tar.gz` / `.zip`) for CLI and coordinator
    /// targets. Kept separate from `targets` so older updaters without archive
    /// support (`v0.1.15`–`v0.1.17`) never download an archive as a raw binary.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub archives: BTreeMap<String, ArchiveArtifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetArtifact {
    pub url: String,
    /// Lowercase hex SHA-256 of the downloadable file.
    pub sha256: String,
    /// Optional hex Ed25519 signature over `(target, version, sha256)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveArtifact {
    pub url: String,
    /// Lowercase hex SHA-256 of the downloadable archive file.
    pub sha256: String,
    /// Exact executable filename inside the archive (e.g. `reborn` or `reborn.exe`).
    pub member: String,
    /// Optional hex Ed25519 signature over `(target, version, sha256)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    ReadyToRestart,
    Restarting,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub state: UpdateState,
    pub can_self_update: bool,
    pub cannot_update_reason: Option<String>,
    pub auto_update_enabled: bool,
    pub release_url: Option<String>,
    pub notes: Option<String>,
    pub error: Option<String>,
    pub checked_at: Option<i64>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub component: Component,
    pub current_version: String,
    pub manifest_url: String,
    pub public_key_hex: Option<String>,
    pub auto_update: bool,
    pub policy: NetPolicy,
    pub check_interval: Duration,
    /// Optional override for tests (instead of auto-detecting `current_exe`).
    pub install_override: Option<InstallInfo>,
}

fn resolve_public_key(env_key: Option<String>, builtin_key: Option<&str>) -> Option<String> {
    env_key.filter(|s| !s.trim().is_empty()).or_else(|| {
        builtin_key
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    })
}

impl UpdaterConfig {
    pub fn for_component(component: Component, current_version: &str, auto_update: bool) -> Self {
        let manifest_url = std::env::var("REBORN_UPDATE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_MANIFEST_URL.to_string());
        let public_key_hex = resolve_public_key(
            std::env::var("REBORN_UPDATE_PUBKEY").ok(),
            BUILTIN_PUBLIC_KEY_HEX,
        );
        Self {
            component,
            current_version: current_version.to_string(),
            manifest_url,
            public_key_hex,
            auto_update,
            policy: NetPolicy::STRICT,
            check_interval: Duration::from_secs(30 * 60),
            install_override: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("invalid URL: {0}")]
    Url(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("invalid manifest: {0}")]
    Manifest(String),
    #[error("no release artifact for target '{0}'")]
    NoTarget(String),
    #[error("verification failed: {0}")]
    Verification(String),
    #[error("cannot self-update: {0}")]
    Unsupported(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

struct InnerState {
    status: UpdateStatus,
    latest_manifest: Option<ReleaseManifest>,
    staged_path: Option<PathBuf>,
    staged_version: Option<String>,
    /// Version and consecutive failure count for auto-update attempts.
    /// After 2 failures on the same version, the background auto-loop skips it
    /// until a newer version is released so a broken build never loops forever
    /// while transient errors (e.g. brief load timeout) still get a retry.
    failed_attempts: Option<(String, u8)>,
}

pub struct Updater {
    cfg: UpdaterConfig,
    install: InstallInfo,
    http: reqwest::Client,
    inner: Mutex<InnerState>,
    op_lock: tokio::sync::Mutex<()>,
    wake: Arc<tokio::sync::Notify>,
    update_ready: Arc<AtomicBool>,
}

impl Updater {
    pub fn new(cfg: UpdaterConfig) -> Result<Self, UpdateError> {
        let install = cfg
            .install_override
            .clone()
            .unwrap_or_else(|| install::detect_install(cfg.component));
        let can_self_update = install.can_self_update();
        let cannot_update_reason = match &install.strategy {
            InstallStrategy::ReadOnly { reason } => Some(reason.clone()),
            _ => None,
        };
        let http = guarded_client(
            cfg.policy,
            &format!("reborn-updater/{}", cfg.current_version),
        )
        .map_err(|e| UpdateError::Network(reborn_core::redact(&e.to_string())))?;
        let status = UpdateStatus {
            current_version: cfg.current_version.clone(),
            latest_version: None,
            state: UpdateState::Idle,
            can_self_update,
            cannot_update_reason,
            auto_update_enabled: cfg.auto_update && can_self_update,
            release_url: None,
            notes: None,
            error: None,
            checked_at: None,
            downloaded_bytes: 0,
            total_bytes: None,
        };
        Ok(Self {
            cfg,
            install,
            http,
            inner: Mutex::new(InnerState {
                status,
                latest_manifest: None,
                staged_path: None,
                staged_version: None,
                failed_attempts: None,
            }),
            op_lock: tokio::sync::Mutex::new(()),
            wake: Arc::new(tokio::sync::Notify::new()),
            update_ready: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn install_info(&self) -> &InstallInfo {
        &self.install
    }

    /// Handle that wakes the background auto-update loop early (for example,
    /// when the coordinator announces a newer or required worker version).
    pub fn wake_handle(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.wake)
    }

    /// Signals the background auto-update loop to check for updates promptly.
    pub fn trigger_check(&self) {
        self.wake.notify_one();
    }

    /// Shared flag set to `true` once a verified update is staged and waiting
    /// for the worker to drain its current job before restarting.
    pub fn update_ready_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.update_ready)
    }

    pub fn is_update_ready(&self) -> bool {
        self.update_ready.load(Ordering::Acquire)
    }

    pub fn status(&self) -> UpdateStatus {
        self.inner.lock().unwrap().status.clone()
    }

    pub fn set_auto_update(&self, enabled: bool) {
        let mut g = self.inner.lock().unwrap();
        g.status.auto_update_enabled = enabled && g.status.can_self_update;
    }

    /// Fetches `latest.json` and updates status. Safe to call concurrently.
    pub async fn check_now(&self) -> Result<UpdateStatus, UpdateError> {
        let _guard = self.op_lock.lock().await;
        self.check_locked().await
    }

    async fn check_locked(&self) -> Result<UpdateStatus, UpdateError> {
        {
            let mut g = self.inner.lock().unwrap();
            if matches!(
                g.status.state,
                UpdateState::Downloading | UpdateState::Restarting
            ) {
                return Ok(g.status.clone());
            }
            g.status.state = UpdateState::Checking;
            g.status.error = None;
        }

        match self.fetch_manifest().await {
            Ok(manifest) => {
                let newer =
                    reborn_protocol::is_newer_version(&manifest.version, &self.cfg.current_version);
                let mut g = self.inner.lock().unwrap();
                g.status.checked_at = Some(reborn_core::now_unix());
                g.status.latest_version = Some(manifest.version.clone());
                g.status.release_url = manifest.release_url.clone().or_else(|| {
                    Some(format!(
                        "https://github.com/sl13-dev/reborn/releases/tag/v{}",
                        manifest.version.trim_start_matches('v')
                    ))
                });
                g.status.notes = manifest.notes.clone();
                if newer {
                    let already_staged = g.staged_version.as_deref() == Some(&manifest.version)
                        && g.staged_path.as_ref().is_some_and(|p| p.exists());
                    g.status.state = if already_staged {
                        UpdateState::ReadyToRestart
                    } else {
                        UpdateState::Available
                    };
                } else {
                    g.status.state = UpdateState::UpToDate;
                }
                g.latest_manifest = Some(manifest);
                Ok(g.status.clone())
            }
            Err(e) => {
                let mut g = self.inner.lock().unwrap();
                g.status.checked_at = Some(reborn_core::now_unix());
                g.status.state = UpdateState::Error;
                g.status.error = Some(e.to_string());
                Err(e)
            }
        }
    }

    async fn fetch_manifest(&self) -> Result<ReleaseManifest, UpdateError> {
        let url =
            Url::parse(&self.cfg.manifest_url).map_err(|e| UpdateError::Url(e.to_string()))?;
        check_url(&url, self.cfg.policy).map_err(|e| UpdateError::Url(e.to_string()))?;
        let resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| UpdateError::Network(reborn_core::redact(&e.without_url().to_string())))?;
        if !resp.status().is_success() {
            return Err(UpdateError::Network(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        let mut bytes = Vec::with_capacity(4096);
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| {
                UpdateError::Network(reborn_core::redact(&e.without_url().to_string()))
            })?;
            if bytes.len() + chunk.len() > MAX_MANIFEST_BYTES {
                return Err(UpdateError::Manifest("manifest exceeds 256 KiB".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|e| UpdateError::Manifest(e.to_string()))
    }

    /// Downloads and cryptographically verifies the artifact into `stage_dir`,
    /// returning the staged path. Uses bounded-RAM streaming.
    pub async fn download_and_stage(&self) -> Result<PathBuf, UpdateError> {
        let _guard = self.op_lock.lock().await;
        self.download_and_stage_locked().await
    }

    async fn download_and_stage_locked(&self) -> Result<PathBuf, UpdateError> {
        if !self.install.can_self_update() {
            let reason = match &self.install.strategy {
                InstallStrategy::ReadOnly { reason } => reason.clone(),
                _ => "unsupported".into(),
            };
            return Err(UpdateError::Unsupported(reason));
        }

        let manifest = {
            let g = self.inner.lock().unwrap();
            g.latest_manifest.clone()
        };
        let manifest = match manifest {
            Some(m) => m,
            None => {
                self.check_locked().await?;
                self.inner
                    .lock()
                    .unwrap()
                    .latest_manifest
                    .clone()
                    .ok_or_else(|| UpdateError::Manifest("no manifest available".into()))?
            }
        };

        if !reborn_protocol::is_newer_version(&manifest.version, &self.cfg.current_version) {
            return Err(UpdateError::Unsupported("already up to date".into()));
        }

        // Reuse already verified staged binary for this version.
        {
            let g = self.inner.lock().unwrap();
            if g.staged_version.as_deref() == Some(&manifest.version)
                && let Some(p) = &g.staged_path
                && p.exists()
            {
                return Ok(p.clone());
            }
        }

        enum ResolvedArtifact<'a> {
            Direct(&'a TargetArtifact),
            Archive(&'a ArchiveArtifact),
        }

        let resolved = if let Some(a) = manifest.targets.get(&self.install.target_key) {
            ResolvedArtifact::Direct(a)
        } else if let Some(a) = manifest.archives.get(&self.install.target_key) {
            ResolvedArtifact::Archive(a)
        } else {
            return Err(UpdateError::NoTarget(self.install.target_key.clone()));
        };

        let (raw_url, expected_sha256, signature, archive_member) = match resolved {
            ResolvedArtifact::Direct(a) => (
                a.url.as_str(),
                a.sha256.as_str(),
                a.signature.as_deref(),
                None,
            ),
            ResolvedArtifact::Archive(a) => {
                validate_archive_member(self.cfg.component, &a.member)?;
                (
                    a.url.as_str(),
                    a.sha256.as_str(),
                    a.signature.as_deref(),
                    Some(a.member.clone()),
                )
            }
        };

        // Verify signature metadata BEFORE downloading if a public key is configured.
        if let Some(pubkey) = &self.cfg.public_key_hex {
            let sig = signature.ok_or_else(|| {
                UpdateError::Verification("release artifact is missing Ed25519 signature".into())
            })?;
            let verify_res = match &archive_member {
                Some(member) => crypto::verify_archive_artifact(
                    pubkey,
                    &self.install.target_key,
                    &manifest.version,
                    member,
                    expected_sha256,
                    sig,
                ),
                None => crypto::verify_artifact(
                    pubkey,
                    &self.install.target_key,
                    &manifest.version,
                    expected_sha256,
                    sig,
                ),
            };
            verify_res.map_err(UpdateError::Verification)?;
        }

        let url = Url::parse(raw_url).map_err(|e| UpdateError::Url(e.to_string()))?;
        check_url(&url, self.cfg.policy).map_err(|e| UpdateError::Url(e.to_string()))?;

        {
            let mut g = self.inner.lock().unwrap();
            g.status.state = UpdateState::Downloading;
            g.status.downloaded_bytes = 0;
            g.status.total_bytes = None;
            g.status.error = None;
        }

        // Use a real `.exe` suffix on Windows so ShellExecute / `Start-Process`
        // launches NSIS installers cleanly and CLI self-checks work reliably.
        let ext = match &self.install.strategy {
            InstallStrategy::WindowsNsisInstaller => "-setup.exe",
            _ if cfg!(windows) => ".exe",
            _ => ".new",
        };
        let safe_ver: String = manifest
            .version
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
            .collect();
        static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let staged_path = self.install.stage_dir.join(format!(
            ".reborn-update-{safe_ver}-{}-{seq}{ext}",
            std::process::id()
        ));

        let res = if let Some(member) = archive_member {
            let archive_path = self.install.stage_dir.join(format!(
                ".reborn-update-archive-{safe_ver}-{}-{seq}.pkg",
                std::process::id()
            ));
            let dl = self
                .stream_and_verify(&url, expected_sha256, &archive_path)
                .await;
            let extracted = match dl {
                Ok(()) => {
                    let url_path = url.path().to_ascii_lowercase();
                    let src = archive_path.clone();
                    let dst = staged_path.clone();
                    match tokio::task::spawn_blocking(move || {
                        extract_binary_from_archive(&src, &url_path, &member, &dst)
                    })
                    .await
                    {
                        Ok(r) => r,
                        Err(e) => Err(UpdateError::Verification(format!(
                            "archive extraction task failed: {e}"
                        ))),
                    }
                }
                Err(e) => Err(e),
            };
            let _ = tokio::fs::remove_file(&archive_path).await;
            extracted
        } else {
            self.stream_and_verify(&url, expected_sha256, &staged_path)
                .await
        };

        let res = match res {
            Ok(()) => {
                let strategy = self.install.strategy.clone();
                let component = self.cfg.component;
                let expected_version = manifest.version.clone();
                let check_path = staged_path.clone();
                match tokio::task::spawn_blocking(move || {
                    install::verify_staged_binary(
                        &strategy,
                        component,
                        &expected_version,
                        &check_path,
                    )
                })
                .await
                {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(msg)) => Err(UpdateError::Verification(msg)),
                    Err(e) => Err(UpdateError::Verification(format!(
                        "self-check task failed: {e}"
                    ))),
                }
            }
            Err(e) => Err(e),
        };

        match res {
            Ok(()) => {
                let mut g = self.inner.lock().unwrap();
                if let Some(prev) = g.staged_path.replace(staged_path.clone())
                    && prev != staged_path
                {
                    let _ = std::fs::remove_file(prev);
                }
                g.staged_version = Some(manifest.version.clone());
                g.failed_attempts = None;
                g.status.state = UpdateState::ReadyToRestart;
                Ok(staged_path)
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&staged_path).await;
                let mut g = self.inner.lock().unwrap();
                if matches!(e, UpdateError::Verification(_)) {
                    let count = match &g.failed_attempts {
                        Some((v, n)) if v == &manifest.version => n.saturating_add(1),
                        _ => 1,
                    };
                    g.failed_attempts = Some((manifest.version.clone(), count));
                }
                g.status.state = UpdateState::Error;
                g.status.error = Some(e.to_string());
                Err(e)
            }
        }
    }

    async fn stream_and_verify(
        &self,
        url: &Url,
        expected_sha256: &str,
        dest: &Path,
    ) -> Result<(), UpdateError> {
        let resp = self
            .http
            .get(url.clone())
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|e| UpdateError::Network(reborn_core::redact(&e.without_url().to_string())))?;
        if !resp.status().is_success() {
            return Err(UpdateError::Network(format!(
                "HTTP {}",
                resp.status().as_u16()
            )));
        }
        let total = resp.content_length();
        if let Some(t) = total
            && t > MAX_BINARY_BYTES
        {
            return Err(UpdateError::Verification(
                "artifact exceeds 512 MiB limit".into(),
            ));
        }
        {
            let mut g = self.inner.lock().unwrap();
            g.status.total_bytes = total;
        }

        let mut file = tokio::fs::File::create(dest).await?;
        let mut hasher = sha2::Sha256::new();
        let mut downloaded = 0u64;
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| {
                UpdateError::Network(reborn_core::redact(&e.without_url().to_string()))
            })?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > MAX_BINARY_BYTES {
                return Err(UpdateError::Verification(
                    "artifact exceeds 512 MiB limit".into(),
                ));
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
            let mut g = self.inner.lock().unwrap();
            g.status.downloaded_bytes = downloaded;
        }
        file.flush().await?;
        file.sync_all().await?;
        drop(file);

        let actual = data_encoding::HEXLOWER.encode(&hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected_sha256.trim()) {
            return Err(UpdateError::Verification(format!(
                "SHA-256 mismatch (expected {}, got {actual})",
                expected_sha256.trim()
            )));
        }
        Ok(())
    }

    /// Downloads (if needed), verifies, replaces the binary, and restarts in place.
    pub async fn apply_and_restart_now(&self) -> Result<(), UpdateError> {
        let staged = self.download_and_stage().await?;
        {
            let mut g = self.inner.lock().unwrap();
            g.status.state = UpdateState::Restarting;
        }
        install::apply_and_restart(&self.install.strategy, &staged)?;
        Ok(())
    }

    /// Downloads and verifies now, then schedules the binary swap + restart
    /// after `delay` so an HTTP/IPC caller receives its `200 OK` response first.
    pub async fn prepare_and_schedule_restart(
        self: &Arc<Self>,
        delay: Duration,
    ) -> Result<UpdateStatus, UpdateError> {
        let staged = self.download_and_stage().await?;
        let status = {
            let mut g = self.inner.lock().unwrap();
            g.status.state = UpdateState::Restarting;
            g.status.clone()
        };
        let strategy = self.install.strategy.clone();
        let this = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Err(e) = install::apply_and_restart(&strategy, &staged) {
                tracing::error!(error = %e, "failed to apply update and restart");
                let mut g = this.inner.lock().unwrap();
                g.status.state = UpdateState::Error;
                g.status.error = Some(e.to_string());
            }
        });
        Ok(status)
    }

    /// Spawns the automatic background update loop.
    ///
    /// Checks shortly after startup, periodically with jitter, and whenever
    /// woken via [`Updater::trigger_check`]. When an update is available and
    /// `auto_update_enabled`, downloads and verifies it (including pre-swap
    /// self-check), raises [`Updater::update_ready_flag`] so the worker drains
    /// after its current job without claiming another, waits until `is_idle()`
    /// returns `true`, and restarts automatically.
    pub fn spawn_auto_loop<F>(
        self: &Arc<Self>,
        is_idle: F,
        stop: CancellationToken,
    ) -> tokio::task::JoinHandle<()>
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            // Delay removing `.reborn-old` until this process has stayed alive
            // for 60 s so a backup remains on disk if a new build crashes early.
            let cleanup_stop = stop.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {
                        install::cleanup_old_binary();
                    }
                    _ = cleanup_stop.cancelled() => {}
                }
            });
            // Short initial delay so startup stays fast and responsive.
            let initial_delay = Duration::from_secs(15);
            tokio::select! {
                _ = tokio::time::sleep(initial_delay) => {}
                _ = this.wake.notified() => {}
                _ = stop.cancelled() => return,
            }
            let min_wake_gap = Duration::from_secs(60);
            let mut last_check: Option<Instant> = None;
            loop {
                let enabled = this.status().auto_update_enabled;
                if enabled {
                    last_check = Some(Instant::now());
                    match this.check_now().await {
                        Ok(st)
                            if matches!(
                                st.state,
                                UpdateState::Available | UpdateState::ReadyToRestart
                            ) && st.can_self_update =>
                        {
                            let skip_failed = {
                                let g = this.inner.lock().unwrap();
                                g.failed_attempts.as_ref().is_some_and(|(v, n)| {
                                    Some(v.as_str()) == st.latest_version.as_deref() && *n >= 2
                                })
                            };
                            if skip_failed {
                                tracing::warn!(
                                    version = ?st.latest_version,
                                    "skipping auto-update for version that previously failed verification"
                                );
                            } else {
                                tracing::info!(
                                    current = %st.current_version,
                                    latest = ?st.latest_version,
                                    "downloading automatic update in background"
                                );
                                if let Ok(staged) = this.download_and_stage().await {
                                    tracing::info!(
                                        latest = ?st.latest_version,
                                        "update verified; draining active job before restart"
                                    );
                                    this.update_ready.store(true, Ordering::Release);
                                    loop {
                                        if stop.is_cancelled() {
                                            this.update_ready.store(false, Ordering::Release);
                                            return;
                                        }
                                        if !this.status().auto_update_enabled {
                                            this.update_ready.store(false, Ordering::Release);
                                            break;
                                        }
                                        if is_idle() {
                                            tracing::info!(
                                                "worker idle; applying update and restarting"
                                            );
                                            {
                                                let mut g = this.inner.lock().unwrap();
                                                g.status.state = UpdateState::Restarting;
                                            }
                                            if let Err(e) = install::apply_and_restart(
                                                &this.install.strategy,
                                                &staged,
                                            ) {
                                                tracing::error!(
                                                    error = %e,
                                                    "auto-update restart failed"
                                                );
                                                this.update_ready.store(false, Ordering::Release);
                                                let mut g = this.inner.lock().unwrap();
                                                if let Some(ver) = st.latest_version.clone() {
                                                    let count = match &g.failed_attempts {
                                                        Some((v, n)) if v == &ver => {
                                                            n.saturating_add(1)
                                                        }
                                                        _ => 1,
                                                    };
                                                    g.failed_attempts = Some((ver, count));
                                                }
                                                g.status.state = UpdateState::Error;
                                                g.status.error = Some(e.to_string());
                                            }
                                            break;
                                        }
                                        tokio::select! {
                                            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                                            _ = stop.cancelled() => {
                                                this.update_ready.store(false, Ordering::Release);
                                                return;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            tracing::debug!(error = %e, "background update check failed");
                        }
                    }
                }
                // Deterministic-ish jitter (0..3 min) to avoid thundering herd
                // while propagating hotfixes quickly.
                let jitter_secs = (u64::from(std::process::id()) * 37) % 180;
                let wait = this.cfg.check_interval + Duration::from_secs(jitter_secs);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = this.wake.notified() => {
                        if let Some(prev) = last_check {
                            let elapsed = prev.elapsed();
                            if elapsed < min_wake_gap {
                                tokio::select! {
                                    _ = tokio::time::sleep(min_wake_gap - elapsed) => {}
                                    _ = stop.cancelled() => return,
                                }
                            }
                        }
                    }
                    _ = stop.cancelled() => return,
                }
            }
        })
    }
}

fn validate_archive_member(component: Component, member: &str) -> Result<(), UpdateError> {
    if member.is_empty()
        || member.contains('/')
        || member.contains('\\')
        || member.contains('\0')
        || member == "."
        || member == ".."
    {
        return Err(UpdateError::Manifest(format!(
            "invalid archive member name {member:?}"
        )));
    }
    let allowed = match component {
        Component::Cli => matches!(member, "reborn" | "reborn.exe"),
        Component::Coordinator => matches!(member, "reborn-coordinator" | "reborn-coordinator.exe"),
        Component::Desktop => false,
    };
    if !allowed {
        return Err(UpdateError::Manifest(format!(
            "unexpected archive member {member:?} for {component:?}"
        )));
    }
    Ok(())
}

fn extract_binary_from_archive(
    archive_path: &Path,
    url_path_lower: &str,
    member: &str,
    dest: &Path,
) -> Result<(), UpdateError> {
    use std::io::Read;

    if url_path_lower.ends_with(".tar.gz") || url_path_lower.ends_with(".tgz") {
        let file = std::fs::File::open(archive_path)?;
        let gz = flate2::read::GzDecoder::new(file);
        let mut archive = tar::Archive::new(gz);
        let entries = archive
            .entries()
            .map_err(|e| UpdateError::Verification(format!("invalid tar.gz archive: {e}")))?;
        for entry in entries {
            let entry =
                entry.map_err(|e| UpdateError::Verification(format!("invalid tar entry: {e}")))?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry
                .path()
                .map_err(|e| UpdateError::Verification(format!("invalid tar entry path: {e}")))?;
            let raw = path.to_string_lossy();
            let norm = raw.strip_prefix("./").unwrap_or(&raw);
            if norm == member {
                let mut out = std::fs::File::create(dest)?;
                let copied = std::io::copy(&mut entry.take(MAX_BINARY_BYTES + 1), &mut out)?;
                if copied == 0 {
                    return Err(UpdateError::Verification(format!(
                        "archive member {member:?} is empty"
                    )));
                }
                if copied > MAX_BINARY_BYTES {
                    return Err(UpdateError::Verification(
                        "extracted binary exceeds 512 MiB limit".into(),
                    ));
                }
                out.sync_all()?;
                return Ok(());
            }
        }
        return Err(UpdateError::Verification(format!(
            "archive does not contain {member:?}"
        )));
    }

    if url_path_lower.ends_with(".zip") {
        let file = std::fs::File::open(archive_path)?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| UpdateError::Verification(format!("invalid zip archive: {e}")))?;
        let entry = archive.by_name(member).map_err(|_| {
            UpdateError::Verification(format!("archive does not contain {member:?}"))
        })?;
        if !entry.is_file() {
            return Err(UpdateError::Verification(format!(
                "archive member {member:?} is not a regular file"
            )));
        }
        let mut out = std::fs::File::create(dest)?;
        let copied = std::io::copy(&mut entry.take(MAX_BINARY_BYTES + 1), &mut out)?;
        if copied == 0 {
            return Err(UpdateError::Verification(format!(
                "archive member {member:?} is empty"
            )));
        }
        if copied > MAX_BINARY_BYTES {
            return Err(UpdateError::Verification(
                "extracted binary exceeds 512 MiB limit".into(),
            ));
        }
        out.sync_all()?;
        return Ok(());
    }

    Err(UpdateError::Manifest(format!(
        "unsupported archive extension in {url_path_lower:?}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};

    // The staged "binary" is a shell script that the pre-swap self-check runs
    // with `--version`; Windows cannot launch it (os error 216). Signature
    // handling is covered on every platform by
    // `signature_from_another_key_is_rejected_before_download`.
    #[cfg(unix)]
    #[tokio::test]
    async fn full_signed_manifest_download_verify_and_stage() {
        let kp = crypto::generate_keypair().unwrap();
        let payload = b"#!/bin/sh\necho reborn 0.2.0\n".to_vec();
        let sha = data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(&payload));
        let target_key = "linux-x86_64-cli";
        let sig =
            crypto::sign_artifact(&kp.private_key_pkcs8_hex, target_key, "0.2.0", &sha).unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bin_url = format!("http://{addr}/bin");

        let mut targets = BTreeMap::new();
        targets.insert(
            target_key.to_string(),
            TargetArtifact {
                url: bin_url.clone(),
                sha256: sha.clone(),
                signature: Some(sig),
            },
        );
        let manifest = ReleaseManifest {
            version: "0.2.0".into(),
            pub_date: Some("2026-12-05T00:00:00Z".into()),
            notes: Some("Auto-update test".into()),
            release_url: Some("https://github.com/sl13-dev/reborn/releases/tag/v0.2.0".into()),
            targets,
            archives: BTreeMap::new(),
        };
        let manifest_json = serde_json::to_vec(&manifest).unwrap();
        let app = Router::new()
            .route(
                "/latest.json",
                get(move || async move { manifest_json.clone() }),
            )
            .route("/bin", get(move || async move { payload.clone() }));
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let target_bin = dir.path().join("reborn");
        std::fs::write(&target_bin, b"old-binary").unwrap();

        let updater = Updater::new(UpdaterConfig {
            component: Component::Cli,
            current_version: "0.1.14".into(),
            manifest_url: format!("http://{addr}/latest.json"),
            public_key_hex: Some(kp.public_key_hex.clone()),
            auto_update: true,
            policy: NetPolicy::LOCAL_TESTING,
            check_interval: Duration::from_secs(60),
            install_override: Some(InstallInfo {
                target_key: target_key.into(),
                strategy: InstallStrategy::ReplaceBinary {
                    target_path: target_bin.clone(),
                },
                stage_dir: dir.path().to_path_buf(),
            }),
        })
        .unwrap();

        let st = updater.check_now().await.unwrap();
        assert_eq!(st.state, UpdateState::Available);
        assert_eq!(st.latest_version.as_deref(), Some("0.2.0"));

        let staged = updater.download_and_stage().await.unwrap();
        assert_eq!(updater.status().state, UpdateState::ReadyToRestart);
        install::replace_binary_on_disk(&staged, &target_bin).unwrap();
        assert_eq!(
            std::fs::read(&target_bin).unwrap(),
            b"#!/bin/sh\necho reborn 0.2.0\n"
        );

        // Tampered signature must be rejected before touching disk.
        let other_kp = crypto::generate_keypair().unwrap();
        let bad_updater = Updater::new(UpdaterConfig {
            component: Component::Cli,
            current_version: "0.1.14".into(),
            manifest_url: format!("http://{addr}/latest.json"),
            public_key_hex: Some(other_kp.public_key_hex),
            auto_update: true,
            policy: NetPolicy::LOCAL_TESTING,
            check_interval: Duration::from_secs(60),
            install_override: Some(InstallInfo {
                target_key: target_key.into(),
                strategy: InstallStrategy::ReplaceBinary {
                    target_path: target_bin,
                },
                stage_dir: dir.path().to_path_buf(),
            }),
        })
        .unwrap();
        assert!(bad_updater.download_and_stage().await.is_err());

        srv.abort();
    }

    /// Runs on every platform: the signature is checked before anything is
    /// downloaded or launched, so no executable payload is needed.
    #[tokio::test]
    async fn signature_from_another_key_is_rejected_before_download() {
        let signer = crypto::generate_keypair().unwrap();
        let trusted = crypto::generate_keypair().unwrap();
        let payload = b"not-launched".to_vec();
        let sha = data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(&payload));
        let target_key = "linux-x86_64-cli";
        let sig = crypto::sign_artifact(&signer.private_key_pkcs8_hex, target_key, "0.2.0", &sha)
            .unwrap();
        // The genuine signer's key accepts it; a different trusted key does not.
        assert!(
            crypto::verify_artifact(&signer.public_key_hex, target_key, "0.2.0", &sha, &sig)
                .is_ok()
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut targets = BTreeMap::new();
        targets.insert(
            target_key.to_string(),
            TargetArtifact {
                url: format!("http://{addr}/bin"),
                sha256: sha,
                signature: Some(sig),
            },
        );
        let manifest_json = serde_json::to_vec(&ReleaseManifest {
            version: "0.2.0".into(),
            pub_date: None,
            notes: None,
            release_url: None,
            targets,
            archives: BTreeMap::new(),
        })
        .unwrap();
        let downloads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits = Arc::clone(&downloads);
        let app = Router::new()
            .route(
                "/latest.json",
                get(move || async move { manifest_json.clone() }),
            )
            .route(
                "/bin",
                get(move || {
                    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let body = payload.clone();
                    async move { body }
                }),
            );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let target_bin = dir.path().join("reborn");
        std::fs::write(&target_bin, b"old-binary").unwrap();
        let updater = Updater::new(UpdaterConfig {
            component: Component::Cli,
            current_version: "0.1.14".into(),
            manifest_url: format!("http://{addr}/latest.json"),
            public_key_hex: Some(trusted.public_key_hex),
            auto_update: true,
            policy: NetPolicy::LOCAL_TESTING,
            check_interval: Duration::from_secs(60),
            install_override: Some(InstallInfo {
                target_key: target_key.into(),
                strategy: InstallStrategy::ReplaceBinary {
                    target_path: target_bin.clone(),
                },
                stage_dir: dir.path().to_path_buf(),
            }),
        })
        .unwrap();

        let st = updater.check_now().await.unwrap();
        assert_eq!(st.state, UpdateState::Available);
        let err = updater.download_and_stage().await.unwrap_err();
        assert!(matches!(err, UpdateError::Verification(_)), "{err}");
        assert_eq!(downloads.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&target_bin).unwrap(), b"old-binary");

        srv.abort();
    }

    #[test]
    fn resolve_public_key_ignores_empty_or_whitespace_values() {
        assert_eq!(resolve_public_key(None, Some("")), None);
        assert_eq!(resolve_public_key(Some("  ".into()), Some(" \t ")), None);
        assert_eq!(
            resolve_public_key(Some("".into()), Some("abcd")),
            Some("abcd".into())
        );
        assert_eq!(
            resolve_public_key(Some("ef01".into()), Some("abcd")),
            Some("ef01".into())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn broken_staged_binary_fails_self_check_without_touching_target() {
        let payload = b"#!/bin/sh\nexit 1\n".to_vec();
        let sha = data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(&payload));
        let target_key = "linux-x86_64-cli";

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut targets = BTreeMap::new();
        targets.insert(
            target_key.to_string(),
            TargetArtifact {
                url: format!("http://{addr}/bin"),
                sha256: sha,
                signature: None,
            },
        );
        let manifest_json = serde_json::to_vec(&ReleaseManifest {
            version: "0.2.0".into(),
            pub_date: None,
            notes: None,
            release_url: None,
            targets,
            archives: BTreeMap::new(),
        })
        .unwrap();
        let app = Router::new()
            .route(
                "/latest.json",
                get(move || async move { manifest_json.clone() }),
            )
            .route("/bin", get(move || async move { payload.clone() }));
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let target_bin = dir.path().join("reborn");
        std::fs::write(&target_bin, b"good-binary").unwrap();

        let updater = Updater::new(UpdaterConfig {
            component: Component::Cli,
            current_version: "0.1.17".into(),
            manifest_url: format!("http://{addr}/latest.json"),
            public_key_hex: None,
            auto_update: true,
            policy: NetPolicy::LOCAL_TESTING,
            check_interval: Duration::from_secs(60),
            install_override: Some(InstallInfo {
                target_key: target_key.into(),
                strategy: InstallStrategy::ReplaceBinary {
                    target_path: target_bin.clone(),
                },
                stage_dir: dir.path().to_path_buf(),
            }),
        })
        .unwrap();

        let err = updater.download_and_stage().await.unwrap_err();
        assert!(matches!(err, UpdateError::Verification(_)));
        assert_eq!(std::fs::read(&target_bin).unwrap(), b"good-binary");
        assert_eq!(
            updater.inner.lock().unwrap().failed_attempts,
            Some(("0.2.0".into(), 1))
        );

        srv.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn signed_tar_gz_and_zip_archives_extract_and_verify() {
        use std::io::Write;

        let kp = crypto::generate_keypair().unwrap();
        let cli_payload = b"#!/bin/sh\necho reborn 0.2.0\n".to_vec();
        let coord_payload = b"#!/bin/sh\necho reborn-coordinator 0.2.0\n".to_vec();

        // Build a .tar.gz containing both reborn and reborn-coordinator.
        let mut tar_gz_bytes = Vec::new();
        {
            let gz =
                flate2::write::GzEncoder::new(&mut tar_gz_bytes, flate2::Compression::default());
            let mut builder = tar::Builder::new(gz);
            for (name, data) in [
                ("reborn", &cli_payload),
                ("reborn-coordinator", &coord_payload),
            ] {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(data.len() as u64);
                hdr.set_mode(0o755);
                hdr.set_cksum();
                builder
                    .append_data(&mut hdr, name, data.as_slice())
                    .unwrap();
            }
            builder.into_inner().unwrap().finish().unwrap();
        }
        let tar_sha = data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(&tar_gz_bytes));

        // Build a .zip containing reborn.exe.
        let mut zip_bytes = Vec::new();
        {
            let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            zw.start_file("reborn.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(&cli_payload).unwrap();
            zw.finish().unwrap();
        }
        let zip_sha = data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(&zip_bytes));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let tar_sig = crypto::sign_archive_artifact(
            &kp.private_key_pkcs8_hex,
            "linux-x86_64-cli",
            "0.2.0",
            "reborn",
            &tar_sha,
        )
        .unwrap();
        let zip_sig = crypto::sign_archive_artifact(
            &kp.private_key_pkcs8_hex,
            "windows-x86_64-cli",
            "0.2.0",
            "reborn.exe",
            &zip_sha,
        )
        .unwrap();

        let mut archives = BTreeMap::new();
        archives.insert(
            "linux-x86_64-cli".into(),
            ArchiveArtifact {
                url: format!("http://{addr}/reborn-cli_0.2.0_linux-x64.tar.gz"),
                sha256: tar_sha,
                member: "reborn".into(),
                signature: Some(tar_sig),
            },
        );
        archives.insert(
            "windows-x86_64-cli".into(),
            ArchiveArtifact {
                url: format!("http://{addr}/reborn-cli_0.2.0_windows-x64.zip"),
                sha256: zip_sha,
                member: "reborn.exe".into(),
                signature: Some(zip_sig),
            },
        );
        let manifest_json = serde_json::to_vec(&ReleaseManifest {
            version: "0.2.0".into(),
            pub_date: None,
            notes: None,
            release_url: None,
            targets: BTreeMap::new(),
            archives,
        })
        .unwrap();

        let app = Router::new()
            .route(
                "/latest.json",
                get(move || async move { manifest_json.clone() }),
            )
            .route(
                "/reborn-cli_0.2.0_linux-x64.tar.gz",
                get(move || async move { tar_gz_bytes.clone() }),
            )
            .route(
                "/reborn-cli_0.2.0_windows-x64.zip",
                get(move || async move { zip_bytes.clone() }),
            );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let target_bin = dir.path().join("reborn");
        std::fs::write(&target_bin, b"old").unwrap();

        // 1. .tar.gz extraction + verification
        let updater = Updater::new(UpdaterConfig {
            component: Component::Cli,
            current_version: "0.1.17".into(),
            manifest_url: format!("http://{addr}/latest.json"),
            public_key_hex: Some(kp.public_key_hex.clone()),
            auto_update: true,
            policy: NetPolicy::LOCAL_TESTING,
            check_interval: Duration::from_secs(60),
            install_override: Some(InstallInfo {
                target_key: "linux-x86_64-cli".into(),
                strategy: InstallStrategy::ReplaceBinary {
                    target_path: target_bin.clone(),
                },
                stage_dir: dir.path().to_path_buf(),
            }),
        })
        .unwrap();
        let staged = updater.download_and_stage().await.unwrap();
        assert_eq!(std::fs::read(&staged).unwrap(), cli_payload);

        // 2. .zip extraction + verification
        let zip_updater = Updater::new(UpdaterConfig {
            component: Component::Cli,
            current_version: "0.1.17".into(),
            manifest_url: format!("http://{addr}/latest.json"),
            public_key_hex: Some(kp.public_key_hex),
            auto_update: true,
            policy: NetPolicy::LOCAL_TESTING,
            check_interval: Duration::from_secs(60),
            install_override: Some(InstallInfo {
                target_key: "windows-x86_64-cli".into(),
                strategy: InstallStrategy::ReplaceBinary {
                    target_path: target_bin,
                },
                stage_dir: dir.path().to_path_buf(),
            }),
        })
        .unwrap();
        let zip_staged = zip_updater.download_and_stage().await.unwrap();
        assert_eq!(std::fs::read(&zip_staged).unwrap(), cli_payload);

        // 3. Path traversal / wrong member is rejected
        assert!(validate_archive_member(Component::Cli, "../reborn").is_err());
        assert!(validate_archive_member(Component::Cli, "reborn-coordinator").is_err());
        assert!(validate_archive_member(Component::Desktop, "reborn").is_err());

        srv.abort();
    }
}
