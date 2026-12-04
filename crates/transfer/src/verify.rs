//! Downloading files back from Usenet using an NZB, in streaming fashion.
//!
//! Used to verify a publication end-to-end (SHA-256 of the reconstructed
//! bytes vs. the original) and as a minimal reference downloader. Segments
//! are fetched in order, decoded, CRC-checked by the yEnc decoder, checked
//! for offset continuity, hashed and optionally written to `out`. Memory
//! use is one segment at a time.

use reborn_core::ResumableSha256;
use reborn_nntp::{NntpConfig, NntpConnection, NntpError};
use reborn_nzb::NzbFile;
use tokio::io::{AsyncWrite, AsyncWriteExt};

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("usenet: {0}")]
    Nntp(#[from] NntpError),
    #[error("segment {segment} is missing on the server")]
    Missing { segment: u32 },
    #[error("segment {segment} is corrupt: {reason}")]
    Corrupt { segment: u32, reason: String },
    #[error("write failed: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedFile {
    /// Name from the yEnc header (the published name).
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// Article bytes fetched (for traffic accounting).
    pub bytes_fetched: u64,
}

pub async fn download_file(
    nntp: &NntpConfig,
    file: &NzbFile,
    mut out: Option<&mut (dyn AsyncWrite + Unpin + Send)>,
) -> Result<DownloadedFile, VerifyError> {
    let mut conn = NntpConnection::connect(nntp).await?;
    let mut segs: Vec<_> = file.segments.iter().collect();
    segs.sort_by_key(|s| s.number);
    let mut sha = ResumableSha256::new();
    let mut expected_offset = 0u64;
    // Prefer the quoted name in the NZB subject over yEnc `name=`, which may
    // be randomized per article in strong obfuscation mode.
    let mut name = file
        .subject
        .split_once('"')
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(n, _)| n.trim())
        .filter(|n| !n.is_empty())
        .unwrap_or("")
        .to_string();
    let mut declared_size = None;
    let mut fetched = 0u64;
    for s in segs {
        let body = match conn.body_with_retries(nntp, &s.message_id).await {
            Ok(b) => b,
            Err(NntpError::NotFound) => return Err(VerifyError::Missing { segment: s.number }),
            Err(e) => return Err(e.into()),
        };
        fetched += body.len() as u64;
        let part = reborn_yenc::decode_part(&body).map_err(|e| VerifyError::Corrupt {
            segment: s.number,
            reason: e.to_string(),
        })?;
        if part.offset != expected_offset {
            return Err(VerifyError::Corrupt {
                segment: s.number,
                reason: format!("offset {} but expected {expected_offset}", part.offset),
            });
        }
        if *declared_size.get_or_insert(part.file_size) != part.file_size {
            return Err(VerifyError::Corrupt {
                segment: s.number,
                reason: "inconsistent file size".into(),
            });
        }
        if name.is_empty() {
            name = part.name.clone();
        }
        sha.update(&part.data);
        if let Some(w) = out.as_mut() {
            w.write_all(&part.data).await?;
        }
        expected_offset += part.data.len() as u64;
    }
    if let Some(w) = out.as_mut() {
        w.flush().await?;
    }
    if declared_size.unwrap_or(0) != expected_offset {
        return Err(VerifyError::Corrupt {
            segment: 0,
            reason: "file is incomplete".into(),
        });
    }
    conn.quit().await;
    Ok(DownloadedFile {
        name,
        size: expected_offset,
        sha256: sha.finalize_hex(),
        bytes_fetched: fetched,
    })
}

/// Cheap availability check (STAT every segment). This proves articles
/// exist, **not** that their content is correct: never use it as an
/// identity/integrity verification.
pub async fn check_availability(
    nntp: &NntpConfig,
    file: &NzbFile,
) -> Result<(u64, u64), NntpError> {
    let mut conn = NntpConnection::connect(nntp).await?;
    let mut present = 0;
    for s in &file.segments {
        if conn.stat(&s.message_id).await? {
            present += 1;
        }
    }
    conn.quit().await;
    Ok((present, file.segments.len() as u64))
}

/// Post-upload check of a job's articles on a Usenet download account.
///
/// Cheap by design: one pipelined `STAT` per article, never a download.
/// With its own account the check streams while the job is still posting
/// (each article is checked `min_age` after it was confirmed, over a few
/// persistent connections), so when posting ends only the last batches are
/// left. Sharing the upload account, it waits until posting ends and uses the
/// connections the posters just freed.
#[derive(Debug, Clone)]
pub struct VerifyTarget {
    /// Download account the articles are checked on.
    pub nntp: NntpConfig,
    /// Parallel connections for the check.
    pub connections: usize,
    /// The download account is not one of the upload accounts: the check
    /// also proves propagation to that server.
    pub cross_server: bool,
    /// Check while the job is still posting (separate account).
    pub background: bool,
    /// Age an article must reach before it is checked while posting
    /// (gives propagation a head start; ignored once posting ends).
    pub min_age: std::time::Duration,
    /// Pauses before re-checking articles that no server has (only paid
    /// when an article is really missing).
    pub grace: Vec<std::time::Duration>,
}

