//! Background NZB replica verification against optional reference Usenet
//! backbones (e.g. Omicron via Easynews/Newshosting).
//!
//! Efficiency & locking invariants:
//! * **Never** holds the SQLite store lock while reading disk or doing NNTP I/O.
//! * Uses pipelined `STAT` (`reborn_nntp::availability::stat_all`, batches of
//!   200 over `account.connections`) to check every segment.
//! * Downloads only a tiny `BODY` sample (first + last segment of each file +
//!   up to 6 random segments, max 16 total) using `body_pipelined`, verifying
//!   each part with `reborn_yenc::decode_part` (CRC32 + size + offset).
//! * Retries only previously missing segments at 10 min, 30 min, 2 h and 6 h;
//!   at 24 h marks the NZB `unavailable`, logs audit events and requeues the job.
//! * Runs weekly maintenance (`STAT` of 32 random segments) with an hourly cap
//!   to detect DMCA takedowns, marking `unavailable` and requeuing on loss.
//! * Processes at most one NZB at a time per account, respecting each account's
//!   configured connection limit.

use crate::store::{IncompleteOutcome, ReplicaAccount, ReplicaWorkItem, Store, StoreError};
use reborn_nntp::{NntpConfig, NntpConnection, NntpError};
use reborn_nzb::{Nzb, Segment};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Synthetic Message-ID used for connection testing (`login + STAT`).
pub const PROBE_MESSAGE_ID: &str = "reborn-probe-nonexistent@probe.invalid";
/// Maximum number of segments downloaded in a BODY integrity sample.
pub const MAX_BODY_SAMPLE: usize = 16;
/// Maximum number of extra random segments added to the BODY sample.
pub const MAX_RANDOM_BODY_SAMPLE: usize = 6;
/// Default number of random segments STAT'd during weekly maintenance.
pub const DEFAULT_MAINT_SAMPLE_SIZE: usize = 32;

/// Tuning knobs for the replica verifier (overridable via env or tests).
#[derive(Debug, Clone)]
pub struct ReplicaConfig {
    /// Delay after `complete` before the first verification check (default 2 min).
    pub first_delay_secs: i64,
    /// Accelerated first-check delay when the worker already verified
    /// `cross_server = true && not_propagated == 0` (default 30 s).
    pub fast_first_delay_secs: i64,
    /// Retry delays after incomplete checks (default 10 m, 30 m, 2 h, 6 h).
    pub retry_delays: Vec<i64>,
    /// Elapsed time from first incomplete check before marking `unavailable`
    /// and requeuing the job (default 24 h).
    pub unavailable_after_secs: i64,
    /// Interval between weekly maintenance checks on `ok` rows (default 7 d).
    pub maintenance_interval_secs: i64,
    /// Number of random segments STAT'd during maintenance (default 32).
    pub maintenance_sample_size: usize,
    /// Maximum number of maintenance checks allowed per rolling hour.
    pub maintenance_per_hour: usize,
    /// Idle poll interval for the background task.
    pub poll_interval: Duration,
    /// Spacing between backfilled `complete` NZBs when adding an account.
    pub backfill_stagger_secs: i64,
    /// Retry backoff after a transient network error.
    pub transient_backoff_secs: i64,
    /// Retry backoff after an authentication / account problem.
    pub account_error_backoff_secs: i64,
}

impl Default for ReplicaConfig {
    fn default() -> Self {
        Self {
            first_delay_secs: 120,
            fast_first_delay_secs: 30,
            retry_delays: vec![600, 1800, 7200, 21_600],
            unavailable_after_secs: 86_400,
            maintenance_interval_secs: 7 * 86_400,
            maintenance_sample_size: DEFAULT_MAINT_SAMPLE_SIZE,
            maintenance_per_hour: 60,
            poll_interval: Duration::from_secs(15),
            backfill_stagger_secs: 15,
            transient_backoff_secs: 600,
            account_error_backoff_secs: 3600,
        }
    }
}

impl ReplicaConfig {
    /// Builds config from environment variables, falling back to defaults.
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Some(v) = env_i64("REBORN_REPLICA_FIRST_DELAY_SECS") {
            cfg.first_delay_secs = v.max(0);
        }
        if let Some(v) = env_i64("REBORN_REPLICA_FAST_DELAY_SECS") {
            cfg.fast_first_delay_secs = v.max(0);
        }
        if let Some(v) = env_usize("REBORN_REPLICA_MAINT_PER_HOUR") {
            cfg.maintenance_per_hour = v;
        }
        if let Some(v) = env_u64("REBORN_REPLICA_POLL_SECS") {
            cfg.poll_interval = Duration::from_secs(v.max(1));
        }
        cfg
    }
}

