//! Streaming transfer of one file: source → segments → yEnc → NNTP.
//!
//! ```text
//!            ┌────────── memory budget (semaphore, bytes) ──────────┐
//! source ──▶ reader ──(bounded queue)──▶ poster × N ──▶ NNTP server │
//!   (HTTP)    │ SHA-256, CRC32           │ yEnc + POST/STAT          │
//!             │ plans Message-ID in DB   │ confirms segment in DB    │
//!             └──────────▶ collector ◀───┘ advances contiguous checkpoint
//! ```
//!
//! * Memory: each segment in flight holds a permit worth its raw bytes plus
//!   its worst-case encoded size; the reader blocks when the budget is used
//!   (backpressure all the way to the TCP socket of the download).
//! * Ordering: segments may be confirmed out of order; the checkpoint only
//!   advances over the contiguous confirmed prefix, together with the hash
//!   states of exactly that prefix.
//! * Exactly-once is *not* guaranteed by NNTP. We get "at most one article
//!   per Message-ID" because IDs are planned and persisted before posting
//!   and re-posts reuse them (servers reject duplicate IDs), and ambiguous
//!   outcomes are reconciled with `STAT`. See docs/architecture.md.

use crate::checkpoint::{
    CheckpointStore, FileRecord, FileStatus, PosterIdentity, SegmentRecord, StoreError,
};
use crate::control::{Progress, TransferControl};
use crate::limiter::Limits;
use crate::naming;
use crate::split::{ConnectionSplit, LimitPermit};
use bytes::{Buf, Bytes};
use futures::StreamExt;
use reborn_core::{ResumableSha256, Sha256State};
use reborn_nntp::{Article, NntpConfig, NntpConnection, NntpError};
use reborn_nzb::{NzbFile, Segment};
use reborn_obfuscate::{MkvSanitizer, ObfuscationConfig};
use reborn_providers::{ByteSource, SourceError};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_SEGMENT_SIZE: u64 = 716_800;
pub const DEFAULT_BUFFER_BUDGET: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub segment_size: u64,
    /// Upper bound for segment buffers (raw + encoded) held in RAM.
    pub buffer_budget: u64,
    pub nntp_connections: usize,
    pub newsgroups: Vec<String>,
    // There is deliberately no `From:` or Message-ID domain setting: each
    // job gets a random [`PosterIdentity`] (D32).
    pub max_post_attempts: u32,
    pub max_source_reopens: u32,
    pub line_len: usize,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
    /// Shares `nntp_connections` with a download that also uses the Usenet
    /// account (NZB sources): only `split.upload` posters run at a time.
    pub split: Option<Arc<ConnectionSplit>>,
    /// Per-article header obfuscation and streaming container sanitization.
    pub obfuscation: ObfuscationConfig,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            segment_size: DEFAULT_SEGMENT_SIZE,
            buffer_budget: DEFAULT_BUFFER_BUDGET,
            nntp_connections: 4,
            newsgroups: vec![],
            max_post_attempts: 6,
            max_source_reopens: 5,
            line_len: reborn_yenc::DEFAULT_LINE_LEN,
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(60),
            split: None,
            obfuscation: ObfuscationConfig::default(),
        }
    }
}

impl EngineConfig {
    /// Budget permits (KiB) one in-flight segment costs.
    fn segment_cost_kib(&self) -> u32 {
        let seg = self.segment_size as usize;
        (((seg + reborn_yenc::encoded_len_bound(seg, self.line_len)) / 1024) + 1) as u32
    }