impl VerifyTarget {
    pub const DEFAULT_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(20);
    pub const DEFAULT_GRACE: [std::time::Duration; 3] = [
        std::time::Duration::from_secs(3),
        std::time::Duration::from_secs(10),
        std::time::Duration::from_secs(30),
    ];
}

/// Result of [`JobVerifier::finish`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VerificationReport {
    /// Articles checked.
    pub checked: u64,
    /// On an upload server but not yet on the download account.
    pub not_propagated: u64,
    /// On no server at all: reopened for reposting.
    pub lost: u64,
    pub cross_server: bool,
    /// Time the job waited for the check after posting ended.
    pub waited_ms: u64,
}

/// One article to check: `(file_id, segment index, Message-ID)`.
pub type ArticleRef = (String, u64, String);

type Checked = Vec<(ArticleRef, bool)>;

/// Sender the engine feeds with every confirmed article of a job.
pub type ArticleSender = tokio::sync::mpsc::UnboundedSender<ArticleRef>;

/// Collects a job's articles as they are confirmed and checks them (see
/// [`VerifyTarget`]).
pub struct JobVerifier {
    target: VerifyTarget,
    tx: ArticleSender,
    hold: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<Result<Checked, NntpError>>,
}

impl JobVerifier {
    pub fn new(target: VerifyTarget) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let hold = std::sync::Arc::new(tokio::sync::Notify::new());
        let task = tokio::spawn(stream_check(
            target.nntp.clone(),
            target.connections.max(1),
            target.background.then_some(target.min_age),
            rx,
            std::sync::Arc::clone(&hold),
        ));
        Self {
            target,
            tx,
            hold,
            task,
        }
    }

    /// Where the engine sends confirmed articles.
    pub fn sender(&self) -> ArticleSender {
        self.tx.clone()
    }

    /// Adds every article of a file that was not transferred in this run
    /// (e.g. PAR2 volumes rebuilt from the checkpoint).
    pub fn submit(&self, file_id: &str, file: &NzbFile) {
        for s in &file.segments {
            let _ = self.tx.send((
                file_id.to_string(),
                u64::from(s.number.saturating_sub(1)),
                s.message_id.clone(),
            ));
        }
    }

    /// Ends the stream, waits for the remaining checks and classifies what
    /// the download account lacks: present on an upload server = still
    /// propagating (reported, nothing waits); on no server = re-checked
    /// after the grace pauses and, if still missing, lost. Returns `None` if
    /// the check could not run (network or account problem on the download
    /// account): it never fails a job by itself. The second value lists the
    /// lost articles `(file_id, idx)`.
    pub async fn finish(
        self,
        upload: &[NntpConfig],
        stop: &tokio_util::sync::CancellationToken,
    ) -> Option<(VerificationReport, Vec<(String, u64)>)> {
        let started = std::time::Instant::now();
        drop(self.tx);
        self.hold.notify_one();
        let results = match self.task.await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return skipped(&e),
            Err(e) => {
                tracing::warn!(error = %e, "upload check task failed; skipping the check");
                return None;
            }
        };
        let checked = results.len() as u64;
        let mut suspect: Vec<ArticleRef> = results
            .into_iter()
            .filter_map(|(a, present)| (!present).then_some(a))
            .collect();
        let mut not_propagated = 0u64;
        if self.target.cross_server && !suspect.is_empty() {
            let before = suspect.len();
            suspect = match on_any(upload, suspect).await {
                Ok(r) => r,
                Err(e) => return skipped(&e),
            };
            not_propagated = (before - suspect.len()) as u64;
        }
        for pause in &self.target.grace {
            if suspect.is_empty() || stop.is_cancelled() {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(*pause) => {}
                _ = stop.cancelled() => break,
            }
            suspect = match on_any(upload, suspect).await {
                Ok(r) => r,
                Err(e) => return skipped(&e),
            };
        }
        let report = VerificationReport {
            checked,
            not_propagated,
            lost: suspect.len() as u64,
            cross_server: self.target.cross_server,
            waited_ms: started.elapsed().as_millis() as u64,
        };
        Some((
            report,
            suspect.into_iter().map(|(f, i, _)| (f, i)).collect(),
        ))
    }
}

fn skipped<T>(e: &NntpError) -> Option<T> {
    tracing::warn!(error = %reborn_core::redact(&e.to_string()), "upload check unavailable; skipping it");
    None
}

/// Keeps the articles of `refs` that no server in `accounts` has.
async fn on_any(
    accounts: &[NntpConfig],
    mut refs: Vec<ArticleRef>,
) -> Result<Vec<ArticleRef>, NntpError> {
    for nntp in accounts {
        if refs.is_empty() {
            break;
        }
        let ids: Vec<String> = refs.iter().map(|r| r.2.clone()).collect();
        let flags = reborn_nntp::availability::stat_all(nntp, &ids, 2).await?;
        refs = refs
            .into_iter()
            .zip(flags)
            .filter_map(|(a, present)| (!present).then_some(a))
            .collect();
    }
    Ok(refs)
}

