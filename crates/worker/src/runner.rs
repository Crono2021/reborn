//! Standalone mode: link → AllDebrid → engine → NZB + manifest on disk.
//! The same runner executes coordinator jobs (the coordinator only supplies
//! the link and receives the NZB).

use crate::config::{Paths, UsenetProfile, WorkerConfig, write_private};
use crate::nzb_source::NzbFetch;
use crate::schedule::{Availability, Scheduler};
use crate::secrets::{SecretStore, names};
use reborn_core::Secret;
use reborn_nntp::NntpConfig;
use reborn_provider_alldebrid::{AllDebridConfig, AllDebridProvider};
use reborn_providers::net_guard::{NetPolicy, guarded_client};
use reborn_providers::{ByteSource, ResolvedLink, SourceError, SourceFile, SourceProvider};
use reborn_transfer::ConnectionSplit;
use reborn_transfer::engine::FileInput;
use reborn_transfer::*;
use sha2::Digest;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const NZBINDEX_DOWNLOAD: &str = "https://nzbindex.com/download/";

enum LinkSource {
    AllDebrid(AllDebridProvider),
    Usenet(Vec<Arc<dyn ByteSource>>),
}

impl LinkSource {
    async fn open(
        &self,
        link: &ResolvedLink,
        index: usize,
    ) -> Result<Arc<dyn ByteSource>, SourceError> {
        match self {
            Self::AllDebrid(provider) => Ok(Arc::from(provider.open_file(link, index).await?)),
            Self::Usenet(sources) => Ok(sources[index].clone()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("not configured: {0}")]
    NotConfigured(String),
    #[error("account problem, worker stopped: {0}")]
    AccountProblem(String),
    #[error("source: {0}")]
    Source(#[from] SourceError),
    #[error("transfer: {0}")]
    Transfer(#[from] TransferError),
    #[error("secrets: {0}")]
    Secrets(#[from] crate::secrets::SecretError),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

impl WorkerError {
    pub fn is_account_problem(&self) -> bool {
        match self {
            WorkerError::AccountProblem(_) => true,
            WorkerError::Source(e) => e.is_account_problem(),
            WorkerError::Transfer(e) => e.is_account_problem(),
            _ => false,
        }
    }

    /// The job can never succeed, whichever worker tries it.
    pub fn is_permanent(&self) -> bool {
        match self {
            WorkerError::Source(e) => e.is_permanent(),
            WorkerError::Transfer(e) => e.is_permanent(),
            _ => false,
        }
    }
}

/// Test hooks: point AllDebrid at a mock and relax the network policy.
#[derive(Debug, Clone)]
pub struct Overrides {
    pub alldebrid_base_url: Option<String>,
    pub policy: NetPolicy,
    pub retry_base: Duration,
    pub schedule_tick: Duration,
    /// Post-upload check pauses (`None`: the production defaults).
    pub verify_grace: Option<Vec<Duration>>,
    /// Age before an article is checked while posting (`None`: default).
    pub verify_min_age: Option<Duration>,
}

impl Default for Overrides {
    fn default() -> Self {
        Self {
            alldebrid_base_url: None,
            policy: NetPolicy::STRICT,
            retry_base: Duration::from_secs(15),
            schedule_tick: Duration::from_secs(15),
            verify_grace: None,
            verify_min_age: None,
        }
    }
}

pub struct WorkerContext {
    pub paths: Paths,
    pub config: WorkerConfig,
    pub secrets: Arc<dyn SecretStore>,
    pub limits: Arc<Limits>,
    pub store: CheckpointStore,
    pub scheduler: Arc<tokio::sync::Mutex<Scheduler>>,
    /// Simultaneous transfers allowed (`limits.max_concurrent_jobs`, default 1).
    pub job_slots: Arc<tokio::sync::Semaphore>,
    pub overrides: Overrides,
    /// Last error, coordinator contact, network figures (shared on reload).
    pub status: Arc<crate::status::RuntimeStatus>,
}

/// Live view of a running job (UI, coordinator heartbeats).
#[derive(Default)]
pub struct RunObserver {
    pub progress: std::sync::Mutex<Vec<Arc<Progress>>>,
    /// Provider content id after resolving (e.g. `btih:…`). Not a file hash.
    pub source_id: std::sync::Mutex<Option<String>>,
    pub files: std::sync::Mutex<Vec<(String, Option<u64>)>>,
    /// True while waiting for a free transfer slot.
    pub queued: std::sync::atomic::AtomicBool,
}

impl RunObserver {
    pub fn totals(&self) -> reborn_transfer::ProgressSnapshot {
        let v = self.progress.lock().unwrap();
        let mut t = reborn_transfer::ProgressSnapshot::default();
        for p in v.iter() {
            let s = p.snapshot();
            t.total_bytes += s.total_bytes;
            t.total_segments += s.total_segments;
            t.bytes_downloaded += s.bytes_downloaded;
            t.bytes_uploaded += s.bytes_uploaded;
            t.bytes_confirmed += s.bytes_confirmed;
            t.segments_confirmed += s.segments_confirmed;
            t.segments_skipped += s.segments_skipped;
            t.post_retries += s.post_retries;
            t.connections_open += s.connections_open;
        }
        t
    }
}

/// Accounts one job uses (see [`WorkerContext::plan_accounts`]).
struct AccountPlan {
    accounts: Vec<engine::PostAccount>,
    split: Option<Arc<ConnectionSplit>>,
    fetch: Option<NzbFetch>,
    verify: Option<verify::VerifyTarget>,
    newsgroups: Vec<String>,
    segment_size: u64,
}

#[derive(Debug, Clone)]
pub struct JobResult {
    pub job_id: String,
    pub nzb_path: PathBuf,
    pub manifest_path: PathBuf,
    pub outcome: JobOutcome,
}

/// Stable 128-bit hex id from parts.
pub fn stable_id(parts: &[&str]) -> String {
    let mut h = sha2::Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    data_encoding::HEXLOWER.encode(&h.finalize()[..16])
}

impl WorkerContext {
    pub fn open(
        paths: Paths,
        config: WorkerConfig,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self, WorkerError> {
        std::fs::create_dir_all(&paths.data_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&paths.data_dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let store = CheckpointStore::open(&paths.checkpoint_db())
            .map_err(|e| WorkerError::Other(e.to_string()))?;
        let limits = Arc::new(Limits::new(config.limits.download, config.limits.upload));
        let scheduler = Scheduler::load(config.schedule.clone(), &paths.counters_file());
        let slots = config.limits.max_concurrent_jobs.max(1);
        Ok(Self {
            paths,
            config,
            secrets,
            limits,
            store,
            scheduler: Arc::new(tokio::sync::Mutex::new(scheduler)),
            job_slots: Arc::new(tokio::sync::Semaphore::new(slots)),
            overrides: Overrides::default(),
            status: Arc::default(),
        })
    }

    pub fn alldebrid(&self) -> Result<AllDebridProvider, WorkerError> {
        let key = self
            .secrets
            .get(names::ALLDEBRID_API_KEY)?
            .ok_or_else(|| WorkerError::NotConfigured("AllDebrid API key".into()))?;
        let mut cfg = AllDebridConfig::new(key);
        if let Some(b) = &self.overrides.alldebrid_base_url {
            cfg.base_url = b.clone();
        }
        cfg.policy = self.overrides.policy;
        Ok(AllDebridProvider::new(cfg)?)
    }

    pub fn profile(&self) -> Result<&UsenetProfile, WorkerError> {
        self.config
            .active_profile()
            .ok_or_else(|| WorkerError::NotConfigured("Usenet profile".into()))
    }

    pub fn nntp_config(&self, p: &UsenetProfile) -> Result<NntpConfig, WorkerError> {
        let mut c = NntpConfig::new(&p.host, p.port, p.tls);
        c.ca_pem = p.ca_pem.clone();
        if let Some(u) = &p.username {
            let pass = self
                .secrets
                .get(&names::usenet_password(&p.name))?
                .ok_or_else(|| {
                    WorkerError::NotConfigured(format!("password for Usenet profile '{}'", p.name))
                })?;
            c = c.with_credentials(u, pass);
        }
        Ok(c)
    }

    /// Connections of `p` one job may open: the profile's share of the
    /// account, divided between the transfers that may run at once (they
    /// all use the same account).
    fn job_connections(&self, p: &UsenetProfile) -> usize {
        (p.connections() / self.config.limits.max_concurrent_jobs.max(1)).max(1)
    }

    /// Which jobs this worker can fetch, from its configuration: `(NZBs,
    /// hoster links)`. NZBs need a Usenet source profile; hoster links an
    /// AllDebrid key.
    pub fn source_capabilities(&self) -> (bool, bool) {
        let nzb = self.config.accepts_nzb_links() && self.config.source_profile().is_some();
        let hoster = self.config.accepts_hoster_links()
            && matches!(self.secrets.get(names::ALLDEBRID_API_KEY), Ok(Some(_)));
        (nzb, hoster)
    }

    /// Profile NZB articles are downloaded from.
    pub fn source_profile(&self) -> Result<&UsenetProfile, WorkerError> {
        self.config
            .source_profile()
            .ok_or_else(|| WorkerError::NotConfigured("Usenet source profile".into()))
    }

    /// How one job uses the Usenet accounts: who posts with how many
    /// connections, how NZB articles are fetched and where uploads are
    /// checked.
    ///
    /// * Upload accounts all post at once (their connections add up).
    /// * An NZB job that downloads from an upload account shares it: alone
    ///   it is split adaptively (D35); next to other upload accounts it
    ///   gives half its connections to the download.
    /// * The check runs only with a download account. A download account
    ///   that is not an upload account checks in the background while the
    ///   job posts (and proves propagation); otherwise the check runs when
    ///   posting ends, on the connections the posters freed.
    fn plan_accounts(&self, nzb_job: bool) -> Result<AccountPlan, WorkerError> {
        let uploads = self.config.upload_profiles();
        if uploads.is_empty() {
            return Err(WorkerError::NotConfigured("Usenet upload profile".into()));
        }
        let source = if nzb_job {
            Some(self.source_profile()?)
        } else {
            None
        };
        let mut post: Vec<(&UsenetProfile, usize)> = uploads
            .iter()
            .map(|p| (*p, self.job_connections(p)))
            .collect();
        let shared = source.and_then(|s| post.iter().position(|(p, _)| p.same_account(s)));
        let mut split = None;
        let mut fetch = None;
        match (source, shared) {
            (None, _) => {}
            (Some(_), Some(i)) if post.len() == 1 => {
                let c = post[i].1;
                if c >= 2 {
                    let sp = ConnectionSplit::adaptive(c);
                    fetch = Some(NzbFetch::with_split(Arc::clone(&sp)));
                    split = Some(sp);
                } else {
                    fetch = Some(NzbFetch::SEQUENTIAL);
                }
            }
            (Some(_), Some(i)) => {
                let c = post[i].1;
                let down = (c - c / 2).max(1);
                if c / 2 == 0 {
                    post.remove(i);
                } else {
                    post[i].1 = c / 2;
                }
                fetch = Some(NzbFetch {
                    connections: down,
                    pipeline: crate::nzb_source::DEFAULT_PIPELINE,
                    split: None,
                });
            }
            (Some(src), None) => {
                fetch = Some(NzbFetch {
                    connections: self.job_connections(src),
                    pipeline: crate::nzb_source::DEFAULT_PIPELINE,
                    split: None,
                });
            }
        }
        let verify = self.plan_verify(&uploads, source, fetch.as_mut())?;
        let accounts = post
            .into_iter()
            .map(|(p, connections)| {
                Ok(engine::PostAccount {
                    nntp: self.nntp_config(p)?,
                    connections,
                })
            })
            .collect::<Result<Vec<_>, WorkerError>>()?;
        Ok(AccountPlan {
            accounts,
            split,
            fetch,
            verify,
            newsgroups: uploads[0].newsgroups.clone(),
            segment_size: uploads[0].segment_size.0,
        })
    }

    /// Where uploads are checked (see [`Self::plan_accounts`]). A background
    /// check on the NZB source account takes its connections from the fetch.
    fn plan_verify(
        &self,
        uploads: &[&UsenetProfile],
        source: Option<&UsenetProfile>,
        fetch: Option<&mut NzbFetch>,
    ) -> Result<Option<verify::VerifyTarget>, WorkerError> {
        /// Connections a background check uses. Slow backbones answer ~100
        /// `STAT`/s per connection; four keep up with ~400 segments/s
        /// (~280 MB/s of 700 KB articles) without touching the upload.
        const BACKGROUND_CONNECTIONS: usize = 4;
        let downloads = self.config.download_profiles();
        let separate = downloads
            .iter()
            .find(|d| !uploads.iter().any(|u| u.same_account(d)));
        let (profile, background, connections) = match separate {
            Some(d) => {
                let mut c = BACKGROUND_CONNECTIONS.min(self.job_connections(d));
                if let (Some(src), Some(f)) = (source, fetch)
                    && src.same_account(d)
                    && f.split.is_none()
                {
                    // Same account as the NZB download: share its limit.
                    c = c.min(f.connections.saturating_sub(1)).max(1);
                    f.connections = f.connections.saturating_sub(c).max(1);
                }
                (*d, true, c)
            }
            None => match downloads.first() {
                // Shares an upload account: runs after posting, on the
                // connections the posters freed.
                Some(d) => (*d, false, self.job_connections(d)),
                None => return Ok(None),
            },
        };
        Ok(Some(verify::VerifyTarget {
            nntp: self.nntp_config(profile)?,
            connections,
            cross_server: background,
            background,
            min_age: self
                .overrides
                .verify_min_age
                .unwrap_or(verify::VerifyTarget::DEFAULT_MIN_AGE),
            grace: self
                .overrides
                .verify_grace
                .clone()
                .unwrap_or_else(|| verify::VerifyTarget::DEFAULT_GRACE.to_vec()),
        }))
    }

    fn engine(&self, plan: &AccountPlan, par2_allowed: bool) -> Result<Engine, WorkerError> {
        let cfg = EngineConfig {
            segment_size: plan.segment_size,
            buffer_budget: self.config.limits.buffer_budget.0,
            nntp_connections: plan.accounts.iter().map(|a| a.connections).sum(),
            newsgroups: plan.newsgroups.clone(),
            split: plan.split.clone(),
            obfuscation: self.config.obfuscation,
            par2: if par2_allowed {
                self.config.par2
            } else {
                reborn_transfer::Par2Config::disabled()
            },
            ..Default::default()
        };
        Ok(Engine::with_accounts(
            cfg,
            plan.accounts.clone(),
            self.store.clone(),
            Arc::clone(&self.limits),
        )?
        .with_verifier(plan.verify.clone()))
    }

    pub fn output_dir(&self) -> PathBuf {
        self.config
            .output_dir
            .clone()
            .unwrap_or_else(|| self.paths.default_output_dir())
    }

    /// Current availability according to breaks/quotas/schedule.
    pub async fn availability(&self) -> Availability {
        self.scheduler
            .lock()
            .await
            .availability(jiff::Timestamp::now())
    }

    /// Transfers every file behind `link`. `max_attempts` limits automatic
    /// resumptions after retryable errors (network, expired URLs, 429).
    pub async fn run_link(
        &self,
        link: &str,
        control: &TransferControl,
        observer: Option<Arc<RunObserver>>,
        max_attempts: u32,
    ) -> Result<JobResult, WorkerError> {
        self.run_link_with_par2_allowed(link, control, observer, max_attempts, true)
            .await
    }

    /// Same as [`Self::run_link`], allowing coordinated runs to disable PAR2
    /// when connected to an older coordinator that does not advertise
    /// `accepts_par2_companions`.
    pub async fn run_link_with_par2_allowed(
        &self,
        link: &str,
        control: &TransferControl,
        observer: Option<Arc<RunObserver>>,
        max_attempts: u32,
        par2_allowed: bool,
    ) -> Result<JobResult, WorkerError> {
        let r = self
            .run_link_inner(link, control, observer, max_attempts, par2_allowed)
            .await;
        match &r {
            Ok(_) => self.status.clear_error(),
            Err(WorkerError::Transfer(TransferError::Cancelled)) => {}
            Err(_) if control.is_cancelled() => {}
            Err(e) => self.status.record_worker_error(e, false),
        }
        r
    }

    async fn run_link_inner(
        &self,
        link: &str,
        control: &TransferControl,
        observer: Option<Arc<RunObserver>>,
        max_attempts: u32,
        par2_allowed: bool,
    ) -> Result<JobResult, WorkerError> {
        // Respect the simultaneous-transfer limit (queued until a slot frees).
        if let Some(o) = &observer {
            o.queued.store(true, Ordering::Relaxed);
        }
        let _slot = tokio::select! {
            p = Arc::clone(&self.job_slots).acquire_owned() => p.map_err(|_| WorkerError::Other("worker shutting down".into()))?,
            _ = control.token().cancelled() => return Err(WorkerError::Transfer(TransferError::Cancelled)),
        };
        if let Some(o) = &observer {
            o.queued.store(false, Ordering::Relaxed);
        }
        let normalized = reborn_provider_alldebrid::normalize_link(link);
        let nzb_link = normalized
            .as_deref()
            .filter(|url| url.starts_with(NZBINDEX_DOWNLOAD));
        // Which accounts post, fetch and check (see `plan_accounts`).
        let plan = self.plan_accounts(nzb_link.is_some())?;
        let engine = self.engine(&plan, par2_allowed)?;
        let (source, resolved) = if let Some(nzb_link) = nzb_link {
            let fetch = plan.fetch.clone().unwrap_or(NzbFetch::SEQUENTIAL);
            tokio::select! {
                result = self.with_retries(max_attempts, || self.resolve_nzb(nzb_link, fetch.clone())) => result?,
                _ = control.token().cancelled() => return Err(WorkerError::Transfer(TransferError::Cancelled)),
            }
        } else {
            let provider = self.alldebrid()?;
            let resolved = self
                .with_retries(max_attempts, || provider.resolve(link))
                .await?;
            (LinkSource::AllDebrid(provider), resolved)
        };
        let job_id = stable_id(&["job", &resolved.normalized_link]);
        let count = resolved.files.len();
        let progress: Vec<Arc<Progress>> =
            (0..count).map(|_| Arc::new(Progress::default())).collect();
        if let Some(o) = &observer {
            *o.progress.lock().unwrap() = progress.clone();
            *o.source_id.lock().unwrap() = resolved.source_id.clone();
            *o.files.lock().unwrap() = resolved
                .files
                .iter()
                .map(|f| (f.name.clone(), f.size))
                .collect();
        }

        let accounted = Arc::new(std::sync::Mutex::new((0u64, 0u64)));
        let started = std::time::Instant::now();
        let supervisor =
            self.spawn_supervisor(control.clone(), progress.clone(), Arc::clone(&accounted));
        let result = async {
            let mut attempt = 0;
            let mut reset_done = false;
            // Size per file: starts as announced by AllDebrid; may be replaced
            // by the size the download server reports (see recovery below).
            let mut sizes: Vec<Option<u64>> = resolved.files.iter().map(|f| f.size).collect();
            let file_id_of = |i: usize, size: u64| {
                stable_id(&["file", &job_id, &i.to_string(), &resolved.files[i].name, &size.to_string()])
            };
            loop {
                let mut inputs = Vec::with_capacity(count);
                for (i, f) in resolved.files.iter().enumerate() {
                    let size = sizes[i].ok_or_else(|| WorkerError::Other(format!("size of '{}' unknown", f.name)))?;
                    let src = source.open(&resolved, i).await?;
                    inputs.push(FileInput {
                        file_id: file_id_of(i, size),
                        job_id: job_id.clone(),
                        file_index: i,
                        file_count: count,
                        original_name: f.name.clone(),
                        path: f.path.clone(),
                        size,
                        source: src,
                    });
                }
                match transfer_job(&engine, &job_id, inputs, control, &progress).await {
                    Ok(o) => return Ok(o),
                    Err(e) if e.is_account_problem() => return Err(WorkerError::AccountProblem(e.to_string())),
                    Err(TransferError::SourceChanged(why))
                        if let LinkSource::AllDebrid(provider) = &source
                        && !reset_done && !control.is_cancelled() => {
                        // Controlled recovery: start the unfinished files over
                        // with fresh Message-IDs; old ones are kept as orphans.
                        reset_done = true;
                        self.status.record_error(
                            crate::status::ErrorKind::SourceChanged,
                            &format!("source content changed: {why}"),
                            true,
                        );
                        tracing::warn!(reason = %why, "source content changed; restarting unfinished files");
                        let job = job_id.clone();
                        let why2 = why.clone();
                        let complete: std::collections::HashSet<String> = self
                            .store
                            .run(move |s| {
                                let mut complete = std::collections::HashSet::new();
                                for f in s.files_of_job(&job)? {
                                    if f.status == reborn_transfer::checkpoint::FileStatus::Complete {
                                        complete.insert(f.file_id);
                                    } else {
                                        s.reset_file(&f.file_id, &format!("source changed: {why2}"))?;
                                    }
                                }
                                Ok(complete)
                            })
                            .await
                            .map_err(|e| WorkerError::Other(e.to_string()))?;
                        // The announced size itself may be what is wrong
                        // (AllDebrid metadata disagreeing with the download
                        // server). For unfinished files, trust the server: a
                        // new size gives a new file id, so the file starts
                        // over cleanly, like the reset above.
                        let mut changed = false;
                        for (i, size) in sizes.iter_mut().enumerate() {
                            if size.is_some_and(|s| complete.contains(&file_id_of(i, s))) {
                                continue;
                            }
                            if let Some(actual) = server_size(provider, &resolved, i).await
                                && Some(actual) != *size
                            {
                                tracing::warn!(
                                    file = i + 1,
                                    announced = ?size,
                                    actual,
                                    "announced size differs from the download server; using the server's"
                                );
                                *size = Some(actual);
                                changed = true;
                            }
                        }
                        if changed && let Some(o) = &observer {
                            *o.files.lock().unwrap() = resolved
                                .files
                                .iter()
                                .zip(&sizes)
                                .map(|(f, s)| (f.name.clone(), *s))
                                .collect();
                        }
                    }
                    Err(e) if e.is_retryable() && attempt + 1 < max_attempts && !control.is_cancelled() => {
                        attempt += 1;
                        tracing::warn!(attempt, error = %e, "transfer interrupted; resuming from checkpoint");
                        self.status.record_worker_error(&WorkerError::Transfer(e), true);
                        tokio::time::sleep(self.overrides.retry_base * attempt).await;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        .await;
        supervisor.abort();
        let outcome = {
            // Account the traffic not yet seen by the supervisor.
            let mut s = self.scheduler.lock().await;
            let tail = started.elapsed().as_secs() % self.overrides.schedule_tick.as_secs().max(1);
            account(&mut s, &progress, &accounted, tail);
            let outcome = result;
            if outcome.is_ok() {
                s.record_job_finished(jiff::Timestamp::now());
            }
            let _ = s.save(&self.paths.counters_file());
            outcome?
        };
        self.export(job_id, outcome)
    }

    async fn resolve_nzb(
        &self,
        link: &str,
        fetch: NzbFetch,
    ) -> Result<(LinkSource, ResolvedLink), SourceError> {
        let guid = link
            .strip_prefix(NZBINDEX_DOWNLOAD)
            .and_then(|path| path.strip_suffix(".nzb"))
            .filter(|id| {
                id.len() == 36
                    && id.bytes().enumerate().all(|(i, b)| {
                        if matches!(i, 8 | 13 | 18 | 23) {
                            b == b'-'
                        } else {
                            b.is_ascii_hexdigit()
                        }
                    })
            })
            .ok_or_else(|| {
                SourceError::Unsupported("expected a direct NZBIndex NZB link".into())
            })?;
        let nntp = self
            .source_profile()
            .and_then(|profile| self.nntp_config(profile))
            .map_err(|e| SourceError::Auth(e.to_string()))?;
        // The other download accounts (often other backbones) are asked for
        // articles the main one lacks.
        let fallbacks = self
            .config
            .download_profiles()
            .into_iter()
            .skip(1)
            .map(|p| self.nntp_config(p))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| SourceError::Auth(e.to_string()))?;
        let http = guarded_client(NetPolicy::STRICT, reborn_providers::http::USER_AGENT)
            .map_err(|e| SourceError::Network(e.without_url().to_string()))?;
        let mut response = http
            .get(link)
            .timeout(Duration::from_secs(90))
            .send()
            .await
            .map_err(|e| SourceError::Network(e.without_url().to_string()))?;
        let final_url = response.url();
        if final_url.host_str() != Some("nzbindex.com")
            || !final_url.path().ends_with(&format!("/download/{guid}.nzb"))
        {
            return Err(SourceError::Blocked(
                "unexpected NZB source redirect".into(),
            ));
        }
        let status = response.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(SourceError::RateLimited {
                retry_after_secs: response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|header| header.to_str().ok())
                    .and_then(|value| value.parse().ok()),
            });
        }
        if status.is_server_error() {
            return Err(SourceError::Temporary(format!(
                "NZBIndex returned {status}"
            )));
        }
        if matches!(
            status,
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
        ) {
            return Err(SourceError::Gone(format!("NZBIndex returned {status}")));
        }
        if !status.is_success() {
            return Err(SourceError::Unavailable(format!(
                "NZBIndex returned {status}"
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| SourceError::Network(e.without_url().to_string()))?
        {
            if bytes.len() + chunk.len() > reborn_nzb::DEFAULT_MAX_NZB_BYTES {
                return Err(SourceError::Unsupported(
                    "NZB exceeds the import limit".into(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let xml = reborn_nzb::decode_indexer_xml(bytes)
            .map_err(|e| SourceError::Unexpected(e.to_string()))?;
        let (nzb, _) = reborn_nzb::Nzb::parse_indexer(xml.as_bytes())
            .map_err(|e| SourceError::Unexpected(e.to_string()))?;
        let mut files = Vec::new();
        let mut sources: Vec<Arc<dyn ByteSource>> = Vec::new();
        for file in nzb.files {
            let name = reborn_nzb::published_file_name(&file.subject);
            if is_bin(name) {
                continue;
            }
            let (source, size, name) = crate::nzb_source::NzbByteSource::inspect_with_fallbacks(
                nntp.clone(),
                fallbacks.clone(),
                file,
            )
            .await?;
            let source = source.with_fetch(fetch.clone());
            if is_bin(&name) {
                continue;
            }
            files.push(SourceFile {
                name,
                path: Vec::new(),
                size: Some(size),
                source_file_id: None,
            });
            sources.push(Arc::new(source));
        }
        if files.is_empty() {
            return Err(SourceError::Unsupported(
                "NZB contains no eligible files".into(),
            ));
        }
        Ok((
            LinkSource::Usenet(sources),
            ResolvedLink {
                provider: "NZBIndex".into(),
                normalized_link: link.into(),
                source_id: None,
                files,
            },
        ))
    }

    async fn with_retries<T, F, Fut>(&self, max_attempts: u32, mut f: F) -> Result<T, WorkerError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, SourceError>>,
    {
        let mut attempt = 0;
        loop {
            match f().await {
                Ok(v) => return Ok(v),
                Err(e) if e.is_account_problem() => {
                    return Err(WorkerError::AccountProblem(e.to_string()));
                }
                Err(e) if e.is_transient() && attempt + 1 < max_attempts => {
                    attempt += 1;
                    let wait = match &e {
                        SourceError::RateLimited {
                            retry_after_secs: Some(s),
                        } => Duration::from_secs(*s),
                        _ => self.overrides.retry_base * attempt,
                    };
                    tokio::time::sleep(wait).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Pauses the transfer whenever breaks/quotas/schedule require it and
    /// resumes it afterwards; accounts traffic into the persisted counters.
    fn spawn_supervisor(
        &self,
        control: TransferControl,
        progress: Vec<Arc<Progress>>,
        accounted: Arc<std::sync::Mutex<(u64, u64)>>,
    ) -> tokio::task::JoinHandle<()> {
        let sched = Arc::clone(&self.scheduler);
        let file = self.paths.counters_file();
        let tick = self.overrides.schedule_tick;
        tokio::spawn(async move {
            let mut paused_by_us = false;
            loop {
                tokio::time::sleep(tick).await;
                let now = jiff::Timestamp::now();
                let mut s = sched.lock().await;
                let active = if paused_by_us { 0 } else { tick.as_secs() };
                account(&mut s, &progress, &accounted, active);
                let avail = s.availability(now);
                let _ = s.save(&file);
                drop(s);
                match (avail.is_available(), paused_by_us) {
                    (false, false) => {
                        tracing::info!(?avail, "pausing transfer (schedule/quota/break)");
                        control.pause();
                        paused_by_us = true;
                    }
                    (true, true) => {
                        control.resume();
                        paused_by_us = false;
                    }
                    _ => {}
                }
            }
        })
    }

    fn export(&self, job_id: String, outcome: JobOutcome) -> Result<JobResult, WorkerError> {
        let dir = self.output_dir();
        std::fs::create_dir_all(&dir)?;
        let base = job_id.clone();
        let nzb_path = dir.join(format!("{base}.nzb"));
        let manifest_path = dir.join(format!("{base}.manifest.json"));
        let xml = outcome
            .nzb
            .to_xml()
            .map_err(|e| WorkerError::Other(e.to_string()))?;
        write_private(&nzb_path, xml.as_bytes())?;
        write_private(
            &manifest_path,
            &serde_json::to_vec_pretty(&outcome.manifest).unwrap(),
        )?;
        Ok(JobResult {
            job_id,
            nzb_path,
            manifest_path,
            outcome,
        })
    }
}

fn account(
    s: &mut Scheduler,
    progress: &[Arc<Progress>],
    accounted: &std::sync::Mutex<(u64, u64)>,
    active_secs: u64,
) {
    let (d, u) = totals(progress);
    let mut last = accounted.lock().unwrap();
    s.record_activity(
        jiff::Timestamp::now(),
        d.saturating_sub(last.0),
        u.saturating_sub(last.1),
        active_secs,
    );
    *last = (d, u);
}

fn is_bin(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("bin"))
}

fn totals(p: &[Arc<Progress>]) -> (u64, u64) {
    p.iter().fold((0, 0), |(d, u), x| {
        (
            d + x.bytes_downloaded.load(Ordering::Relaxed),
            u + x.bytes_uploaded.load(Ordering::Relaxed),
        )
    })
}

/// Resolves a link with retries for transient errors (used by diagnostics).
pub async fn resolve_link(
    provider: &AllDebridProvider,
    link: &str,
) -> Result<reborn_providers::ResolvedLink, WorkerError> {
    let mut attempt = 0;
    loop {
        match provider.resolve(link).await {
            Ok(r) => return Ok(r),
            Err(e) if e.is_account_problem() => {
                return Err(WorkerError::AccountProblem(e.to_string()));
            }
            Err(e) if e.is_transient() && attempt < 3 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(5 * attempt)).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Opens one file of a resolved link as a byte source.
pub async fn open_source(
    provider: &AllDebridProvider,
    link: &reborn_providers::ResolvedLink,
    index: usize,
) -> Result<Box<dyn ByteSource>, WorkerError> {
    Ok(provider.open_file(link, index).await?)
}

/// Total size the download server reports for a file (Content-Length or
/// Content-Range total), or `None` if it cannot be determined. Only the
/// response headers are read; the body is dropped unread.
async fn server_size(
    provider: &AllDebridProvider,
    link: &reborn_providers::ResolvedLink,
    index: usize,
) -> Option<u64> {
    let src = provider.open_file(link, index).await.ok()?;
    let opened = src.open(0).await.ok()?;
    opened.validators.size
}

/// Validates the AllDebrid key without starting any transfer.
pub async fn check_alldebrid(
    ctx: &WorkerContext,
) -> Result<reborn_provider_alldebrid::AccountInfo, WorkerError> {
    Ok(ctx.alldebrid()?.client().account().await?)
}

/// Connects/authenticates to the active Usenet profile without posting.
pub async fn check_usenet(
    ctx: &WorkerContext,
) -> Result<reborn_nntp::ConnectionCheck, WorkerError> {
    check_usenet_profile(ctx, ctx.profile()?).await
}

/// Connects to `profile` once (never posts) to validate it.
pub async fn check_usenet_profile(
    ctx: &WorkerContext,
    profile: &UsenetProfile,
) -> Result<reborn_nntp::ConnectionCheck, WorkerError> {
    let cfg = ctx.nntp_config(profile)?;
    reborn_nntp::check_connection(&cfg).await.map_err(|e| {
        if e.is_account_problem() {
            WorkerError::AccountProblem(e.to_string())
        } else {
            WorkerError::Other(e.to_string())
        }
    })
}

/// Helper used by setup flows: store a secret, never echoing it.
pub fn store_secret(store: &dyn SecretStore, name: &str, value: Secret) -> Result<(), WorkerError> {
    store.set(name, &value)?;
    Ok(())
}