    pub fn validate(&self) -> Result<(), TransferError> {
        let cfg = |m: &str| Err(TransferError::Config(m.to_string()));
        if self.segment_size < 1024 || self.segment_size > 16 * 1024 * 1024 {
            return cfg("segment size must be between 1 KiB and 16 MiB");
        }
        if self.nntp_connections == 0 || self.nntp_connections > 100 {
            return cfg("NNTP connections must be between 1 and 100");
        }
        if let Some(split) = &self.split
            && split.total() != self.nntp_connections
        {
            return cfg("connection split must cover exactly the NNTP connections");
        }
        if self.newsgroups.is_empty() {
            return cfg("at least one newsgroup is required");
        }
        let need = self.segment_cost_kib() as u64 * 1024 * 2;
        if self.buffer_budget < need {
            return Err(TransferError::Config(format!(
                "buffer budget too small: need at least {} for this segment size",
                reborn_core::ByteSize(need)
            )));
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("source: {0}")]
    Source(#[from] SourceError),
    #[error("usenet: {0}")]
    Nntp(#[from] NntpError),
    #[error("source content changed: {0}")]
    SourceChanged(String),
    #[error("source ended early: expected {expected} bytes, got {got}")]
    Truncated { expected: u64, got: u64 },
    #[error("cancelled")]
    Cancelled,
    #[error("checkpoint store: {0}")]
    Store(#[from] StoreError),
    #[error("configuration: {0}")]
    Config(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl TransferError {
    /// Must stop the worker and ask the user to act (credentials, account).
    pub fn is_account_problem(&self) -> bool {
        match self {
            TransferError::Source(e) => e.is_account_problem(),
            TransferError::Nntp(e) => e.is_account_problem(),
            _ => false,
        }
    }

    /// Can never succeed, on this worker or any other (content gone).
    pub fn is_permanent(&self) -> bool {
        matches!(self, TransferError::Source(e) if e.is_permanent())
    }

    /// May succeed later from the checkpoint (network, rate limits, expiry).
    pub fn is_retryable(&self) -> bool {
        match self {
            TransferError::Source(e) => e.is_transient() || matches!(e, SourceError::Expired),
            TransferError::Nntp(e) => e.is_transient(),
            TransferError::Truncated { .. } => true,
            _ => false,
        }
    }
}

/// One file to transfer.
pub struct FileInput {
    /// Stable identifier: the same logical file must always get the same id
    /// so that retries reuse names and Message-IDs.
    pub file_id: String,
    pub job_id: String,
    pub file_index: usize,
    pub file_count: usize,
    pub original_name: String,
    pub path: Vec<String>,
    pub size: u64,
    pub source: Arc<dyn ByteSource>,
}

#[derive(Debug, Clone)]
pub struct FileOutcome {
    pub record: FileRecord,
    pub nzb_file: NzbFile,
    /// Segments posted in this run.
    pub posted: u64,
    /// Segments already confirmed in an earlier run (not re-posted).
    pub skipped: u64,
}

pub struct Engine {
    pub cfg: EngineConfig,
    pub nntp: NntpConfig,
    pub store: CheckpointStore,
    pub limits: Arc<Limits>,
}

struct SegJob {
    idx: u64,
    offset: u64,
    data: Vec<u8>,
    message_id: String,
    needs_stat: bool,
    file_crc32: Option<u32>,
    snapshot: (Sha256State, u32),
    _permit: OwnedSemaphorePermit,
}

enum Event {
    Confirmed {
        idx: u64,
        len: u64,
        snapshot: (Sha256State, u32),
        posted: bool,
    },
    Fatal(TransferError),
}

struct Ctx {
    cfg: EngineConfig,
    nntp: NntpConfig,
    store: CheckpointStore,
    limits: Arc<Limits>,
    control: TransferControl,
    stop: CancellationToken,
    progress: Arc<Progress>,
    file_id: String,
    publish_name: String,
    /// Random `From:`, Message-ID domain and private obfuscation seed of this job.
    identity: PosterIdentity,
    /// Newsgroups used for this file (single picked group when rotating in strong mode).
    groups: Vec<String>,
    file_index: usize,
    file_count: usize,
    size: u64,
    total: u64,
}

impl Ctx {
    fn seg_len(&self, idx: u64) -> u64 {
        let start = idx * self.cfg.segment_size;
        self.size.saturating_sub(start).min(self.cfg.segment_size)
    }

    async fn backoff(&self, attempt: u32) {
        let base = self.cfg.backoff_base.as_millis() as u64;
        let exp = base
            .saturating_mul(1u64 << attempt.min(16))
            .min(self.cfg.backoff_max.as_millis() as u64);
        let jitter = u16::from_le_bytes(reborn_core::ids::random_bytes::<2>()) as u64 % base.max(1);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(exp + jitter)) => {}
            _ = self.stop.cancelled() => {}
        }
    }

    /// Cancel-aware sleep, never longer than `backoff_max`.
    async fn pause(&self, d: Duration) {
        tokio::select! {
            _ = tokio::time::sleep(d.min(self.cfg.backoff_max)) => {}
            _ = self.stop.cancelled() => {}
        }
    }
}

/// Aborts the spawned tasks when dropped (cancellation safety).
struct AbortOnDrop(Vec<tokio::task::AbortHandle>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for h in &self.0 {
            h.abort();
        }
    }
}

pub fn total_segments(size: u64, segment_size: u64) -> u64 {
    size.div_ceil(segment_size).max(1)
}

impl Engine {
    pub fn new(
        cfg: EngineConfig,
        nntp: NntpConfig,
        store: CheckpointStore,
        limits: Arc<Limits>,
    ) -> Result<Self, TransferError> {
        cfg.validate()?;
        Ok(Self {
            cfg,
            nntp,
            store,
            limits,
        })
    }

    /// Transfers (or resumes) one file. Idempotent: a completed file returns
    /// its stored result without touching the network.
    pub async fn transfer_file(
        &self,
        input: FileInput,
        control: &TransferControl,
        progress: Arc<Progress>,
    ) -> Result<FileOutcome, TransferError> {
        let total = total_segments(input.size, self.cfg.segment_size);
        let candidate = FileRecord {
            file_id: input.file_id.clone(),
            job_id: input.job_id.clone(),
            file_index: input.file_index,
            original_name: input.original_name.clone(),
            original_path: input.path.clone(),
            publish_name: String::new(), // chosen below
            size: input.size,
            segment_size: self.cfg.segment_size,
            total_segments: total,
            validators: None,
            confirmed_contiguous: 0,
            sha_state: None,
            crc_state: None,
            sha256: None,
            status: FileStatus::InProgress,
            resets: 0,
        };
        // One random id per job, persisted through the first
        // file record of the job (reused on retries and resumes).
        let mut candidate = candidate;
        let job_random_id = {
            let job = input.job_id.clone();
            let existing = self.store.run(move |s| s.files_of_job(&job)).await?;
            existing
                .iter()
                .find_map(|f| {
                    let p = f.publish_name.split(['.', '-']).next().unwrap_or("");
                    (p.len() == 26).then(|| p.to_string())
                })
                .unwrap_or_else(reborn_core::ids::random_name_id)
        };
        candidate.publish_name = naming::choose_publish_name(
            &input.original_name,
            &job_random_id,
            input.file_index,
            input.file_count,
        );
        let rec = self
            .store
            .run(move |s| s.get_or_create_file(&candidate))
            .await?;
        // Random poster identity, one per job, persisted like the random
        // name so retries and resumes keep it (D32).
        let identity = {
            let job = input.job_id.clone();
            let fresh = PosterIdentity::random();
            self.store
                .run(move |s| s.job_identity(&job, &fresh))
                .await?
        };
        progress.total_bytes.store(rec.size, Ordering::Relaxed);
        progress.total_segments.store(total, Ordering::Relaxed);

        let groups = if self.cfg.obfuscation.is_per_article() && self.cfg.newsgroups.len() > 1 {
            identity
                .obfuscation_seed
                .pick_group(&rec.file_id, &self.cfg.newsgroups)
                .map(|g| vec![g.to_string()])
                .unwrap_or_else(|| self.cfg.newsgroups.clone())
        } else {
            self.cfg.newsgroups.clone()
        };

        let ctx = Arc::new(Ctx {
            cfg: self.cfg.clone(),
            nntp: self.nntp.clone(),
            store: self.store.clone(),
            limits: Arc::clone(&self.limits),
            control: control.clone(),
            stop: control.token().child_token(),
            progress: Arc::clone(&progress),
            file_id: rec.file_id.clone(),
            publish_name: rec.publish_name.clone(),
            identity,
            groups,
            file_index: input.file_index,
            file_count: input.file_count,
            size: rec.size,
            total,
        });

        if rec.status == FileStatus::Complete {
            let segs = self.store.run({
                let id = rec.file_id.clone();
                move |s| s.segments(&id)
            });
            let segs = segs.await?;
            progress
                .segments_skipped
                .store(segs.len() as u64, Ordering::Relaxed);
            progress
                .segments_confirmed
                .store(segs.len() as u64, Ordering::Relaxed);
            progress.bytes_confirmed.store(rec.size, Ordering::Relaxed);
            let nzb_file = build_nzb_file(&ctx, &segs);
            return Ok(FileOutcome {
                record: rec,
                nzb_file,
                posted: 0,
                skipped: segs.len() as u64,
            });
        }

        // Progress starts at the checkpoint.
        let k = rec.confirmed_contiguous.min(total);
        progress.segments_confirmed.store(k, Ordering::Relaxed);
        progress
            .bytes_confirmed
            .store((k * self.cfg.segment_size).min(rec.size), Ordering::Relaxed);

        let budget = Arc::new(Semaphore::new((self.cfg.buffer_budget / 1024) as usize));
        let queue_depth = self.cfg.nntp_connections * 2;
        let (job_tx, job_rx) = mpsc::channel::<SegJob>(queue_depth);
        let job_rx = Arc::new(AsyncMutex::new(job_rx));
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Event>();

        let reader = {
            let ctx = Arc::clone(&ctx);
            let ev_tx = ev_tx.clone();
            let rec = rec.clone();
            let source = Arc::clone(&input.source);
            tokio::spawn(async move {
                let r = read_loop(&ctx, source, rec, job_tx, ev_tx.clone(), budget).await;
                if let Err(e) = &r
                    && !matches!(e, TransferError::Cancelled)
                {
                    ctx.stop.cancel();
                }
                r
            })
        };
        let posters: Vec<_> = (0..self.cfg.nntp_connections)
            .map(|i| {
                let ctx = Arc::clone(&ctx);
                let rx = Arc::clone(&job_rx);
                let ev_tx = ev_tx.clone();
                // Staggered start: dozens of simultaneous TLS handshakes and
                // logins look like a flood to some providers.
                let stagger = POSTER_STAGGER * i as u32;
                tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::time::sleep(stagger) => {}
                        _ = ctx.stop.cancelled() => return,
                    }
                    if let Err(e) = post_loop(&ctx, rx, ev_tx.clone()).await {
                        let _ = ev_tx.send(Event::Fatal(e));
                        ctx.stop.cancel();
                    }
                })
            })
            .collect();
        drop(ev_tx);
        let controller = self
            .cfg
            .split
            .as_ref()
            .filter(|s| s.is_adaptive())
            .map(|split| {
                let split = Arc::clone(split);
                let progress = Arc::clone(&progress);
                let control = control.clone();
                tokio::spawn(async move {
                    split
                        .control(
                            || progress.bytes_confirmed.load(Ordering::Relaxed),
                            || control.is_paused(),
                        )
                        .await
                })
            });

        // If this future is dropped, no task may keep posting.
        let _guard = AbortOnDrop(
            std::iter::once(reader.abort_handle())
                .chain(posters.iter().map(|p| p.abort_handle()))
                .chain(controller.iter().map(|c| c.abort_handle()))
                .collect(),
        );

        // Collector: advance the contiguous checkpoint.
        let mut contiguous = rec.confirmed_contiguous;
        let mut pending: BTreeMap<u64, (Sha256State, u32)> = BTreeMap::new();
        let mut first_error: Option<TransferError> = None;
        let mut posted = 0u64;
        while let Some(ev) = ev_rx.recv().await {
            match ev {
                Event::Confirmed {
                    idx,
                    len,
                    snapshot,
                    posted: p,
                } => {
                    if p {
                        posted += 1;
                    } else {
                        progress.segments_skipped.fetch_add(1, Ordering::Relaxed);
                    }
                    progress.segments_confirmed.fetch_add(1, Ordering::Relaxed);
                    progress.bytes_confirmed.fetch_add(len, Ordering::Relaxed);
                    if idx >= contiguous {
                        pending.insert(idx, snapshot);
                    }
                    let mut last = None;
                    while let Some(s) = pending.remove(&contiguous) {
                        contiguous += 1;
                        last = Some(s);
                    }
                    if let Some((sha, crc)) = last {
                        let id = ctx.file_id.clone();
                        let c = contiguous;
                        if let Err(e) = self
                            .store
                            .run(move |s| s.advance_checkpoint(&id, c, &sha, crc))
                            .await
                        {
                            // Stop every task and keep draining until they
                            // have finished: never return while posts run.
                            ctx.stop.cancel();
                            if first_error.is_none() {
                                first_error = Some(e.into());
                            }
                        }
                    }
                }
                Event::Fatal(e) => {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }

        let reader_result = reader
            .await
            .map_err(|e| TransferError::Internal(e.to_string()))?;
        for p in posters {
            let _ = p.await;
        }
        if let Some(e) = first_error {
            return Err(e);
        }
        let sha256 = match reader_result {
            Ok(h) => h,
            Err(e) => return Err(e),
        };
        if control.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        if contiguous != total {
            return Err(TransferError::Internal(format!(
                "only {contiguous}/{total} segments confirmed"
            )));
        }
        let id = ctx.file_id.clone();
        let sha = sha256.clone();
        let segs = self
            .store
            .run(move |s| {
                s.complete_file(&id, &sha)?;
                s.segments(&id)
            })
            .await?;
        let record = {
            let id = ctx.file_id.clone();
            self.store
                .run(move |s| s.file(&id))
                .await?
                .ok_or_else(|| TransferError::Internal("record vanished".into()))?
        };
        let nzb_file = build_nzb_file(&ctx, &segs);
        Ok(FileOutcome {
            record,
            nzb_file,
            posted,
            skipped: total - posted,
        })
    }
}

fn build_nzb_file(ctx: &Ctx, segs: &[SegmentRecord]) -> NzbFile {
    NzbFile {
        poster: ctx.identity.poster.clone(),
        date: reborn_core::now_unix(),
        subject: naming::subject(
            &ctx.publish_name,
            ctx.file_index,
            ctx.file_count,
            1,
            ctx.total as u32,
        ),
        groups: ctx.groups.clone(),
        segments: segs
            .iter()
            .map(|s| Segment {
                number: s.idx as u32 + 1,
                bytes: s.article_bytes.unwrap_or(s.len),
                message_id: s.message_id.clone(),
            })
            .collect(),
    }
}

/// Opens the source with retries for transient errors.
async fn open_source(
    ctx: &Ctx,
    source: &Arc<dyn ByteSource>,
    offset: u64,
) -> Result<reborn_providers::OpenedStream, TransferError> {
    let mut attempt = 0;
    loop {
        let r = tokio::select! {
            r = source.open(offset) => r,
            _ = ctx.stop.cancelled() => return Err(TransferError::Cancelled),
        };
        match r {
            Ok(o) => return Ok(o),
            Err(e) if e.is_transient() && attempt < ctx.cfg.max_source_reopens => {
                if let SourceError::RateLimited {
                    retry_after_secs: Some(s),
                } = &e
                {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(*s)) => {}
                        _ = ctx.stop.cancelled() => return Err(TransferError::Cancelled),
                    }
                } else {
                    ctx.backoff(attempt).await;
                }
                attempt += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

async fn read_loop(
    ctx: &Ctx,
    source: Arc<dyn ByteSource>,
    rec: FileRecord,
    job_tx: mpsc::Sender<SegJob>,
    ev_tx: mpsc::UnboundedSender<Event>,
    budget: Arc<Semaphore>,
) -> Result<String, TransferError> {
    let seg_size = ctx.cfg.segment_size;
    let k = rec.confirmed_contiguous.min(ctx.total);
    let k_bytes = (k * seg_size).min(ctx.size);

    // Restore hash state at boundary k, if any.
    let restored = match (&rec.sha_state, rec.crc_state) {
        (Some(s), Some(c)) if k > 0 && s.total_len == k_bytes => ResumableSha256::restore(s)
            .ok()
            .map(|h| (h, crc32fast::Hasher::new_with_initial_len(c, k_bytes))),
        _ => None,
    };
    let (mut sha, mut crc, mut hashed_from) = match restored {
        Some((h, c)) => (h, c, k),
        None => (ResumableSha256::new(), crc32fast::Hasher::new(), 0),
    };
    // Re-read one confirmed segment before the resume point to verify the
    // source did not change (CRC32 comparison).
    let mut start_idx = if hashed_from > 0 { k - 1 } else { 0 };
    let mut opened = open_source(ctx, &source, start_idx * seg_size).await?;
    if opened.start_offset != start_idx * seg_size {
        if opened.start_offset != 0 {
            return Err(TransferError::SourceChanged(
                "server returned an unexpected range".into(),
            ));
        }
        // No Range support: re-read from the beginning, verifying every
        // confirmed segment (no re-upload), recomputing the hashes.
        tracing::info!(file = %ctx.file_id, "source does not support ranges; re-reading from start to resume");
        start_idx = 0;
        sha = ResumableSha256::new();
        crc = crc32fast::Hasher::new();
        hashed_from = 0;
    }
    if let Some(size) = opened.validators.size
        && size != ctx.size
    {
        return Err(TransferError::SourceChanged(format!(
            "size is {size}, expected {}",
            ctx.size
        )));
    }
    match &rec.validators {
        Some(v) if !v.compatible_with(&opened.validators) => {
            return Err(TransferError::SourceChanged(
                "ETag/Last-Modified changed".into(),
            ));
        }
        Some(_) => {}
        None => {
            let id = ctx.file_id.clone();
            let mut v = opened.validators.clone();
            v.size = Some(ctx.size);
            ctx.store.run(move |s| s.set_validators(&id, &v)).await?;
        }
    }

    let cost = ctx.cfg.segment_cost_kib();
    let mut pos = opened.start_offset;
    let mut raw_pos = opened.start_offset;
    let mut leftover = Bytes::new();
    let mut reopens = 0u32;
    let mut sanitizer = (ctx.cfg.obfuscation.should_sanitize_media() && opened.start_offset == 0)
        .then(|| MkvSanitizer::new(ctx.identity.obfuscation_seed.media_uid(&ctx.file_id)));

    for idx in start_idx..ctx.total {
        wait_unpaused(ctx).await;
        if ctx.stop.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        let len = ctx.seg_len(idx) as usize;
        let waited = std::time::Instant::now();
        let permit = tokio::select! {
            p = Arc::clone(&budget).acquire_many_owned(cost) => p.map_err(|_| TransferError::Internal("budget closed".into()))?,
            _ = ctx.stop.cancelled() => return Err(TransferError::Cancelled),
        };
        if let Some(split) = &ctx.cfg.split {
            split.record_blocked(waited.elapsed());
        }
        let mut buf = Vec::with_capacity(len);
        while buf.len() < len {
            if leftover.is_empty() {
                let next = tokio::select! {
                    n = opened.stream.next() => n,
                    _ = ctx.stop.cancelled() => return Err(TransferError::Cancelled),
                };
                match next {
                    Some(Ok(b)) => {
                        ctx.limits.download.acquire(b.len() as u64).await;
                        ctx.progress
                            .bytes_downloaded
                            .fetch_add(b.len() as u64, Ordering::Relaxed);
                        raw_pos += b.len() as u64;
                        if let Some(san) = &mut sanitizer {
                            if san.try_advance_passthrough(b.len()) {
                                leftover = b;
                            } else {
                                let mut out = Vec::with_capacity(b.len());
                                san.push(&b, &mut out);
                                leftover = Bytes::from(out);
                            }
                        } else {
                            leftover = b;
                        }
                    }
                    other => {
                        // On clean EOF, flush any trailing bytes buffered by the
                        // container sanitizer before checking for truncation.
                        if other.is_none()
                            && let Some(san) = &mut sanitizer
                        {
                            let mut tail = Vec::new();
                            san.finish(&mut tail);
                            if !tail.is_empty() {
                                leftover = Bytes::from(tail);
                                continue;
                            }
                        }
                        // Stream error or premature end: reopen at `raw_pos`,
                        // unless reopening cannot help (content gone, e.g. an
                        // NZB article missing mid-file, or an account
                        // problem): re-reading would fail at the same place.
                        if let Some(Err(e)) = other {
                            if e.is_permanent() || e.is_account_problem() {
                                return Err(TransferError::Source(e));
                            }
                            tracing::warn!(file = %ctx.file_id, error = %e, "download interrupted");
                        }
                        reopens += 1;
                        if reopens > ctx.cfg.max_source_reopens {
                            return Err(TransferError::Truncated {
                                expected: ctx.size,
                                got: pos,
                            });
                        }
                        ctx.backoff(reopens - 1).await;
                        let o = open_source(ctx, &source, raw_pos).await?;
                        if o.start_offset != raw_pos {
                            // Cannot continue mid-file without ranges; the
                            // file-level retry resumes from the checkpoint.
                            return Err(TransferError::Truncated {
                                expected: ctx.size,
                                got: pos,
                            });
                        }
                        if let Some(v) = &rec.validators
                            && !v.compatible_with(&o.validators)
                        {
                            return Err(TransferError::SourceChanged(
                                "changed while reconnecting".into(),
                            ));
                        }
                        opened = o;
                        continue;
                    }
                }
            }
            let take = (len - buf.len()).min(leftover.len());
            buf.extend_from_slice(&leftover[..take]);
            leftover.advance(take);
            pos += take as u64;
        }
        let seg_crc = crc32fast::hash(&buf);
        if idx >= hashed_from {
            sha.update(&buf);
            crc.update(&buf);
        }
        let snapshot = (sha.snapshot(), crc.clone().finalize());
        let existing = {
            let id = ctx.file_id.clone();
            ctx.store.run(move |s| s.segment(&id, idx)).await?
        };
        if idx < k {
            // Already part of the confirmed prefix: verification only.
            match existing {
                Some(s) if s.crc32 == seg_crc => continue,
                _ => {
                    return Err(TransferError::SourceChanged(format!(
                        "segment {} differs from what was posted",
                        idx + 1
                    )));
                }
            }
        }
        let (message_id, needs_stat) = match existing {
            Some(s) if s.crc32 != seg_crc => {
                return Err(TransferError::SourceChanged(format!(
                    "segment {} differs from what was planned",
                    idx + 1
                )));
            }
            Some(s) if s.confirmed => {
                let _ = ev_tx.send(Event::Confirmed {
                    idx,
                    len: len as u64,
                    snapshot,
                    posted: false,
                });
                continue;
            }
            Some(s) => (s.message_id, true),
            None => {
                let domain = if ctx.cfg.obfuscation.is_per_article() {
                    ctx.identity
                        .obfuscation_seed
                        .article_metadata(&ctx.file_id, idx)
                        .message_id_domain
                } else {
                    ctx.identity.message_id_domain.clone()
                };
                let mid = reborn_core::ids::new_message_id(&domain)
                    .map_err(|e| TransferError::Config(e.to_string()))?;
                let seg = SegmentRecord {
                    idx,
                    message_id: mid,
                    offset: idx * seg_size,
                    len: len as u64,
                    crc32: seg_crc,
                    article_bytes: None,
                    confirmed: false,
                };
                let id = ctx.file_id.clone();
                let planned = ctx.store.run(move |s| s.plan_segment(&id, &seg)).await?;
                (planned.message_id, false)
            }
        };
        let file_crc32 = (idx + 1 == ctx.total).then(|| crc.clone().finalize());
        let job = SegJob {
            idx,
            offset: idx * seg_size,
            data: buf,
            message_id,
            needs_stat,
            file_crc32,
            snapshot,
            _permit: permit,
        };
        let waited = std::time::Instant::now();
        if job_tx.send(job).await.is_err() {
            return Err(TransferError::Cancelled);
        }
        if let Some(split) = &ctx.cfg.split {
            split.record_blocked(waited.elapsed());
        }
    }
    drop(job_tx);

    // The source must not contain more data than announced.
    let extra = if !leftover.is_empty() {
        true
    } else {
        match tokio::time::timeout(Duration::from_secs(5), opened.stream.next()).await {
            Ok(Some(Ok(b))) => !b.is_empty(),
            _ => false,
        }
    };
    if extra {
        return Err(TransferError::SourceChanged(
            "source is larger than announced".into(),
        ));
    }
    if pos != ctx.size {
        return Err(TransferError::Truncated {
            expected: ctx.size,
            got: pos,
        });
    }
    Ok(sha.finalize_hex())
}

async fn wait_unpaused(ctx: &Ctx) {
    if !ctx.control.is_paused() {
        return;
    }
    tokio::select! {
        _ = ctx.control.wait_while_paused() => {}
        _ = ctx.stop.cancelled() => {}
    }
}

fn build_article(ctx: &Ctx, job: &SegJob) -> Result<Article, TransferError> {
    let per_article = ctx.cfg.obfuscation.is_per_article().then(|| {
        ctx.identity
            .obfuscation_seed
            .article_metadata(&ctx.file_id, job.idx)
    });
    let yenc_name = per_article
        .as_ref()
        .map_or(ctx.publish_name.as_str(), |m| m.yenc_name.as_str());
    let mut body = Vec::new();
    reborn_yenc::encode_part(
        &job.data,
        &reborn_yenc::PartHeader {
            name: yenc_name,
            part: job.idx as u32 + 1,
            total: ctx.total as u32,
            file_size: ctx.size,
            offset: job.offset,
            file_crc32: job.file_crc32,
            line_len: ctx.cfg.line_len,
        },
        &mut body,
    )
    .map_err(|e| TransferError::Config(format!("yEnc: {e}")))?;
    let (poster, subject) = match &per_article {
        Some(m) => (m.poster.as_str(), m.subject.clone()),
        None => (
            ctx.identity.poster.as_str(),
            naming::subject(
                &ctx.publish_name,
                ctx.file_index,
                ctx.file_count,
                job.idx as u32 + 1,
                ctx.total as u32,
            ),
        ),
    };
    Article::new(poster, &ctx.groups, &subject, &job.message_id, body)
        .map_err(|e| TransferError::Config(e.to_string()))
}

fn is_duplicate_rejection(e: &NntpError) -> bool {
    matches!(e, NntpError::PostRejected { msg, .. } if {
        let m = msg.to_ascii_lowercase();
        m.contains("435") || m.contains("duplicate") || m.contains("already have")
    })
}

/// Counts an open NNTP connection in [`Progress::connections_open`] for as
/// long as it lives.
/// With a split it also holds one of the account's connection tokens, so
/// the token is only returned once the socket is gone (it is declared after
/// the connection in the tuple, and dropped after it).
struct OpenConn(Arc<Progress>, #[allow(dead_code)] Option<LimitPermit>);

impl OpenConn {
    fn new(p: &Arc<Progress>, token: Option<LimitPermit>) -> Self {
        p.connections_open.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(p), token)
    }
}

impl Drop for OpenConn {
    fn drop(&mut self) {
        self.0.connections_open.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Delay between the start of consecutive posters (30 connections ≈ 3 s).
const POSTER_STAGGER: Duration = Duration::from_millis(100);

/// Extra wait after the server says the account has too many connections:
/// the sessions it still counts take a while to expire on its side.
const CONNECTION_LIMIT_PAUSE: Duration = Duration::from_secs(10);

async fn post_loop(
    ctx: &Ctx,
    jobs: Arc<AsyncMutex<mpsc::Receiver<SegJob>>>,
    ev_tx: mpsc::UnboundedSender<Event>,
) -> Result<(), TransferError> {
    let mut conn: Option<(NntpConnection, OpenConn)> = None;
    let result = async {
        loop {
            // With a connection split, only `split.upload` posters may hold a
            // connection; the others close theirs and wait for a slot.
            let _slot = match &ctx.cfg.split {
                None => None,
                Some(split) => Some(match split.upload.try_acquire() {
                    Some(slot) => slot,
                    None => {
                        if let Some((c, _)) = conn.take() {
                            c.quit().await;
                        }
                        tokio::select! {
                            slot = split.upload.acquire() => slot,
                            _ = ctx.stop.cancelled() => return Ok(()),
                        }
                    }
                }),
            };
            let waited = std::time::Instant::now();
            let job = {
                let mut rx = jobs.lock().await;
                tokio::select! {
                    j = rx.recv() => j,
                    _ = ctx.stop.cancelled() => None,
                }
            };
            let Some(job) = job else { return Ok(()) };
            if let Some(split) = &ctx.cfg.split {
                split.record_starved(waited.elapsed());
            }
            let article = build_article(ctx, &job)?;
            let size = article.size();
            let mut attempt = 0u32;
            let mut check_first = job.needs_stat;
            loop {
                // Never start a new POST once stopped (cancel / lease lost).
                if ctx.stop.is_cancelled() {
                    return Ok(());
                }
                if conn.is_none() {
                    // Never open more connections than the account allows,
                    // not even while connections move between both sides.
                    let token = match &ctx.cfg.split {
                        None => None,
                        Some(split) => Some(tokio::select! {
                            t = split.connections.acquire() => t,
                            _ = ctx.stop.cancelled() => return Ok(()),
                        }),
                    };
                    match NntpConnection::connect(&ctx.nntp).await {
                        Ok(c) => conn = Some((c, OpenConn::new(&ctx.progress, token))),
                        Err(e) if e.is_account_problem() => return Err(e.into()),
                        Err(e)
                            if e.is_connection_limit()
                                && ctx.progress.connections_open.load(Ordering::Relaxed) > 0 =>
                        {
                            // The account has no room for one more connection
                            // (often sessions the server has not expired yet)
                            // but others are posting: wait without using up
                            // attempts. Once the others finish and close their
                            // connections, this one gets in.
                            tracing::debug!(error = %e, "account connection limit reached; waiting");
                            ctx.pause(CONNECTION_LIMIT_PAUSE).await;
                            ctx.backoff(attempt.max(1)).await;
                            continue;
                        }
                        Err(e) if e.is_transient() && attempt + 1 < ctx.cfg.max_post_attempts => {
                            tracing::warn!(error = %e, "NNTP connect failed, retrying");
                            attempt += 1;
                            if e.is_connection_limit() {
                                ctx.pause(CONNECTION_LIMIT_PAUSE).await;
                            }
                            ctx.backoff(attempt).await;
                            continue;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                let c = &mut conn.as_mut().expect("connected").0;
                if check_first {
                    match c.stat(&job.message_id).await {
                        Ok(true) => break,
                        Ok(false) => check_first = false,
                        Err(e) if e.is_account_problem() => return Err(e.into()),
                        Err(e) => {
                            conn = None;
                            attempt += 1;
                            if attempt >= ctx.cfg.max_post_attempts {
                                return Err(e.into());
                            }
                            ctx.backoff(attempt).await;
                            continue;
                        }
                    }
                }
                tokio::select! {
                    _ = ctx.limits.upload.acquire(size) => {}
                    _ = ctx.stop.cancelled() => return Ok(()),
                }
                if ctx.stop.is_cancelled() {
                    return Ok(());
                }
                match c.post(&article).await {
                    Ok(()) => break,
                    Err(e) if is_duplicate_rejection(&e) => {
                        // Looks like "Message-ID already exists": confirm with
                        // STAT before counting the segment as published.
                        check_first = true;
                        attempt += 1;
                        if attempt >= ctx.cfg.max_post_attempts {
                            return Err(e.into());
                        }
                        // The article may not be visible to STAT yet right
                        // after the server accepted it: give it time.
                        ctx.backoff(attempt).await;
                    }
                    Err(NntpError::AmbiguousPost) => {
                        tracing::warn!(
                            segment = job.idx + 1,
                            "post outcome unknown; will reconcile with STAT"
                        );
                        conn = None;
                        check_first = true;
                        attempt += 1;
                        ctx.progress.post_retries.fetch_add(1, Ordering::Relaxed);
                        if attempt >= ctx.cfg.max_post_attempts {
                            return Err(NntpError::AmbiguousPost.into());
                        }
                        ctx.backoff(attempt).await;
                    }
                    Err(e) if e.is_account_problem() => return Err(e.into()),
                    Err(e) if e.is_transient() => {
                        tracing::warn!(segment = job.idx + 1, error = %e, "post failed, retrying");
                        conn = None;
                        attempt += 1;
                        ctx.progress.post_retries.fetch_add(1, Ordering::Relaxed);
                        if attempt >= ctx.cfg.max_post_attempts {
                            return Err(e.into());
                        }
                        if e.is_connection_limit() {
                            ctx.pause(CONNECTION_LIMIT_PAUSE).await;
                        }
                        ctx.backoff(attempt).await;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            ctx.progress
                .bytes_uploaded
                .fetch_add(size, Ordering::Relaxed);
            let id = ctx.file_id.clone();
            let idx = job.idx;
            ctx.store
                .run(move |s| s.confirm_segment(&id, idx, size))
                .await?;
            let _ = ev_tx.send(Event::Confirmed {
                idx,
                len: job.data.len() as u64,
                snapshot: job.snapshot.clone(),
                posted: true,
            });
            drop(job); // releases the memory budget
        }
    }
    .await;
    if let Some((c, _open)) = conn {
        c.quit().await;
    }
    result
}