/// Batches articles (full batches of [`reborn_nntp::availability::STAT_BATCH`]
/// once old enough, or a partial one that has waited a while) and checks
/// them over `connections` persistent connections. `min_age == None` holds
/// everything until the stream ends (shared account).
async fn stream_check(
    nntp: NntpConfig,
    connections: usize,
    min_age: Option<std::time::Duration>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<ArticleRef>,
    hold: std::sync::Arc<tokio::sync::Notify>,
) -> Result<Checked, NntpError> {
    use reborn_nntp::availability::STAT_BATCH;
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};
    /// A partial batch is sent once its oldest ready article waited this long.
    const PARTIAL_AFTER: Duration = Duration::from_secs(5);

    let (btx, brx) = tokio::sync::mpsc::channel::<Vec<ArticleRef>>(connections * 2);
    let brx = std::sync::Arc::new(tokio::sync::Mutex::new(brx));
    let failed: std::sync::Arc<std::sync::Mutex<Option<NntpError>>> = Default::default();
    let workers: Vec<_> = (0..connections)
        .map(|_| {
            let nntp = nntp.clone();
            let brx = std::sync::Arc::clone(&brx);
            let failed = std::sync::Arc::clone(&failed);
            tokio::spawn(async move { check_worker(nntp, brx, failed).await })
        })
        .collect();

    let mut pending: VecDeque<(Instant, ArticleRef)> = VecDeque::new();
    let mut open = true;
    while open || !pending.is_empty() {
        if open {
            let now = Instant::now();
            // When the oldest article becomes ready (full batch) or a
            // partial batch is due.
            let due = match (min_age, pending.front()) {
                (Some(age), Some((t, _))) => {
                    let ready = *t + age;
                    let at = if pending.len() >= STAT_BATCH {
                        ready
                    } else {
                        ready + PARTIAL_AFTER
                    };
                    Some(at.saturating_duration_since(now))
                }
                _ => None,
            };
            tokio::select! {
                m = rx.recv() => match m {
                    Some(a) => pending.push_back((Instant::now(), a)),
                    None => open = false,
                },
                _ = tokio::time::sleep(due.unwrap_or(Duration::from_secs(3600))), if due.is_some() => {}
                _ = hold.notified(), if min_age.is_none() => {}
            }
        }
        let now = Instant::now();
        loop {
            let flush = !open;
            let ready = match min_age {
                _ if flush => pending.len(),
                None => 0,
                Some(age) => pending.iter().take_while(|(t, _)| *t + age <= now).count(),
            };
            let oldest_waited = pending
                .front()
                .map(|(t, _)| now.saturating_duration_since(*t + min_age.unwrap_or_default()))
                .unwrap_or_default();
            let take = if ready >= STAT_BATCH {
                STAT_BATCH
            } else if ready > 0 && (flush || oldest_waited >= PARTIAL_AFTER) {
                ready
            } else {
                break;
            };
            let batch: Vec<ArticleRef> = pending.drain(..take).map(|(_, a)| a).collect();
            if btx.send(batch).await.is_err() {
                break;
            }
        }
    }
    drop(btx);
    let mut out = Vec::new();
    for w in workers {
        match w.await {
            Ok(r) => out.extend(r),
            Err(e) => return Err(NntpError::Protocol(format!("check worker: {e}"))),
        }
    }
    if let Some(e) = failed.lock().unwrap().take() {
        return Err(e);
    }
    Ok(out)
}

/// One persistent connection checking batches. After a fatal error it keeps
/// draining batches (unchecked) so the dispatcher never blocks.
async fn check_worker(
    nntp: NntpConfig,
    brx: std::sync::Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Vec<ArticleRef>>>>,
    failed: std::sync::Arc<std::sync::Mutex<Option<NntpError>>>,
) -> Checked {
    let mut out = Vec::new();
    let mut conn: Option<NntpConnection> = None;
    loop {
        let batch = { brx.lock().await.recv().await };
        let Some(batch) = batch else { break };
        if failed.lock().unwrap().is_some() {
            continue;
        }
        let ids: Vec<&str> = batch.iter().map(|a| a.2.as_str()).collect();
        let mut attempt = 0u32;
        let flags = loop {
            attempt += 1;
            let r = match conn.as_mut() {
                Some(c) => c.stat_pipelined(&ids).await,
                None => match NntpConnection::connect(&nntp).await {
                    Ok(c) => conn.insert(c).stat_pipelined(&ids).await,
                    Err(e) => Err(e),
                },
            };
            match r {
                Ok(flags) => break Some(flags),
                Err(e) if e.is_transient() && attempt < 3 => {
                    conn = None;
                    tokio::time::sleep(std::time::Duration::from_millis(300 * u64::from(attempt)))
                        .await;
                }
                Err(e) => {
                    conn = None;
                    failed.lock().unwrap().get_or_insert(e);
                    break None;
                }
            }
        };
        if let Some(flags) = flags {
            out.extend(batch.into_iter().zip(flags));
        }
    }
    if let Some(c) = conn {
        c.quit().await;
    }
    out
}
