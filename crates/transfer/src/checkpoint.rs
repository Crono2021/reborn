//! Local checkpoint store (SQLite, WAL).
//!
//! Persists only metadata: file records, planned/confirmed segments with
//! their Message-IDs, and the hash state at the last contiguous confirmed
//! segment boundary. File content is never written to disk.
//!
//! Invariants:
//! * A segment's Message-ID is written (status `planned`) **before** it is
//!   posted, so after any crash we know which IDs may exist on the server.
//! * `confirmed_contiguous = k` means segments `0..k` are confirmed and
//!   `sha_state` / `crc_state` describe exactly the bytes of those segments.
//! * While a checkpoint is retained, changing its source moves segment rows
//!   to `orphan_segments` (they may still exist on Usenet). Retention removes
//!   the whole checkpoint in a single transaction.

use reborn_core::Sha256State;
use reborn_obfuscate::ObfuscationSeed;
use reborn_providers::Validators;
use rusqlite::{Connection, OptionalExtension, params};
use rusqlite_migration::{M, Migrations};
use std::path::Path;
use std::sync::{Arc, Mutex};

const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE files (
    file_id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    file_index INTEGER NOT NULL,
    original_name TEXT NOT NULL,
    original_path TEXT NOT NULL DEFAULT '[]',
    publish_name TEXT NOT NULL,
    size INTEGER NOT NULL,
    segment_size INTEGER NOT NULL,
    total_segments INTEGER NOT NULL,
    validators TEXT,
    confirmed_contiguous INTEGER NOT NULL DEFAULT 0,
    sha_state TEXT,
    crc_state INTEGER,
    sha256 TEXT,
    status TEXT NOT NULL CHECK (status IN ('in_progress','complete','failed')),
    resets INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX files_job ON files(job_id);
CREATE TABLE segments (
    file_id TEXT NOT NULL REFERENCES files(file_id),
    idx INTEGER NOT NULL,
    message_id TEXT NOT NULL UNIQUE,
    offset INTEGER NOT NULL,
    len INTEGER NOT NULL,
    crc32 INTEGER NOT NULL,
    article_bytes INTEGER,
    status TEXT NOT NULL CHECK (status IN ('planned','confirmed')),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (file_id, idx)
);
CREATE TABLE orphan_segments (
    file_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    message_id TEXT NOT NULL,
    status TEXT NOT NULL,
    reason TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
"#,
    // D32: random poster identity per job, reused on retries and resumes.
    r#"
CREATE TABLE job_identity (
    job_id TEXT PRIMARY KEY,
    poster TEXT NOT NULL,
    message_id_domain TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
"#,
    // D36: private per-job seed for deterministic per-article obfuscation and
    // container metadata sanitization across retries and resumes.
    r#"
ALTER TABLE job_identity ADD COLUMN obfuscation_seed TEXT;
"#,
    // D37: persisted PAR 2.0 volume sets per (parent file, reset generation)
    // so retries and resumes rebuild or recover PAR2 volumes and warnings.
    r#"
CREATE TABLE par2_sets (
    parent_file_id TEXT NOT NULL REFERENCES files(file_id),
    parent_resets INTEGER NOT NULL,
    volume_file_ids TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'in_progress'
        CHECK (state IN ('in_progress','complete','skipped','capped_omitted')),
    capped INTEGER NOT NULL DEFAULT 0,
    redundancy_percent INTEGER NOT NULL DEFAULT 0,
    max_ram_bytes INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (parent_file_id, parent_resets)
);
"#,
    // Streaming container probe metadata captured before sanitization.
    r#"
ALTER TABLE files ADD COLUMN media_info TEXT;
"#,
    // Fast 3-window content fingerprint (head/mid/tail 64 KiB + size).
    r#"
ALTER TABLE files ADD COLUMN sample_hash TEXT;
"#,
    // D40: retention — finished jobs are pruned (files, segments, par2_sets,
    // orphan_segments, job_identity) and disk is reclaimed with incremental
    // auto_vacuum.
    r#"
CREATE INDEX files_status_updated ON files(status, updated_at);
"#,
    // Jobs whose result the coordinator accepted: only these are pruned at
    // the short (completed) retention. A job whose files are all complete
    // may still be unfinished (stopped between files) or undelivered.
    r#"
CREATE TABLE jobs_delivered (
    job_id TEXT PRIMARY KEY,
    delivered_at INTEGER NOT NULL
);
"#,
];

/// Jobs eligible for pruning (`?1`: completed cutoff, `?2`: in-progress
/// cutoff). Shared by the candidate scan and the per-transaction re-check.
const PRUNABLE_HAVING: &str = "HAVING (max(f.updated_at) < ?1
        AND sum(f.status = 'complete') = count(*)
        AND EXISTS (SELECT 1 FROM jobs_delivered d WHERE d.job_id = f.job_id))
     OR max(f.updated_at) < ?2";

/// Retention: a job with only `complete` files is pruned once untouched this
/// long. Completed files may be re-run to rebuild the NZB without re-posting,
/// so they are kept long enough for prompt retries/coordinator reconciles.
pub const PRUNE_COMPLETED_AFTER_SECS: u64 = 6 * 3600;
/// Retention: a job with any `in_progress` file is pruned only once untouched
/// this long, so a worker restart can still resume it.
pub const PRUNE_IN_PROGRESS_AFTER_SECS: u64 = 72 * 3600;
/// Max jobs considered per prune batch.
const PRUNE_BATCH_JOBS: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneStats {
    pub jobs: u64,
    pub files: u64,
    pub segments: u64,
    pub orphan_segments: u64,
    pub par2_sets: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("migration error: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("corrupt record: {0}")]
    Corrupt(String),
    #[error("conflicting record: {0}")]
    Conflict(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRecord {
    pub file_id: String,
    pub job_id: String,
    pub file_index: usize,
    pub original_name: String,
    pub original_path: Vec<String>,
    pub publish_name: String,
    pub size: u64,
    pub segment_size: u64,
    pub total_segments: u64,
    pub validators: Option<Validators>,
    pub confirmed_contiguous: u64,
    pub sha_state: Option<Sha256State>,
    pub crc_state: Option<u32>,
    pub sha256: Option<String>,
    pub sample_hash: Option<String>,
    pub status: FileStatus,
    pub resets: u32,
    pub media_info: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    InProgress,
    Complete,
    Failed,
}

impl FileStatus {
    fn parse(s: &str) -> Result<Self, StoreError> {
        Ok(match s {
            "in_progress" => FileStatus::InProgress,
            "complete" => FileStatus::Complete,
            "failed" => FileStatus::Failed,
            o => return Err(StoreError::Corrupt(format!("status {o}"))),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Par2SetState {
    InProgress,
    Complete,
    Skipped,
    CappedOmitted,
}

impl Par2SetState {
    fn as_str(self) -> &'static str {
        match self {
            Par2SetState::InProgress => "in_progress",
            Par2SetState::Complete => "complete",
            Par2SetState::Skipped => "skipped",
            Par2SetState::CappedOmitted => "capped_omitted",
        }
    }

    fn parse(s: &str) -> Result<Self, StoreError> {
        Ok(match s {
            "in_progress" => Par2SetState::InProgress,
            "complete" => Par2SetState::Complete,
            "skipped" => Par2SetState::Skipped,
            "capped_omitted" => Par2SetState::CappedOmitted,
            o => return Err(StoreError::Corrupt(format!("par2 state {o}"))),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Par2SetRecord {
    pub volume_file_ids: Vec<String>,
    pub state: Par2SetState,
    pub capped: bool,
    pub redundancy_percent: u8,
    pub max_ram_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentRecord {
    pub idx: u64,
    pub message_id: String,
    pub offset: u64,
    pub len: u64,
    pub crc32: u32,
    pub article_bytes: Option<u64>,
    pub confirmed: bool,
}

/// `From:` header and Message-ID domain used for every article of one job.
///
/// Chosen at random for each job (never a fixed value shared by all
/// uploads, which would link them together) and persisted so that a retried
/// or resumed job keeps posting under the same identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PosterIdentity {
    pub poster: String,
    pub message_id_domain: String,
    pub obfuscation_seed: ObfuscationSeed,
}

impl PosterIdentity {
    pub fn random() -> Self {
        let message_id_domain = reborn_core::ids::random_domain();
        Self {
            poster: reborn_core::ids::random_poster(&message_id_domain),
            message_id_domain,
            obfuscation_seed: ObfuscationSeed::random(),
        }
    }
}

/// Thread-safe handle. Methods are synchronous; async callers should use
/// [`CheckpointStore::run`] to execute them off the async runtime threads.
#[derive(Clone)]
pub struct CheckpointStore {
    conn: Arc<Mutex<Connection>>,
}

fn now() -> i64 {
    reborn_core::now_unix()
}

impl CheckpointStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        // New DBs: enable incremental auto-vacuum BEFORE creating tables (the
        // mode is only recordable in an empty database). Existing DBs in
        // another mode are converted once; VACUUM rebuilds the file and may
        // take a few seconds, acceptable at startup.
        let schema_rows = conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
            r.get::<_, i64>(0)
        })?;
        let incremental = conn
            .query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, i64>(0))
            .map(|v| v == 2)?;
        if !incremental || schema_rows == 0 {
            // Must run before the WAL switch below: enabling WAL writes the
            // header page, after which SQLite silently ignores the mode on a
            // new database.
            conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
            if schema_rows > 0 {
                conn.execute("VACUUM", [])?;
            }
        }
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let migrations = Migrations::new(MIGRATIONS.iter().map(|m| M::up(m)).collect());
        migrations.to_latest(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Runs a store operation on the blocking thread pool.
    pub async fn run<R: Send + 'static>(
        &self,
        f: impl FnOnce(&CheckpointStore) -> Result<R, StoreError> + Send + 'static,
    ) -> Result<R, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || f(&s))
            .await
            .expect("checkpoint task panicked")
    }

    /// Inserts the record if absent and returns the stored one. An existing
    /// record keeps its publish name (identifiers persist across retries).
    pub fn get_or_create_file(&self, rec: &FileRecord) -> Result<FileRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        let t = now();
        conn.execute(
            "INSERT INTO files (file_id, job_id, file_index, original_name, original_path, publish_name, size,
                segment_size, total_segments, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'in_progress', ?10, ?10)
             ON CONFLICT(file_id) DO UPDATE SET updated_at = excluded.updated_at",
            params![
                rec.file_id,
                rec.job_id,
                rec.file_index as i64,
                rec.original_name,
                serde_json::to_string(&rec.original_path).unwrap(),
                rec.publish_name,
                rec.size as i64,
                rec.segment_size as i64,
                rec.total_segments as i64,
                t
            ],
        )?;
        let stored = Self::load_file(&conn, &rec.file_id)?
            .ok_or_else(|| StoreError::Corrupt("file vanished".into()))?;
        if stored.size != rec.size || stored.segment_size != rec.segment_size {
            return Err(StoreError::Conflict(format!(
                "file {} already recorded with size {} / segment {}",
                rec.file_id, stored.size, stored.segment_size
            )));
        }
        Ok(stored)
    }

    /// Returns the job's stored poster identity, storing `candidate` first if
    /// the job has none yet (first file of a new job, or a job started
    /// before identities were recorded).
    pub fn job_identity(
        &self,
        job_id: &str,
        candidate: &PosterIdentity,
    ) -> Result<PosterIdentity, StoreError> {
        let conn = self.conn.lock().unwrap();
        let seed_hex = candidate.obfuscation_seed.to_hex();
        conn.execute(
            "INSERT INTO job_identity (job_id, poster, message_id_domain, obfuscation_seed, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(job_id) DO NOTHING",
            params![
                job_id,
                candidate.poster,
                candidate.message_id_domain,
                seed_hex,
                now()
            ],
        )?;
        // A job being (re)started is live again: its files leave the
        // retention window, so a concurrent prune stops before touching them.
        conn.execute(
            "UPDATE files SET updated_at = ?2 WHERE job_id = ?1",
            params![job_id, now()],
        )?;
        // Backfill rows created before migration 3.
        conn.execute(
            "UPDATE job_identity SET obfuscation_seed = ?1
             WHERE job_id = ?2 AND obfuscation_seed IS NULL",
            params![seed_hex, job_id],
        )?;
        let (poster, message_id_domain, stored_seed): (String, String, Option<String>) =
            conn.query_row(
                "SELECT poster, message_id_domain, obfuscation_seed FROM job_identity WHERE job_id = ?1",
                [job_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let obfuscation_seed = stored_seed
            .as_deref()
            .ok_or_else(|| StoreError::Corrupt("missing obfuscation_seed".into()))
            .and_then(|h| {
                ObfuscationSeed::from_hex(h)
                    .map_err(|e| StoreError::Corrupt(format!("obfuscation_seed: {e}")))
            })?;
        Ok(PosterIdentity {
            poster,
            message_id_domain,
            obfuscation_seed,
        })
    }

    /// Deletes checkpoint rows of finished jobs and reclaims their disk space.
    ///
    /// A job is pruned when all its files are `complete` and it has been
    /// untouched for [`PRUNE_COMPLETED_AFTER_SECS`], or when it still has
    /// `in_progress` files but has been untouched for
    /// [`PRUNE_IN_PROGRESS_AFTER_SECS`]. Each job is deleted atomically, and
    /// pruning finishes with `PRAGMA incremental_vacuum` to shrink the file.
    pub fn prune(&self, now_secs: i64) -> Result<PruneStats, StoreError> {
        self.prune_with_ids(now_secs).map(|(stats, _)| stats)
    }

    /// Like [`CheckpointStore::prune`], also returning the `job_id`s removed
    /// so callers can clean up companion artifacts (e.g. cached NZB files).
    pub fn prune_with_ids(&self, now_secs: i64) -> Result<(PruneStats, Vec<String>), StoreError> {
        let cutoff_completed = now_secs - PRUNE_COMPLETED_AFTER_SECS as i64;
        let cutoff_in_progress = now_secs - PRUNE_IN_PROGRESS_AFTER_SECS as i64;
        let mut stats = PruneStats::default();
        let mut pruned_jobs = Vec::new();
        loop {
            // Bound the candidate scan and release the lock between jobs so
            // other checkpoint operations can proceed.
            let prunable: Vec<String> = {
                let conn = self.conn.lock().unwrap();
                let mut st = conn.prepare_cached(&format!(
                    "SELECT f.job_id FROM files f GROUP BY f.job_id {PRUNABLE_HAVING} LIMIT ?3"
                ))?;
                st.query_map(
                    params![
                        cutoff_completed,
                        cutoff_in_progress,
                        PRUNE_BATCH_JOBS as i64
                    ],
                    |r| r.get::<_, String>(0),
                )?
                .collect::<Result<_, _>>()?
            };
            if prunable.is_empty() {
                break;
            }
            for job_id in prunable {
                if self.prune_job(&job_id, cutoff_completed, cutoff_in_progress, &mut stats)? {
                    stats.jobs += 1;
                    pruned_jobs.push(job_id);
                }
            }
        }
        if stats.jobs > 0 || stats.files > 0 {
            let conn = self.conn.lock().unwrap();
            conn.execute_batch("PRAGMA incremental_vacuum;")?;
            // In WAL mode the freed pages only leave the main file (and the
            // WAL stops growing) once they are checkpointed back.
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        }
        Ok((stats, pruned_jobs))
    }

    /// Removes an empty `in_progress` file row (0 confirmed segments) that was
    /// superseded by a new `file_id` (e.g. when the download server reports a
    /// different size than provider metadata), so it does not keep its job from
    /// being pruned at the short completed-job retention window.
    pub fn delete_empty_in_progress_file(&self, file_id: &str) -> Result<bool, StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let eligible = tx
            .query_row(
                "SELECT 1 FROM files
                 WHERE file_id = ?1
                   AND status = 'in_progress'
                   AND confirmed_contiguous = 0
                   AND NOT EXISTS (
                       SELECT 1 FROM segments WHERE file_id = ?1 AND status = 'confirmed'
                   )",
                [file_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !eligible {
            return Ok(false);
        }
        tx.execute("DELETE FROM segments WHERE file_id = ?1", [file_id])?;
        tx.execute("DELETE FROM orphan_segments WHERE file_id = ?1", [file_id])?;
        tx.execute("DELETE FROM par2_sets WHERE parent_file_id = ?1", [file_id])?;
        tx.execute("DELETE FROM files WHERE file_id = ?1", [file_id])?;
        tx.commit()?;
        Ok(true)
    }

    /// Records that the coordinator accepted this job's result, making its
    /// checkpoint eligible for the short retention.
    pub fn mark_job_delivered(&self, job_id: &str, now_secs: i64) -> Result<(), StoreError> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO jobs_delivered (job_id, delivered_at) VALUES (?1, ?2)
             ON CONFLICT (job_id) DO UPDATE SET delivered_at = excluded.delivered_at",
            params![job_id, now_secs],
        )?;
        Ok(())
    }

    /// Re-checks eligibility and removes one job in the same transaction.
    /// A resume can refresh the checkpoint before this transaction, or start
    /// over after it commits. It never inherits a partially deleted checkpoint.
    fn prune_job(
        &self,
        job_id: &str,
        cutoff_completed: i64,
        cutoff_in_progress: i64,
        stats: &mut PruneStats,
    ) -> Result<bool, StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let still_prunable = tx
            .query_row(
                &format!(
                    "SELECT 1 FROM files f WHERE f.job_id = ?3 GROUP BY f.job_id {PRUNABLE_HAVING}"
                ),
                params![cutoff_completed, cutoff_in_progress, job_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !still_prunable {
            return Ok(false);
        }
        let segments = tx.execute(
            "DELETE FROM segments WHERE file_id IN (SELECT file_id FROM files WHERE job_id = ?1)",
            [job_id],
        )?;
        let orphans = tx.execute(
            "DELETE FROM orphan_segments WHERE file_id IN (SELECT file_id FROM files WHERE job_id = ?1)",
            [job_id],
        )?;
        let par2 = tx.execute(
            "DELETE FROM par2_sets WHERE parent_file_id IN (SELECT file_id FROM files WHERE job_id = ?1)",
            [job_id],
        )?;
        let files = tx.execute("DELETE FROM files WHERE job_id = ?1", [job_id])?;
        tx.execute("DELETE FROM job_identity WHERE job_id = ?1", [job_id])?;
        tx.execute("DELETE FROM jobs_delivered WHERE job_id = ?1", [job_id])?;
        tx.commit()?;
        stats.segments += segments as u64;
        stats.orphan_segments += orphans as u64;
        stats.par2_sets += par2 as u64;
        stats.files += files as u64;
        Ok(true)
    }

    pub fn file(&self, file_id: &str) -> Result<Option<FileRecord>, StoreError> {
        Self::load_file(&self.conn.lock().unwrap(), file_id)
    }

    pub fn files_of_job(&self, job_id: &str) -> Result<Vec<FileRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut st =
            conn.prepare("SELECT file_id FROM files WHERE job_id = ?1 ORDER BY file_index")?;
        let ids: Vec<String> = st
            .query_map([job_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        ids.iter()
            .filter_map(|id| Self::load_file(&conn, id).transpose())
            .collect()
    }

    fn load_file(conn: &Connection, file_id: &str) -> Result<Option<FileRecord>, StoreError> {
        let row = conn
            .query_row(
                "SELECT file_id, job_id, file_index, original_name, original_path, publish_name, size, segment_size,
                        total_segments, validators, confirmed_contiguous, sha_state, crc_state, sha256, status, resets, media_info, sample_hash
                 FROM files WHERE file_id = ?1",
                [file_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, i64>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, Option<i64>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, i64>(15)?,
                        r.get::<_, Option<String>>(16)?,
                        r.get::<_, Option<String>>(17)?,
                    ))
                },
            )
            .optional()?;
        let Some(r) = row else { return Ok(None) };
        let corrupt = |w: &str| StoreError::Corrupt(w.to_string());
        Ok(Some(FileRecord {
            file_id: r.0,
            job_id: r.1,
            file_index: r.2 as usize,
            original_name: r.3,
            original_path: serde_json::from_str(&r.4).map_err(|_| corrupt("original_path"))?,
            publish_name: r.5,
            size: r.6 as u64,
            segment_size: r.7 as u64,
            total_segments: r.8 as u64,
            validators: r
                .9
                .map(|v| serde_json::from_str(&v))
                .transpose()
                .map_err(|_| corrupt("validators"))?,
            confirmed_contiguous: r.10 as u64,
            sha_state: r
                .11
                .map(|v| serde_json::from_str(&v))
                .transpose()
                .map_err(|_| corrupt("sha_state"))?,
            crc_state: r.12.map(|c| c as u32),
            sha256: r.13,
            sample_hash: r.17,
            status: FileStatus::parse(&r.14)?,
            resets: r.15 as u32,
            media_info: r.16,
        }))
    }

    pub fn set_validators(&self, file_id: &str, v: &Validators) -> Result<(), StoreError> {
        self.conn.lock().unwrap().execute(
            "UPDATE files SET validators = ?2, updated_at = ?3 WHERE file_id = ?1",
            params![file_id, serde_json::to_string(v).unwrap(), now()],
        )?;
        Ok(())
    }

    pub fn segment(&self, file_id: &str, idx: u64) -> Result<Option<SegmentRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT idx, message_id, offset, len, crc32, article_bytes, status FROM segments
                 WHERE file_id = ?1 AND idx = ?2",
                params![file_id, idx as i64],
                seg_from_row,
            )
            .optional()?)
    }

    pub fn segments(&self, file_id: &str) -> Result<Vec<SegmentRecord>, StoreError> {
        self.segments_from(file_id, 0)
    }

    /// Loads segments for `file_id` starting at `start_idx` (inclusive),
    /// skipping any already-confirmed prefix that `read_loop` will not inspect.
    pub fn segments_from(
        &self,
        file_id: &str,
        start_idx: u64,
    ) -> Result<Vec<SegmentRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare_cached(
            "SELECT idx, message_id, offset, len, crc32, article_bytes, status FROM segments
             WHERE file_id = ?1 AND idx >= ?2 ORDER BY idx",
        )?;
        let rows = st
            .query_map(params![file_id, start_idx as i64], seg_from_row)?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Records the Message-ID a segment will be posted under. Idempotent:
    /// if the segment is already planned, the existing row is returned.
    pub fn plan_segment(
        &self,
        file_id: &str,
        seg: &SegmentRecord,
    ) -> Result<SegmentRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        let inserted = {
            let mut st = conn.prepare_cached(
                "INSERT INTO segments (file_id, idx, message_id, offset, len, crc32, status, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'planned', ?7) ON CONFLICT(file_id, idx) DO NOTHING",
            )?;
            st.execute(params![
                file_id,
                seg.idx as i64,
                seg.message_id,
                seg.offset as i64,
                seg.len as i64,
                seg.crc32 as i64,
                now()
            ])?
        };
        if inserted == 1 {
            return Ok(SegmentRecord {
                idx: seg.idx,
                message_id: seg.message_id.clone(),
                offset: seg.offset,
                len: seg.len,
                crc32: seg.crc32,
                article_bytes: None,
                confirmed: false,
            });
        }
        let mut st = conn.prepare_cached(
            "SELECT idx, message_id, offset, len, crc32, article_bytes, status FROM segments
             WHERE file_id = ?1 AND idx = ?2",
        )?;
        st.query_row(params![file_id, seg.idx as i64], seg_from_row)
            .map_err(Into::into)
    }

    /// Records Message-IDs for a batch of segments in a single SQLite
    /// transaction. Idempotent: any segment already planned returns its
    /// existing row, preserving exact resume semantics with far fewer commits.
    pub fn plan_segments_batch(
        &self,
        file_id: &str,
        segs: &[SegmentRecord],
    ) -> Result<Vec<SegmentRecord>, StoreError> {
        if segs.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ts = now();
        let mut out = Vec::with_capacity(segs.len());
        {
            let mut ins = tx.prepare_cached(
                "INSERT INTO segments (file_id, idx, message_id, offset, len, crc32, status, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'planned', ?7) ON CONFLICT(file_id, idx) DO NOTHING",
            )?;
            let mut sel = tx.prepare_cached(
                "SELECT idx, message_id, offset, len, crc32, article_bytes, status FROM segments
                 WHERE file_id = ?1 AND idx = ?2",
            )?;
            for seg in segs {
                let inserted = ins.execute(params![
                    file_id,
                    seg.idx as i64,
                    seg.message_id,
                    seg.offset as i64,
                    seg.len as i64,
                    seg.crc32 as i64,
                    ts
                ])?;
                if inserted == 1 {
                    out.push(SegmentRecord {
                        idx: seg.idx,
                        message_id: seg.message_id.clone(),
                        offset: seg.offset,
                        len: seg.len,
                        crc32: seg.crc32,
                        article_bytes: None,
                        confirmed: false,
                    });
                } else {
                    out.push(sel.query_row(params![file_id, seg.idx as i64], seg_from_row)?);
                }
            }
        }
        tx.commit()?;
        Ok(out)
    }

    pub fn confirm_segment(
        &self,
        file_id: &str,
        idx: u64,
        article_bytes: u64,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare_cached(
            "UPDATE segments SET status = 'confirmed', article_bytes = ?3, updated_at = ?4
             WHERE file_id = ?1 AND idx = ?2",
        )?;
        let n = st.execute(params![file_id, idx as i64, article_bytes as i64, now()])?;
        if n != 1 {
            return Err(StoreError::Corrupt(format!(
                "confirming unknown segment {idx}"
            )));
        }
        Ok(())
    }

    /// Atomically confirms a batch of posted segments and optionally advances
    /// the contiguous checkpoint in a single SQLite transaction.
    pub fn confirm_and_advance_batch(
        &self,
        file_id: &str,
        confirmed: &[(u64, u64)],
        checkpoint: Option<(u64, &Sha256State, u32)>,
    ) -> Result<(), StoreError> {
        if confirmed.is_empty() && checkpoint.is_none() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let t = now();
        if !confirmed.is_empty() {
            let mut st = tx.prepare_cached(
                "UPDATE segments SET status = 'confirmed', article_bytes = ?3, updated_at = ?4
                 WHERE file_id = ?1 AND idx = ?2",
            )?;
            for &(idx, article_bytes) in confirmed {
                let n = st.execute(params![file_id, idx as i64, article_bytes as i64, t])?;
                if n != 1 {
                    return Err(StoreError::Corrupt(format!(
                        "confirming unknown segment {idx}"
                    )));
                }
            }
        }
        if let Some((contiguous, sha, crc)) = checkpoint {
            let mut st = tx.prepare_cached(
                "UPDATE files SET confirmed_contiguous = ?2, sha_state = ?3, crc_state = ?4, updated_at = ?5
                 WHERE file_id = ?1 AND confirmed_contiguous <= ?2",
            )?;
            st.execute(params![
                file_id,
                contiguous as i64,
                serde_json::to_string(sha).unwrap(),
                crc as i64,
                t,
            ])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records that segments `0..contiguous` are confirmed and stores the
    /// hash states covering exactly those bytes.
    pub fn advance_checkpoint(
        &self,
        file_id: &str,
        contiguous: u64,
        sha: &Sha256State,
        crc: u32,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare_cached(
            "UPDATE files SET confirmed_contiguous = ?2, sha_state = ?3, crc_state = ?4, updated_at = ?5
             WHERE file_id = ?1 AND confirmed_contiguous <= ?2",
        )?;
        st.execute(params![
            file_id,
            contiguous as i64,
            serde_json::to_string(sha).unwrap(),
            crc as i64,
            now()
        ])?;
        Ok(())
    }

    /// Persists streaming container probe metadata early (as soon as headers
    /// are parsed) so a mid-file crash or Range resume never loses it.
    pub fn set_file_media_info(
        &self,
        file_id: &str,
        media_info_json: &str,
    ) -> Result<(), StoreError> {
        self.conn.lock().unwrap().execute(
            "UPDATE files SET media_info = ?2, updated_at = ?3 WHERE file_id = ?1",
            params![file_id, media_info_json, now()],
        )?;
        Ok(())
    }

    pub fn complete_file(&self, file_id: &str, sha256: &str) -> Result<(), StoreError> {
        self.complete_file_with_par2_and_media(file_id, sha256, None, None)
    }

    /// Atomically marks `file_id` complete and (optionally) records its planned
    /// or skipped PAR 2.0 set in the same SQLite transaction so a crash cannot
    /// leave a completed parent without its recovery plan.
    pub fn complete_file_with_par2(
        &self,
        file_id: &str,
        sha256: &str,
        par2: Option<(u32, &Par2SetRecord)>,
    ) -> Result<(), StoreError> {
        self.complete_file_with_par2_and_media(file_id, sha256, par2, None)
    }

    pub fn complete_file_with_par2_and_media(
        &self,
        file_id: &str,
        sha256: &str,
        par2: Option<(u32, &Par2SetRecord)>,
        media_info_json: Option<&str>,
    ) -> Result<(), StoreError> {
        self.complete_file_full(file_id, sha256, None, par2, media_info_json)
    }

    pub fn complete_file_full(
        &self,
        file_id: &str,
        sha256: &str,
        sample_hash: Option<&str>,
        par2: Option<(u32, &Par2SetRecord)>,
        media_info_json: Option<&str>,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let (total, confirmed): (i64, i64) = tx.query_row(
            "SELECT total_segments, (SELECT COUNT(*) FROM segments WHERE file_id = ?1 AND status = 'confirmed')
             FROM files WHERE file_id = ?1",
            [file_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if total != confirmed {
            return Err(StoreError::Conflict(format!(
                "only {confirmed}/{total} segments confirmed"
            )));
        }
        let t = now();
        tx.execute(
            "UPDATE files SET status = 'complete', sha256 = ?2, sample_hash = COALESCE(?3, sample_hash),
                confirmed_contiguous = total_segments, media_info = COALESCE(?4, media_info), updated_at = ?5
             WHERE file_id = ?1",
            params![file_id, sha256, sample_hash, media_info_json, t],
        )?;
        if let Some((parent_resets, set)) = par2 {
            let json = serde_json::to_string(&set.volume_file_ids)
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
            tx.execute(
                "INSERT INTO par2_sets
                    (parent_file_id, parent_resets, volume_file_ids, state, capped, redundancy_percent, max_ram_bytes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(parent_file_id, parent_resets) DO UPDATE SET
                    volume_file_ids = excluded.volume_file_ids,
                    state = excluded.state,
                    capped = excluded.capped,
                    redundancy_percent = excluded.redundancy_percent,
                    max_ram_bytes = excluded.max_ram_bytes",
                params![
                    file_id,
                    parent_resets as i64,
                    json,
                    set.state.as_str(),
                    i64::from(set.capped),
                    i64::from(set.redundancy_percent),
                    set.max_ram_bytes as i64,
                    t,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn fail_file(&self, file_id: &str) -> Result<(), StoreError> {
        self.conn.lock().unwrap().execute(
            "UPDATE files SET status = 'failed', updated_at = ?2 WHERE file_id = ?1",
            params![file_id, now()],
        )?;
        Ok(())
    }

    /// The source changed (or cannot be resumed safely): keep the old
    /// Message-IDs as orphans and start the file over with fresh IDs.
    /// Returns the number of orphaned segments.
    pub fn reset_file(&self, file_id: &str, reason: &str) -> Result<u64, StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let t = now();
        let n = tx.execute(
            "INSERT INTO orphan_segments (file_id, idx, message_id, status, reason, created_at)
             SELECT file_id, idx, message_id, status, ?2, ?3 FROM segments WHERE file_id = ?1",
            params![file_id, reason, t],
        )?;
        tx.execute("DELETE FROM segments WHERE file_id = ?1", [file_id])?;
        // Orphan only the exact PAR2 volume file IDs recorded for this parent
        // (never SQL LIKE, which treats `_`/`%` as wildcards and folds ASCII case).
        let mut vol_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        {
            let mut st =
                tx.prepare("SELECT volume_file_ids FROM par2_sets WHERE parent_file_id = ?1")?;
            let rows = st.query_map([file_id], |r| r.get::<_, String>(0))?;
            for row in rows {
                let json = row?;
                let ids: Vec<String> = serde_json::from_str(&json)
                    .map_err(|e| StoreError::Corrupt(format!("par2_sets: {e}")))?;
                vol_ids.extend(ids);
            }
        }
        let mut n_par2 = 0usize;
        for vid in &vol_ids {
            n_par2 += tx.execute(
                "INSERT INTO orphan_segments (file_id, idx, message_id, status, reason, created_at)
                 SELECT file_id, idx, message_id, status, ?2, ?3 FROM segments WHERE file_id = ?1",
                params![vid, reason, t],
            )?;
            tx.execute("DELETE FROM segments WHERE file_id = ?1", [vid])?;
            tx.execute("DELETE FROM files WHERE file_id = ?1", [vid])?;
        }
        tx.execute("DELETE FROM par2_sets WHERE parent_file_id = ?1", [file_id])?;
        tx.execute(
            "UPDATE files SET confirmed_contiguous = 0, sha_state = NULL, crc_state = NULL, sha256 = NULL, sample_hash = NULL,
                validators = NULL, media_info = NULL, status = 'in_progress', resets = resets + 1, updated_at = ?2 WHERE file_id = ?1",
            params![file_id, t],
        )?;
        tx.commit()?;
        Ok((n + n_par2) as u64)
    }

    /// Persists the PAR 2.0 volume set state for `(parent_file_id, parent_resets)`.
    pub fn record_par2_set(
        &self,
        parent_file_id: &str,
        parent_resets: u32,
        set: &Par2SetRecord,
    ) -> Result<(), StoreError> {
        let json = serde_json::to_string(&set.volume_file_ids)
            .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        self.conn.lock().unwrap().execute(
            "INSERT INTO par2_sets
                (parent_file_id, parent_resets, volume_file_ids, state, capped, redundancy_percent, max_ram_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(parent_file_id, parent_resets) DO UPDATE SET
                volume_file_ids = excluded.volume_file_ids,
                state = excluded.state,
                capped = excluded.capped,
                redundancy_percent = excluded.redundancy_percent,
                max_ram_bytes = excluded.max_ram_bytes",
            params![
                parent_file_id,
                parent_resets as i64,
                json,
                set.state.as_str(),
                i64::from(set.capped),
                i64::from(set.redundancy_percent),
                set.max_ram_bytes as i64,
                now(),
            ],
        )?;
        Ok(())
    }

    /// Marks the PAR 2.0 volume set for `(parent_file_id, parent_resets)` as complete.
    pub fn complete_par2_set(
        &self,
        parent_file_id: &str,
        parent_resets: u32,
    ) -> Result<(), StoreError> {
        self.conn.lock().unwrap().execute(
            "UPDATE par2_sets SET state = 'complete' WHERE parent_file_id = ?1 AND parent_resets = ?2",
            params![parent_file_id, parent_resets as i64],
        )?;
        Ok(())
    }

    /// Returns the stored PAR 2.0 set record for `(parent_file_id, parent_resets)`,
    /// or `None` if no PAR 2.0 set was recorded for that generation.
    pub fn par2_set(
        &self,
        parent_file_id: &str,
        parent_resets: u32,
    ) -> Result<Option<Par2SetRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, String, i64, i64, i64)> = conn
            .query_row(
                "SELECT volume_file_ids, state, capped, redundancy_percent, max_ram_bytes
                 FROM par2_sets
                 WHERE parent_file_id = ?1 AND parent_resets = ?2",
                params![parent_file_id, parent_resets as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((json, state, capped, pct, ram)) => {
                let volume_file_ids: Vec<String> = serde_json::from_str(&json)
                    .map_err(|e| StoreError::Corrupt(format!("par2_sets: {e}")))?;
                Ok(Some(Par2SetRecord {
                    volume_file_ids,
                    state: Par2SetState::parse(&state)?,
                    capped: capped != 0,
                    redundancy_percent: u8::try_from(pct)
                        .map_err(|_| StoreError::Corrupt(format!("par2 pct {pct}")))?,
                    max_ram_bytes: u64::try_from(ram)
                        .map_err(|_| StoreError::Corrupt(format!("par2 ram {ram}")))?,
                }))
            }
        }
    }

    /// Returns `true` when `file_ids` is non-empty and every entry exists in
    /// `files` with status `complete`.
    pub fn all_files_complete(&self, file_ids: &[String]) -> Result<bool, StoreError> {
        if file_ids.is_empty() {
            return Ok(false);
        }
        let conn = self.conn.lock().unwrap();
        for vid in file_ids {
            let status: Option<String> = conn
                .query_row("SELECT status FROM files WHERE file_id = ?1", [vid], |r| {
                    r.get(0)
                })
                .optional()?;
            if status.as_deref() != Some("complete") {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn orphan_message_ids(&self, file_id: &str) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn.prepare("SELECT message_id FROM orphan_segments WHERE file_id = ?1")?;
        Ok(st
            .query_map([file_id], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }
}

fn seg_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SegmentRecord> {
    Ok(SegmentRecord {
        idx: r.get::<_, i64>(0)? as u64,
        message_id: r.get(1)?,
        offset: r.get::<_, i64>(2)? as u64,
        len: r.get::<_, i64>(3)? as u64,
        crc32: r.get::<_, i64>(4)? as u32,
        article_bytes: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        confirmed: r.get::<_, String>(6)? == "confirmed",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec() -> FileRecord {
        FileRecord {
            file_id: "f1".into(),
            job_id: "j1".into(),
            file_index: 0,
            original_name: "a.bin".into(),
            original_path: vec![],
            publish_name: "pub1".into(),
            size: 2000,
            segment_size: 1000,
            total_segments: 2,
            validators: None,
            confirmed_contiguous: 0,
            sha_state: None,
            crc_state: None,
            sha256: None,
            sample_hash: None,
            status: FileStatus::InProgress,
            resets: 0,
            media_info: None,
        }
    }

    fn seg(idx: u64, id: &str) -> SegmentRecord {
        SegmentRecord {
            idx,
            message_id: id.into(),
            offset: idx * 1000,
            len: 1000,
            crc32: 7,
            article_bytes: None,
            confirmed: false,
        }
    }

    #[test]
    fn publish_name_and_message_ids_persist() {
        let s = CheckpointStore::open_in_memory().unwrap();
        let a = s.get_or_create_file(&rec()).unwrap();
        let mut again = rec();
        again.publish_name = "different".into();
        let b = s.get_or_create_file(&again).unwrap();
        assert_eq!(a.publish_name, "pub1");
        assert_eq!(b.publish_name, "pub1", "publish name must survive retries");

        let p = s.plan_segment("f1", &seg(0, "m0@x")).unwrap();
        let p2 = s.plan_segment("f1", &seg(0, "other@x")).unwrap();
        assert_eq!(p.message_id, "m0@x");
        assert_eq!(p2.message_id, "m0@x", "message-id must survive retries");
    }

    #[test]
    fn completion_requires_all_segments() {
        let s = CheckpointStore::open_in_memory().unwrap();
        s.get_or_create_file(&rec()).unwrap();
        s.plan_segment("f1", &seg(0, "m0@x")).unwrap();
        s.plan_segment("f1", &seg(1, "m1@x")).unwrap();
        s.confirm_segment("f1", 0, 1100).unwrap();
        assert!(s.complete_file("f1", "abc").is_err());
        s.confirm_segment("f1", 1, 1100).unwrap();
        s.complete_file("f1", "abc").unwrap();
        assert_eq!(s.file("f1").unwrap().unwrap().status, FileStatus::Complete);
    }

    #[test]
    fn reset_orphans_segments() {
        let s = CheckpointStore::open_in_memory().unwrap();
        s.get_or_create_file(&rec()).unwrap();
        s.plan_segment("f1", &seg(0, "m0@x")).unwrap();
        s.confirm_segment("f1", 0, 1).unwrap();
        assert_eq!(s.reset_file("f1", "source changed").unwrap(), 1);
        assert!(s.segments("f1").unwrap().is_empty());
        assert_eq!(
            s.orphan_message_ids("f1").unwrap(),
            vec!["m0@x".to_string()]
        );
        assert_eq!(s.file("f1").unwrap().unwrap().resets, 1);
    }

    #[test]
    fn persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cp.db");
        {
            let s = CheckpointStore::open(&p).unwrap();
            s.get_or_create_file(&rec()).unwrap();
            s.plan_segment("f1", &seg(0, "m0@x")).unwrap();
            let sha = reborn_core::ResumableSha256::new().snapshot();
            s.advance_checkpoint("f1", 1, &sha, 99).unwrap();
        }
        let s = CheckpointStore::open(&p).unwrap();
        let f = s.file("f1").unwrap().unwrap();
        assert_eq!(f.confirmed_contiguous, 1);
        assert_eq!(f.crc_state, Some(99));
        assert_eq!(s.segment("f1", 0).unwrap().unwrap().message_id, "m0@x");
    }

    #[test]
    fn job_identity_is_chosen_once_per_job_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cp.db");
        let first = PosterIdentity::random();
        {
            let s = CheckpointStore::open(&p).unwrap();
            assert_eq!(s.job_identity("j1", &first).unwrap(), first);
            // A later candidate for the same job is ignored.
            assert_eq!(
                s.job_identity("j1", &PosterIdentity::random()).unwrap(),
                first
            );
        }
        let s = CheckpointStore::open(&p).unwrap();
        assert_eq!(
            s.job_identity("j1", &PosterIdentity::random()).unwrap(),
            first,
            "survives reopen (resume after restart)"
        );
        let other = s.job_identity("j2", &PosterIdentity::random()).unwrap();
        assert_ne!(other.poster, first.poster);
        assert_ne!(other.message_id_domain, first.message_id_domain);
    }

    #[test]
    fn database_from_previous_version_is_upgraded_keeping_rows() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cp.db");
        {
            // Schema as created by releases before D32 (first migration only).
            let mut conn = Connection::open(&p).unwrap();
            Migrations::new(vec![M::up(MIGRATIONS[0])])
                .to_latest(&mut conn)
                .unwrap();
            let r = rec();
            let path_json = serde_json::to_string(&r.original_path).unwrap();
            conn.execute(
                "INSERT INTO files (file_id, job_id, file_index, original_name, original_path, publish_name,
                                    size, segment_size, total_segments, status, resets, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'in_progress', 0, 0, 0)",
                params![
                    r.file_id,
                    r.job_id,
                    r.file_index as i64,
                    r.original_name,
                    path_json,
                    r.publish_name,
                    r.size as i64,
                    r.segment_size as i64,
                    r.total_segments as i64,
                ],
            )
            .unwrap();
            let s = CheckpointStore {
                conn: Arc::new(Mutex::new(conn)),
            };
            s.plan_segment("f1", &seg(0, "m0@x")).unwrap();
        }
        let s = CheckpointStore::open(&p).unwrap();
        assert_eq!(
            s.file("f1").unwrap().unwrap().publish_name,
            rec().publish_name
        );
        assert_eq!(s.segment("f1", 0).unwrap().unwrap().message_id, "m0@x");
        let id = PosterIdentity::random();
        assert_eq!(s.job_identity("j1", &id).unwrap(), id);
    }

    #[test]
    fn database_from_d32_backfills_obfuscation_seed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cp.db");
        {
            // Schema as created by D32 (migrations 0 and 1, no obfuscation_seed column).
            let mut conn = Connection::open(&p).unwrap();
            Migrations::new(vec![M::up(MIGRATIONS[0]), M::up(MIGRATIONS[1])])
                .to_latest(&mut conn)
                .unwrap();
            conn.execute(
                "INSERT INTO job_identity (job_id, poster, message_id_domain, created_at)
                 VALUES ('j1', 'abc@xyz.net', 'xyz.net', 1)",
                [],
            )
            .unwrap();
        }
        let s = CheckpointStore::open(&p).unwrap();
        let candidate = PosterIdentity::random();
        let loaded = s.job_identity("j1", &candidate).unwrap();
        assert_eq!(loaded.poster, "abc@xyz.net");
        assert_eq!(loaded.message_id_domain, "xyz.net");
        assert_eq!(loaded.obfuscation_seed, candidate.obfuscation_seed);
        // Subsequent calls keep the backfilled seed.
        assert_eq!(
            s.job_identity("j1", &PosterIdentity::random()).unwrap(),
            loaded
        );
    }

    #[test]
    fn reset_file_does_not_touch_other_files_with_like_wildcards() {
        let s = CheckpointStore::open_in_memory().unwrap();
        let mut r1 = rec();
        r1.file_id = "episode_1".into();
        let mut r2 = rec();
        r2.file_id = "episodeA1".into();
        s.get_or_create_file(&r1).unwrap();
        s.get_or_create_file(&r2).unwrap();
        let vid1 = "episode_1:r0:par2:a.par2".to_string();
        let vid2 = "episodeA1:r0:par2:b.par2".to_string();
        let mut v1 = rec();
        v1.file_id = vid1.clone();
        v1.total_segments = 1;
        let mut v2 = rec();
        v2.file_id = vid2.clone();
        v2.total_segments = 1;
        s.get_or_create_file(&v1).unwrap();
        s.get_or_create_file(&v2).unwrap();
        s.plan_segment(&vid1, &seg(0, "p1@x")).unwrap();
        s.confirm_segment(&vid1, 0, 100).unwrap();
        s.complete_file(&vid1, "sha_v1").unwrap();
        s.plan_segment(&vid2, &seg(0, "p2@x")).unwrap();
        s.confirm_segment(&vid2, 0, 100).unwrap();
        s.complete_file(&vid2, "sha_v2").unwrap();
        s.record_par2_set(
            "episode_1",
            0,
            &Par2SetRecord {
                volume_file_ids: vec![vid1.clone()],
                state: Par2SetState::Complete,
                capped: false,
                redundancy_percent: 5,
                max_ram_bytes: 128 << 20,
            },
        )
        .unwrap();
        s.record_par2_set(
            "episodeA1",
            0,
            &Par2SetRecord {
                volume_file_ids: vec![vid2.clone()],
                state: Par2SetState::Complete,
                capped: false,
                redundancy_percent: 5,
                max_ram_bytes: 128 << 20,
            },
        )
        .unwrap();

        s.reset_file("episode_1", "changed").unwrap();

        assert!(s.file(&vid1).unwrap().is_none());
        assert_eq!(s.orphan_message_ids(&vid1).unwrap(), vec!["p1@x"]);
        // Sibling whose ID matches SQL LIKE `episode_1:r%` must stay intact.
        assert_eq!(s.file(&vid2).unwrap().unwrap().status, FileStatus::Complete);
        assert_eq!(s.segments(&vid2).unwrap().len(), 1);
        assert!(s.orphan_message_ids(&vid2).unwrap().is_empty());
        assert_eq!(
            s.par2_set("episodeA1", 0).unwrap().unwrap().state,
            Par2SetState::Complete
        );
    }

    fn rec2(file_id: &str, job_id: &str) -> FileRecord {
        let mut r = rec();
        r.file_id = file_id.into();
        r.job_id = job_id.into();
        r.total_segments = 1;
        r.size = 1000;
        r
    }

    fn complete_file_simple(s: &CheckpointStore, file_id: &str) {
        s.get_or_create_file(&rec2(file_id, "j1")).unwrap();
        s.plan_segment(file_id, &seg(0, &format!("m_{file_id}@x")))
            .unwrap();
        s.confirm_segment(file_id, 0, 1).unwrap();
        s.complete_file(file_id, "abc").unwrap();
    }

    fn count(s: &CheckpointStore, sql: &str) -> i64 {
        let conn = s.conn.lock().unwrap();
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// The newest `files.updated_at`: retention boundaries are relative to
    /// it, so tests do not depend on the wall clock ticking mid-test.
    fn last_update(s: &CheckpointStore) -> i64 {
        count(s, "SELECT max(updated_at) FROM files")
    }

    #[test]
    fn prune_completed_job_after_retention() {
        let s = CheckpointStore::open_in_memory().unwrap();
        complete_file_simple(&s, "f1");
        s.mark_job_delivered("j1", 0).unwrap();
        let t = last_update(&s);
        // Younger than the completed cutoff: kept.
        let early = t + PRUNE_COMPLETED_AFTER_SECS as i64;
        assert_eq!(s.prune(early).unwrap().jobs, 0);
        assert!(s.file("f1").unwrap().is_some());
        // Past the cutoff: pruned.
        let late = early + 1;
        let stats = s.prune(late).unwrap();
        assert_eq!(stats.jobs, 1);
        assert_eq!(stats.files, 1);
        assert_eq!(stats.segments, 1);
        assert!(s.file("f1").unwrap().is_none());
        assert_eq!(count(&s, "SELECT count(*) FROM job_identity"), 0);
        assert_eq!(count(&s, "SELECT count(*) FROM segments"), 0);
    }

    #[test]
    fn prune_keeps_jobs_with_in_progress_files_under_72h() {
        let s = CheckpointStore::open_in_memory().unwrap();
        s.get_or_create_file(&rec2("f1", "j1")).unwrap();
        s.plan_segment("f1", &seg(0, "m0@x")).unwrap();
        let t = last_update(&s);
        // in_progress: kept past the 6 h completed cutoff.
        let six_h = t + PRUNE_COMPLETED_AFTER_SECS as i64;
        assert_eq!(s.prune(six_h).unwrap().jobs, 0);
        // Still kept just before 72 h.
        let just_under_72h = t + PRUNE_IN_PROGRESS_AFTER_SECS as i64;
        assert_eq!(s.prune(just_under_72h).unwrap().jobs, 0);
        // Pruned past 72 h.
        let stats = s.prune(just_under_72h + 1).unwrap();
        assert_eq!(stats.jobs, 1);
        assert!(s.file("f1").unwrap().is_none());
    }

    #[test]
    fn prune_mixed_complete_and_in_progress_job_kept() {
        let s = CheckpointStore::open_in_memory().unwrap();
        complete_file_simple(&s, "f1");
        s.get_or_create_file(&rec2("f2", "j1")).unwrap();
        s.plan_segment("f2", &seg(0, "m2@x")).unwrap();
        let t = last_update(&s);
        // Past the completed cutoff, still under 72 h: mixed job kept whole.
        let now = t + PRUNE_COMPLETED_AFTER_SECS as i64 + 1;
        assert_eq!(s.prune(now).unwrap().jobs, 0);
        assert!(s.file("f1").unwrap().is_some());
        assert!(s.file("f2").unwrap().is_some());
    }

    #[test]
    fn undelivered_complete_job_keeps_its_checkpoint_until_72h() {
        // All recorded files complete, but the coordinator never accepted the
        // job (stopped between files, or the result is still pending): a
        // resume must find its Message-IDs.
        let s = CheckpointStore::open_in_memory().unwrap();
        complete_file_simple(&s, "f1");
        let t = last_update(&s);
        assert_eq!(
            s.prune(t + PRUNE_COMPLETED_AFTER_SECS as i64 + 1)
                .unwrap()
                .jobs,
            0
        );
        assert!(s.file("f1").unwrap().is_some());
        let stats = s
            .prune(t + PRUNE_IN_PROGRESS_AFTER_SECS as i64 + 1)
            .unwrap();
        assert_eq!(stats.jobs, 1);
        assert_eq!(count(&s, "SELECT count(*) FROM jobs_delivered"), 0);
    }

    #[test]
    fn restarting_a_job_takes_it_out_of_retention() {
        let s = CheckpointStore::open_in_memory().unwrap();
        s.get_or_create_file(&rec2("f1", "j1")).unwrap();
        s.plan_segment("f1", &seg(0, "m0@x")).unwrap();
        let old = reborn_core::now_unix() - PRUNE_IN_PROGRESS_AFTER_SECS as i64 - 100;
        s.conn
            .lock()
            .unwrap()
            .execute("UPDATE files SET updated_at = ?1", [old])
            .unwrap();
        // a resume starts the job again
        s.job_identity("j1", &PosterIdentity::random()).unwrap();
        assert_eq!(s.prune(reborn_core::now_unix()).unwrap().jobs, 0);
        assert_eq!(s.segments("f1").unwrap().len(), 1);
    }

    #[test]
    fn delivered_marker_goes_with_the_job() {
        let s = CheckpointStore::open_in_memory().unwrap();
        complete_file_simple(&s, "f1");
        s.mark_job_delivered("j1", 0).unwrap();
        let t = last_update(&s);
        assert_eq!(
            s.prune(t + PRUNE_COMPLETED_AFTER_SECS as i64 + 1)
                .unwrap()
                .jobs,
            1
        );
        assert_eq!(count(&s, "SELECT count(*) FROM jobs_delivered"), 0);
    }

    #[test]
    fn prune_removes_related_rows_and_keeps_other_jobs() {
        let s = CheckpointStore::open_in_memory().unwrap();
        // Job A: complete parent with a PAR2 set and an orphaned segment row.
        complete_file_simple(&s, "fa");
        s.mark_job_delivered("j1", 0).unwrap();
        s.record_par2_set(
            "fa",
            0,
            &Par2SetRecord {
                volume_file_ids: vec!["fa_v1".into()],
                state: Par2SetState::Complete,
                capped: false,
                redundancy_percent: 5,
                max_ram_bytes: 128 << 20,
            },
        )
        .unwrap();
        s.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO orphan_segments (file_id, idx, message_id, status, reason, created_at)
                 VALUES ('fa', 0, 'orphan@x', 'planned', 'test', ?1)",
                [reborn_core::now_unix()],
            )
            .unwrap();
        // Job B: also complete, must stay untouched.
        let mut rb = rec2("fb", "jB");
        rb.job_id = "jB".into();
        s.get_or_create_file(&rb).unwrap();
        s.plan_segment("fb", &seg(0, "mb@x")).unwrap();
        s.confirm_segment("fb", 0, 1).unwrap();
        s.complete_file("fb", "def").unwrap();

        let t = reborn_core::now_unix();
        // Move only job A past the cutoff by backdating its updated_at.
        s.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE files SET updated_at = ?1 WHERE file_id = 'fa'",
                [t - PRUNE_COMPLETED_AFTER_SECS as i64 - 1],
            )
            .unwrap();
        let stats = s.prune(t).unwrap();
        assert_eq!(stats.jobs, 1);
        assert_eq!(stats.orphan_segments, 1);
        assert_eq!(stats.par2_sets, 1);
        assert!(s.file("fa").unwrap().is_none());
        assert!(s.par2_set("fa", 0).unwrap().is_none());
        assert_eq!(count(&s, "SELECT count(*) FROM orphan_segments"), 0);
        // Job B untouched.
        assert_eq!(s.file("fb").unwrap().unwrap().status, FileStatus::Complete);
        assert_eq!(s.segments("fb").unwrap().len(), 1);
    }

    #[test]
    fn prune_scans_more_than_one_batch_of_jobs() {
        let s = CheckpointStore::open_in_memory().unwrap();
        // More than one scan batch of jobs must be removed in a single run.
        for j in 0..12 {
            let job = format!("j{j}");
            for f in 0..3 {
                let fid = format!("f{j}_{f}");
                let mut r = rec2(&fid, &job);
                r.total_segments = 400;
                s.get_or_create_file(&r).unwrap();
                for i in 0..400u64 {
                    s.plan_segment(&fid, &seg(i, &format!("m{j}_{f}_{i}@x")))
                        .unwrap();
                }
                for i in 0..400u64 {
                    s.confirm_segment(&fid, i, 1).unwrap();
                }
                s.complete_file(&fid, "abc").unwrap();
            }
        }
        for j in 0..12 {
            s.mark_job_delivered(&format!("j{j}"), 0).unwrap();
        }
        let now = last_update(&s) + PRUNE_COMPLETED_AFTER_SECS as i64 + 1;
        let stats = s.prune(now).unwrap();
        assert_eq!(stats.jobs, 12);
        assert_eq!(stats.files, 36);
        assert_eq!(stats.segments, 14_400);
        assert_eq!(count(&s, "SELECT count(*) FROM files"), 0);
        assert_eq!(count(&s, "SELECT count(*) FROM segments"), 0);
    }

    #[test]
    fn failed_prune_preserves_all_segments_of_a_large_checkpoint() {
        let s = CheckpointStore::open_in_memory().unwrap();
        let mut file = rec2("f1", "j1");
        file.total_segments = 5_001;
        s.get_or_create_file(&file).unwrap();
        s.conn
            .lock()
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE sequence(i) AS (
                     SELECT 0 UNION ALL SELECT i + 1 FROM sequence WHERE i < 5000
                 )
                 INSERT INTO segments (file_id, idx, message_id, offset, len, crc32, status, updated_at)
                 SELECT 'f1', i, 'test-' || i || '@x', i, 1, 0, 'planned', 0 FROM sequence;
                 CREATE TRIGGER reject_file_prune BEFORE DELETE ON files
                 BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;",
            )
            .unwrap();

        let expired = last_update(&s) + PRUNE_IN_PROGRESS_AFTER_SECS as i64 + 1;
        assert!(s.prune(expired).is_err());
        assert!(s.file("f1").unwrap().is_some());
        assert_eq!(s.segments("f1").unwrap().len(), 5_001);
    }

    #[test]
    fn prune_shrinks_file_with_incremental_vacuum() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cp.db");
        let s = CheckpointStore::open(&p).unwrap();
        for f in 0..40 {
            let fid = format!("f{f}");
            let mut r = rec2(&fid, "jbig");
            r.total_segments = 300;
            s.get_or_create_file(&r).unwrap();
            for i in 0..300u64 {
                s.plan_segment(&fid, &seg(i, &format!("m{f}_{i}@x")))
                    .unwrap();
            }
            for i in 0..300u64 {
                s.confirm_segment(&fid, i, 1).unwrap();
            }
            s.complete_file(&fid, "abc").unwrap();
        }
        let t = last_update(&s);
        s.mark_job_delivered("jbig", 0).unwrap();
        let before = p.metadata().unwrap().len();
        let stats = s.prune(t + PRUNE_COMPLETED_AFTER_SECS as i64 + 1).unwrap();
        assert_eq!(stats.jobs, 1);
        let after = p.metadata().unwrap().len();
        assert!(
            after < before,
            "file must shrink after prune + incremental vacuum: {before} -> {after}"
        );
        // And the DB is still usable.
        complete_file_simple(&s, "fnew");
        assert!(s.file("fnew").unwrap().is_some());
    }

    #[test]
    fn existing_wal_db_without_autovacuum_is_converted() {
        // Production checkpoint DBs were created in WAL mode with no
        // auto_vacuum at all.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cp.db");
        {
            let conn = Connection::open(&p).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);
                 INSERT INTO t VALUES (1, 'hello');",
            )
            .unwrap();
            let mode: i64 = conn
                .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, 0);
        }
        let s = CheckpointStore::open(&p).unwrap();
        let conn = s.conn.lock().unwrap();
        let mode: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, 2, "converted to INCREMENTAL");
        let journal: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(journal, "wal");
        let v: String = conn
            .query_row("SELECT v FROM t WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "hello");
    }

    #[test]
    fn existing_db_without_incremental_autovacuum_is_converted() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cp.db");
        // Create a DB in full (non-incremental) auto_vacuum mode with data.
        {
            let conn = Connection::open(&p).unwrap();
            conn.pragma_update(None, "auto_vacuum", "FULL").unwrap();
            conn.execute_batch(
                "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT);
                 INSERT INTO t VALUES (1, 'hello');",
            )
            .unwrap();
        }
        let s = CheckpointStore::open(&p).unwrap();
        let mode: i64 = s
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA auto_vacuum", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, 2, "auto_vacuum must be INCREMENTAL (2)");
        // Data survived the conversion (plus migrations' new tables).
        let v: String = s
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT v FROM t WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "hello");
        // Prune works on the converted DB.
        complete_file_simple(&s, "f1");
        s.mark_job_delivered("j1", 0).unwrap();
        let stats = s
            .prune(last_update(&s) + PRUNE_COMPLETED_AFTER_SECS as i64 + 1)
            .unwrap();
        assert_eq!(stats.jobs, 1);
    }

    #[test]
    fn delete_empty_in_progress_file_unblocks_completed_job_prune() {
        let s = CheckpointStore::open_in_memory().unwrap();
        // Simulate a size-mismatch recovery: old_id stays at 0 confirmed
        // segments, while new_id finishes and the job is delivered.
        let mut old = rec2("f-old", "j-mismatch");
        old.size = 1000;
        s.get_or_create_file(&old).unwrap();

        let mut new_rec = rec2("f-new", "j-mismatch");
        new_rec.size = 1078;
        s.get_or_create_file(&new_rec).unwrap();
        s.plan_segment("f-new", &seg(0, "m_f_new@x")).unwrap();
        s.confirm_segment("f-new", 0, 1).unwrap();
        s.complete_file("f-new", "deadbeef").unwrap();
        s.mark_job_delivered("j-mismatch", 0).unwrap();

        let cutoff = last_update(&s) + PRUNE_COMPLETED_AFTER_SECS as i64 + 1;
        // While f-old exists as in_progress, the job cannot be pruned at 6h.
        let (stats_before, ids_before) = s.prune_with_ids(cutoff).unwrap();
        assert_eq!(stats_before.jobs, 0);
        assert!(ids_before.is_empty());

        // Removing the empty superseded row unblocks the 6h prune.
        assert!(s.delete_empty_in_progress_file("f-old").unwrap());
        // Does not delete completed files.
        assert!(!s.delete_empty_in_progress_file("f-new").unwrap());

        let (stats_after, ids_after) = s.prune_with_ids(cutoff).unwrap();
        assert_eq!(stats_after.jobs, 1);
        assert_eq!(ids_after, vec!["j-mismatch".to_string()]);
    }

    #[test]
    fn plan_segments_batch_persists_and_returns_existing_on_conflict() {
        let s = CheckpointStore::open_in_memory().unwrap();
        let r = rec2("f-batch", "j-batch");
        s.get_or_create_file(&r).unwrap();
        let pre = s.plan_segment("f-batch", &seg(1, "existing@x")).unwrap();
        assert_eq!(pre.message_id, "existing@x");

        let batch = vec![
            seg(0, "m0@x"),
            seg(1, "should-not-overwrite@x"),
            seg(2, "m2@x"),
        ];
        let planned = s.plan_segments_batch("f-batch", &batch).unwrap();
        assert_eq!(planned.len(), 3);
        assert_eq!(planned[0].message_id, "m0@x");
        assert_eq!(planned[1].message_id, "existing@x");
        assert_eq!(planned[2].message_id, "m2@x");
    }
}