fn env_i64(k: &str) -> Option<i64> {
    std::env::var(k).ok()?.trim().parse().ok()
}
fn env_u64(k: &str) -> Option<u64> {
    std::env::var(k).ok()?.trim().parse().ok()
}
fn env_usize(k: &str) -> Option<usize> {
    std::env::var(k).ok()?.trim().parse().ok()
}

/// Result of testing connectivity/auth + `STAT` on a replica account.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TestAccountResult {
    pub connected: bool,
    pub authenticated: bool,
    pub stat_ok: bool,
    pub latency_ms: u64,
}

/// Tests an NNTP replica account: connect + login + `STAT` of a nonexistent id.
pub async fn test_account_connection(
    account: &ReplicaAccount,
) -> Result<TestAccountResult, NntpError> {
    let cfg = account.to_nntp_config();
    let started = Instant::now();
    let mut conn = NntpConnection::connect(&cfg).await?;
    let authenticated = conn.info.authenticated;
    // Any clean 223 or 430 reply confirms STAT works after auth.
    let _present = conn.stat(PROBE_MESSAGE_ID).await?;
    conn.quit().await;
    Ok(TestAccountResult {
        connected: true,
        authenticated,
        stat_ok: true,
        latency_ms: started.elapsed().as_millis() as u64,
    })
}

/// Rolling 1-hour counter enforcing `ReplicaConfig::maintenance_per_hour`.
#[derive(Debug, Default)]
pub struct MaintenanceBudget {
    timestamps: VecDeque<i64>,
}

impl MaintenanceBudget {
    pub fn new() -> Self {
        Self::default()
    }

    fn prune(&mut self, now: i64) {
        while let Some(&ts) = self.timestamps.front() {
            if now.saturating_sub(ts) >= 3600 {
                self.timestamps.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn remaining(&mut self, now: i64, limit: usize) -> usize {
        self.prune(now);
        limit.saturating_sub(self.timestamps.len())
    }

    pub fn try_acquire(&mut self, now: i64, limit: usize) -> bool {
        self.prune(now);
        if self.timestamps.len() >= limit {
            return false;
        }
        self.timestamps.push_back(now);
        true
    }
}

/// One segment selected for the small `BODY` integrity sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleTarget {
    pub file_idx: usize,
    pub segment_number: u32,
    pub file_total_segments: u32,
    pub nzb_bytes: u64,
    pub message_id: String,
}

/// Selects the small `BODY` integrity sample for `nzb`:
/// first and last segment of each file (prioritizing larger files first so main
/// media files are always covered) + up to 6 random remaining segments, capped
/// at 16 segments total.
pub fn select_body_sample(nzb: &Nzb) -> Vec<SampleTarget> {
    // Sort each file's segments by 1-based number.
    let sorted_files: Vec<Vec<&Segment>> = nzb
        .files
        .iter()
        .map(|f| {
            let mut segs: Vec<&Segment> = f.segments.iter().collect();
            segs.sort_by_key(|s| s.number);
            segs
        })
        .collect();

    // Order files by total bytes descending so the main file is sampled first.
    let mut file_order: Vec<usize> = (0..sorted_files.len()).collect();
    file_order.sort_by(|&a, &b| {
        let sa: u64 = sorted_files[a].iter().map(|s| s.bytes).sum();
        let sb: u64 = sorted_files[b].iter().map(|s| s.bytes).sum();
        sb.cmp(&sa).then_with(|| a.cmp(&b))
    });

    let mut chosen_keys: HashSet<(usize, usize)> = HashSet::new();
    let mut selected: Vec<(usize, usize)> = Vec::with_capacity(MAX_BODY_SAMPLE);

    for fi in file_order {
        let segs = &sorted_files[fi];
        if segs.is_empty() {
            continue;
        }
        if selected.len() < MAX_BODY_SAMPLE && chosen_keys.insert((fi, 0)) {
            selected.push((fi, 0));
        }
        let last = segs.len() - 1;
        if last > 0 && selected.len() < MAX_BODY_SAMPLE && chosen_keys.insert((fi, last)) {
            selected.push((fi, last));
        }
        if selected.len() >= MAX_BODY_SAMPLE {
            break;
        }
    }

    let extra_budget = MAX_RANDOM_BODY_SAMPLE.min(MAX_BODY_SAMPLE.saturating_sub(selected.len()));
    if extra_budget > 0 {
        let mut remaining: Vec<(usize, usize)> = Vec::new();
        for (fi, segs) in sorted_files.iter().enumerate() {
            for si in 0..segs.len() {
                if !chosen_keys.contains(&(fi, si)) {
                    remaining.push((fi, si));
                }
            }
        }
        let picks = pick_random_indices(remaining.len(), extra_budget);
        for idx in picks {
            selected.push(remaining[idx]);
        }
    }

    // Order by (file_idx, seg_idx) so segment 1 of each file is verified before
    // later segments of the same file (establishing expected part size).
    selected.sort_unstable();
    selected
        .into_iter()
        .map(|(fi, si)| {
            let segs = &sorted_files[fi];
            let seg = segs[si];
            SampleTarget {
                file_idx: fi,
                segment_number: seg.number,
                file_total_segments: segs.len() as u32,
                nzb_bytes: seg.bytes,
                message_id: seg.message_id.clone(),
            }
        })
        .collect()
}

/// Selects up to `count` uniformly random message-ids from `nzb` for weekly
/// maintenance `STAT` sampling.
pub fn select_maintenance_sample(nzb: &Nzb, count: usize) -> Vec<String> {
    let all: Vec<&str> = nzb
        .files
        .iter()
        .flat_map(|f| f.segments.iter().map(|s| s.message_id.as_str()))
        .collect();
    if all.len() <= count {
        return all.into_iter().map(String::from).collect();
    }
    pick_random_indices(all.len(), count)
        .into_iter()
        .map(|i| all[i].to_string())
        .collect()
}

/// Partial Fisher-Yates using OS randomness (`getrandom`).
fn pick_random_indices(len: usize, count: usize) -> Vec<usize> {
    let take = count.min(len);
    if take == 0 {
        return Vec::new();
    }
    let mut pool: Vec<usize> = (0..len).collect();
    let mut out = Vec::with_capacity(take);
    for i in 0..take {
        let rem = len - i;
        let r = random_usize(rem);
        pool.swap(i, i + r);
        out.push(pool[i]);
    }
    out
}

fn random_usize(bound: usize) -> usize {
    if bound <= 1 {
        return 0;
    }
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    (u64::from_le_bytes(bytes) as usize) % bound
}

/// Outcome of downloading and verifying a `BODY` sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodySampleOutcome {
    Ok {
        sampled: usize,
        ok: usize,
    },
    /// Some sampled article vanished (430) between `STAT` and `BODY`.
    Missing(Vec<String>),
    /// At least one sampled article failed yEnc decoding, CRC32 or offset checks.
    Corrupt {
        sampled: usize,
        ok: usize,
        reason: String,
    },
}

/// Fetches all `targets` via `NntpConnection::body_pipelined` and verifies each
/// body with `reborn_yenc::decode_part` (CRC32 + declared size + offset match).
pub async fn verify_body_sample(
    cfg: &NntpConfig,
    targets: &[SampleTarget],
) -> Result<BodySampleOutcome, NntpError> {
    if targets.is_empty() {
        return Ok(BodySampleOutcome::Ok { sampled: 0, ok: 0 });
    }
    let ids: Vec<&str> = targets.iter().map(|t| t.message_id.as_str()).collect();
    let mut attempt = 0u32;
    let bodies = loop {
        attempt += 1;
        let mut conn = NntpConnection::connect(cfg).await?;
        let res = conn.body_pipelined(&ids).await;
        conn.quit().await;
        match res {
            Ok(b) => break b,
            Err(e) if e.is_transient() && attempt < 3 => {
                tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
            }
            Err(e) => return Err(e),
        }
    };

    let mut missing = Vec::new();
    let mut ok_count = 0usize;
    let mut first_corrupt: Option<String> = None;
    // Per file: (part1_decoded_len, declared_file_size) learned from segment 1.
    let mut file_baselines: HashMap<usize, (u64, u64)> = HashMap::new();

    for (target, body_res) in targets.iter().zip(bodies) {
        let raw = match body_res {
            Ok(b) => b,
            Err(NntpError::NotFound) => {
                missing.push(target.message_id.clone());
                continue;
            }
            Err(e) => return Err(e),
        };
        match verify_decoded_part(target, &raw, &mut file_baselines) {
            Ok(()) => ok_count += 1,
            Err(reason) => {
                first_corrupt.get_or_insert(reason);
            }
        }
    }

    if let Some(reason) = first_corrupt {
        return Ok(BodySampleOutcome::Corrupt {
            sampled: targets.len(),
            ok: ok_count,
            reason,
        });
    }
    if !missing.is_empty() {
        return Ok(BodySampleOutcome::Missing(missing));
    }
    Ok(BodySampleOutcome::Ok {
        sampled: targets.len(),
        ok: ok_count,
    })
}

fn verify_decoded_part(
    target: &SampleTarget,
    raw: &[u8],
    baselines: &mut HashMap<usize, (u64, u64)>,
) -> Result<(), String> {
    let decoded = reborn_yenc::decode_part(raw)
        .map_err(|e| format!("segment {} yEnc error: {e}", target.segment_number))?;
    let len = decoded.data.len() as u64;
    if len == 0 && target.nzb_bytes > 0 {
        return Err(format!(
            "segment {} decoded to 0 bytes",
            target.segment_number
        ));
    }
    if let Some(p) = decoded.part
        && p != target.segment_number
    {
        return Err(format!(
            "segment {} part mismatch: yEnc reports part {p}",
            target.segment_number
        ));
    }
    if let Some(t) = decoded.total
        && t != target.file_total_segments
    {
        return Err(format!(
            "segment {} total parts mismatch: yEnc reports {t}, NZB has {}",
            target.segment_number, target.file_total_segments
        ));
    }
    let Some(end) = decoded.offset.checked_add(len) else {
        return Err(format!("segment {} offset overflow", target.segment_number));
    };
    if end > decoded.file_size {
        return Err(format!(
            "segment {} range {}..{} exceeds file size {}",
            target.segment_number, decoded.offset, end, decoded.file_size
        ));
    }
    if target.segment_number == 1 {
        if decoded.offset != 0 {
            return Err(format!(
                "segment 1 expected offset 0, got {}",
                decoded.offset
            ));
        }
        baselines.insert(target.file_idx, (len, decoded.file_size));
    }
    if target.segment_number == target.file_total_segments && end != decoded.file_size {
        return Err(format!(
            "last segment {} ends at {end}, expected file size {}",
            target.segment_number, decoded.file_size
        ));
    }
    if target.file_total_segments > 1
        && target.segment_number > 1
        && let Some(&(part1_len, expected_file_size)) = baselines.get(&target.file_idx)
    {
        if decoded.file_size != expected_file_size {
            return Err(format!(
                "segment {} file size {} disagrees with segment 1 ({expected_file_size})",
                target.segment_number, decoded.file_size
            ));
        }
        let expected_offset = u64::from(target.segment_number - 1).saturating_mul(part1_len);
        if decoded.offset != expected_offset {
            return Err(format!(
                "segment {} offset {} does not match expected {expected_offset}",
                target.segment_number, decoded.offset
            ));
        }
        if target.segment_number < target.file_total_segments && len != part1_len {
            return Err(format!(
                "segment {} decoded size {len} does not match part size {part1_len}",
                target.segment_number
            ));
        }
    }
    Ok(())
}

/// Loads and parses an NZB from disk without holding any database lock during
/// file I/O or zstd decompression.
async fn load_nzb(store: &Store, nzb_dir: &Path, nzb_id: &str) -> Result<Nzb, String> {
    let dir = nzb_dir.to_path_buf();
    let id = nzb_id.to_string();
    let path = store
        .run(move |s| s.nzb_path(&dir, &id))
        .await
        .map_err(|e| format!("nzb lookup: {e}"))?;
    let stored = tokio::fs::read(&path)
        .await
        .map_err(|e| format!("read NZB file: {e}"))?;
    tokio::task::spawn_blocking(move || {
        let xml = crate::nzb_storage::decode(&stored, reborn_protocol::MAX_NZB_BYTES)
            .map_err(|e| format!("decode NZB: {e}"))?;
        Nzb::parse(&xml).map_err(|e| format!("parse NZB: {e}"))
    })
    .await
    .map_err(|e| format!("join NZB decode: {e}"))?
}

/// Runs one verification or maintenance check for one `(nzb_id, account)`.
/// Never holds the store lock during disk I/O or NNTP network operations.
pub async fn check_work_item(
    store: &Store,
    nzb_dir: &Path,
    account: &ReplicaAccount,
    item: ReplicaWorkItem,
    cfg: &ReplicaConfig,
    now: i64,
) -> Result<(), StoreError> {
    let started = Instant::now();
    let nzb = match load_nzb(store, nzb_dir, &item.nzb_id).await {
        Ok(n) => n,
        Err(reason) => {
            let elapsed = started.elapsed().as_millis() as i64;
            let nzb_id = item.nzb_id.clone();
            let label = account.label.clone();
            store
                .run(move |s| {
                    s.record_replica_corrupt(&nzb_id, &label, 0, 0, 0, 0, &reason, elapsed, now)
                })
                .await?;
            return Ok(());
        }
    };

    let all_ids: Vec<String> = nzb
        .files
        .iter()
        .flat_map(|f| f.segments.iter().map(|s| s.message_id.clone()))
        .collect();
    let total = all_ids.len() as i64;
    let nntp_cfg = account.to_nntp_config();

    if item.is_maintenance {
        let sample = select_maintenance_sample(&nzb, cfg.maintenance_sample_size);
        let sample_len = sample.len() as i64;
        match reborn_nntp::availability::stat_all(&nntp_cfg, &sample, account.connections).await {
            Ok(flags) => {
                let elapsed = started.elapsed().as_millis() as i64;
                let missing = flags.iter().filter(|&&f| !f).count() as i64;
                let nzb_id = item.nzb_id.clone();
                let label = account.label.clone();
                if missing == 0 {
                    let maint_secs = cfg.maintenance_interval_secs;
                    store
                        .run(move |s| {
                            s.record_replica_ok(
                                &nzb_id, &label, total, None, elapsed, now, maint_secs,
                            )
                            .map(|_| ())
                        })
                        .await?;
                } else {
                    let requeued = store
                        .run(move |s| {
                            s.record_replica_maintenance_missing(
                                &nzb_id, &label, total, missing, sample_len, elapsed, now,
                            )
                        })
                        .await?;
                    tracing::warn!(
                        nzb = %item.nzb_id,
                        account = %account.label,
                        missing,
                        sample_len,
                        requeued,
                        "weekly maintenance detected missing segments; NZB marked unavailable"
                    );
                }
            }
            Err(e) => {
                let backoff = if e.is_account_problem() {
                    cfg.account_error_backoff_secs
                } else {
                    cfg.transient_backoff_secs
                };
                let msg = e.to_string();
                let nzb_id = item.nzb_id.clone();
                let label = account.label.clone();
                tracing::warn!(
                    nzb = %item.nzb_id,
                    account = %account.label,
                    error = %reborn_core::redact(&msg),
                    "replica maintenance STAT failed"
                );
                store
                    .run(move |s| s.record_replica_error(&nzb_id, &label, &msg, now, backoff))
                    .await?;
            }
        }
        return Ok(());
    }

    // Full or incremental-missing STAT pass.
    let ids_to_stat: Vec<String> = if item.status == "incomplete" && !item.missing_ids.is_empty() {
        item.missing_ids.clone()
    } else {
        all_ids
    };

    let flags =
        match reborn_nntp::availability::stat_all(&nntp_cfg, &ids_to_stat, account.connections)
            .await
        {
            Ok(f) => f,
            Err(e) => {
                let backoff = if e.is_account_problem() {
                    cfg.account_error_backoff_secs
                } else {
                    cfg.transient_backoff_secs
                };
                let msg = e.to_string();
                let nzb_id = item.nzb_id.clone();
                let label = account.label.clone();
                tracing::warn!(
                    nzb = %item.nzb_id,
                    account = %account.label,
                    error = %reborn_core::redact(&msg),
                    "replica STAT failed"
                );
                store
                    .run(move |s| s.record_replica_error(&nzb_id, &label, &msg, now, backoff))
                    .await?;
                return Ok(());
            }
        };

    let missing_ids: Vec<String> = ids_to_stat
        .into_iter()
        .zip(flags)
        .filter_map(|(id, ok)| (!ok).then_some(id))
        .collect();

    if !missing_ids.is_empty() {
        let elapsed = started.elapsed().as_millis() as i64;
        let nzb_id = item.nzb_id.clone();
        let label = account.label.clone();
        let delays = cfg.retry_delays.clone();
        let unavail = cfg.unavailable_after_secs;
        let outcome = store
            .run(move |s| {
                s.record_replica_incomplete(
                    &nzb_id,
                    &label,
                    total,
                    &missing_ids,
                    elapsed,
                    now,
                    &delays,
                    unavail,
                )
            })
            .await?;
        if let IncompleteOutcome::MarkedUnavailable { requeued } = outcome {
            tracing::warn!(
                nzb = %item.nzb_id,
                account = %account.label,
                requeued,
                "NZB still incomplete after 24 h; marked unavailable"
            );
        }
        return Ok(());
    }

    // All segments present: download and verify the small BODY sample.
    let targets = select_body_sample(&nzb);
    match verify_body_sample(&nntp_cfg, &targets).await {
        Ok(BodySampleOutcome::Ok { sampled, ok }) => {
            let elapsed = started.elapsed().as_millis() as i64;
            let nzb_id = item.nzb_id.clone();
            let label = account.label.clone();
            let maint_secs = cfg.maintenance_interval_secs;
            let promoted = store
                .run(move |s| {
                    s.record_replica_ok(
                        &nzb_id,
                        &label,
                        total,
                        Some((sampled as i64, ok as i64)),
                        elapsed,
                        now,
                        maint_secs,
                    )
                })
                .await?;
            if promoted {
                tracing::info!(
                    nzb = %item.nzb_id,
                    elapsed_ms = elapsed,
                    segments = total,
                    sampled,
                    "NZB verified across all replica accounts"
                );
            }
        }
        Ok(BodySampleOutcome::Missing(missing)) => {
            let elapsed = started.elapsed().as_millis() as i64;
            let nzb_id = item.nzb_id.clone();
            let label = account.label.clone();
            let delays = cfg.retry_delays.clone();
            let unavail = cfg.unavailable_after_secs;
            store
                .run(move |s| {
                    s.record_replica_incomplete(
                        &nzb_id, &label, total, &missing, elapsed, now, &delays, unavail,
                    )
                    .map(|_| ())
                })
                .await?;
        }
        Ok(BodySampleOutcome::Corrupt {
            sampled,
            ok,
            reason,
        }) => {
            let elapsed = started.elapsed().as_millis() as i64;
            let nzb_id = item.nzb_id.clone();
            let label = account.label.clone();
            tracing::warn!(
                nzb = %item.nzb_id,
                account = %account.label,
                reason = %reborn_core::redact(&reason),
                "replica BODY sample corrupt"
            );
            store
                .run(move |s| {
                    s.record_replica_corrupt(
                        &nzb_id,
                        &label,
                        total,
                        total,
                        sampled as i64,
                        ok as i64,
                        &reason,
                        elapsed,
                        now,
                    )
                })
                .await?;
        }
        Err(e) => {
            let backoff = if e.is_account_problem() {
                cfg.account_error_backoff_secs
            } else {
                cfg.transient_backoff_secs
            };
            let msg = e.to_string();
            let nzb_id = item.nzb_id.clone();
            let label = account.label.clone();
            tracing::warn!(
                nzb = %item.nzb_id,
                account = %account.label,
                error = %reborn_core::redact(&msg),
                "replica BODY sample network error"
            );
            store
                .run(move |s| s.record_replica_error(&nzb_id, &label, &msg, now, backoff))
                .await?;
        }
    }

    Ok(())
}

/// Processes at most one due NZB per configured account (in parallel across
/// distinct accounts, strictly one NZB at a time per account). Returns how many
/// checks ran.
pub async fn run_due_once(
    store: &Store,
    nzb_dir: &Path,
    cfg: &ReplicaConfig,
    now: i64,
    budget: &Arc<Mutex<MaintenanceBudget>>,
) -> Result<usize, StoreError> {
    let accounts = store.run(|s| s.replica_accounts()).await?;
    if accounts.is_empty() {
        return Ok(0);
    }

    let futs = accounts.into_iter().map(|account| {
        let store = store.clone();
        let nzb_dir = nzb_dir.to_path_buf();
        let cfg = cfg.clone();
        let budget = Arc::clone(budget);
        async move {
            let allow_maint = budget
                .lock()
                .unwrap()
                .remaining(now, cfg.maintenance_per_hour)
                > 0;
            let label = account.label.clone();
            let item = store
                .run(move |s| s.next_due_replica(&label, now, allow_maint))
                .await?;
            let Some(item) = item else {
                return Ok::<usize, StoreError>(0);
            };
            if item.is_maintenance
                && !budget
                    .lock()
                    .unwrap()
                    .try_acquire(now, cfg.maintenance_per_hour)
            {
                return Ok(0);
            }
            check_work_item(&store, &nzb_dir, &account, item, &cfg, now).await?;
            Ok(1)
        }
    });

    let results = futures::future::join_all(futs).await;
    let mut processed = 0usize;
    for r in results {
        processed += r?;
    }
    Ok(processed)
}

/// Drains all checks due at `now` across all configured accounts (useful for
/// deterministic clock-driven tests).
pub async fn run_due_all(
    store: &Store,
    nzb_dir: &Path,
    cfg: &ReplicaConfig,
    now: i64,
    budget: &Arc<Mutex<MaintenanceBudget>>,
) -> Result<usize, StoreError> {
    let mut total = 0usize;
    loop {
        let n = run_due_once(store, nzb_dir, cfg, now, budget).await?;
        total += n;
        if n == 0 {
            return Ok(total);
        }
    }
}

/// Spawns the background replica verification loop (idle when no accounts are
/// configured). Wakes immediately on `wake` notifications or every
/// `cfg.poll_interval`.
pub fn spawn_checker(
    store: Store,
    nzb_dir: PathBuf,
    cfg: ReplicaConfig,
    wake: Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    let budget = Arc::new(Mutex::new(MaintenanceBudget::new()));
    tokio::spawn(async move {
        loop {
            let now = crate::api::now();
            match run_due_once(&store, &nzb_dir, &cfg, now, &budget).await {
                Ok(n) if n > 0 => {
                    tokio::task::yield_now().await;
                    continue;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::error!(error = %e, "replica verification pass failed");
                }
            }
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(cfg.poll_interval) => {}
            }
        }
    })
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use reborn_nzb::NzbFile;

    fn mk_file(name: &str, segs: u32, seg_bytes: u64) -> NzbFile {
        NzbFile {
            poster: "p".into(),
            date: 1,
            subject: format!("\"{name}\" yEnc (1/{segs})"),
            groups: vec!["alt.binaries.test".into()],
            segments: (1..=segs)
                .map(|n| Segment {
                    number: n,
                    bytes: seg_bytes,
                    message_id: format!("{name}-{n}@mock.invalid"),
                })
                .collect(),
        }
    }

    #[test]
    fn sample_picks_first_last_and_up_to_six_random_capped_at_16() {
        let nzb = Nzb {
            meta: vec![],
            files: vec![
                mk_file("big.mkv", 100, 700_000),
                mk_file("par2.par2", 10, 100_000),
            ],
        };
        let s = select_body_sample(&nzb);
        // 2 files -> 4 boundary segments + 6 random = 10 <= 16
        assert_eq!(s.len(), 10);
        assert!(s.iter().any(|t| t.file_idx == 0 && t.segment_number == 1));
        assert!(s.iter().any(|t| t.file_idx == 0 && t.segment_number == 100));
        assert!(s.iter().any(|t| t.file_idx == 1 && t.segment_number == 1));
        assert!(s.iter().any(|t| t.file_idx == 1 && t.segment_number == 10));

        // 12 files -> first+last would be 24, capped at 16, main file always included.
        let mut files = vec![mk_file("main.mkv", 50, 700_000)];
        for i in 0..11 {
            files.push(mk_file(&format!("vol{i}.par2"), 5, 50_000));
        }
        let many = Nzb {
            meta: vec![],
            files,
        };
        let s2 = select_body_sample(&many);
        assert_eq!(s2.len(), MAX_BODY_SAMPLE);
        assert!(s2.iter().any(|t| t.file_idx == 0 && t.segment_number == 1));
        assert!(s2.iter().any(|t| t.file_idx == 0 && t.segment_number == 50));
    }

    #[test]
    fn maintenance_budget_enforces_hourly_cap() {
        let mut b = MaintenanceBudget::new();
        assert!(b.try_acquire(1000, 2));
        assert!(b.try_acquire(1005, 2));
        assert!(!b.try_acquire(1010, 2));
        // After 1 hour passes from the first timestamp, a slot frees up.
        assert!(b.try_acquire(4600, 2));
    }
}
