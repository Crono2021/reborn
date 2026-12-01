//! Coordinator persistence and queue logic (SQLite, WAL).
//!
//! Every method takes `now` (unix seconds) so lease behaviour is testable.
//!
//! Guarantees enforced by the database itself:
//! * `jobs.normalized_link` is UNIQUE → a link is queued once.
//! * a partial UNIQUE index allows at most **one active assignment per job**
//!   (`assignments(job_id) WHERE state = 'active'`), so two workers can never
//!   hold a valid assignment for the same job, even under concurrency.
//! * assignment-scoped writes check `assignment_id + lease token hash +
//!   state = active + not expired` in the same transaction (fencing).

use crate::media::{self, Kind, MediaMeta, Problem};
use reborn_core::ids::random_token;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use rusqlite_migration::{M, Migrations};
use serde::Serialize;
use sha2::Digest;
use std::path::Path;
use std::sync::{Arc, Mutex};

const MIGRATIONS: &[&str] = &[
    r#"
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE jobs (
    id TEXT PRIMARY KEY,
    link TEXT NOT NULL,
    normalized_link TEXT NOT NULL UNIQUE,
    source_id TEXT,
    priority INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL CHECK (state IN ('pending','resolving','searching','awaiting_verification','assigned',
        'running','paused','retrying','reused','completed','failed','cancelled')),
    attempts INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 5,
    last_error TEXT,
    worker_id TEXT,
    nzb_id TEXT,
    bytes_total INTEGER NOT NULL DEFAULT 0,
    bytes_confirmed INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    completed_at INTEGER
);
CREATE INDEX jobs_queue ON jobs(state, priority DESC, created_at);
CREATE INDEX jobs_source ON jobs(source_id);
CREATE TABLE workers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    platform TEXT NOT NULL,
    app_version TEXT NOT NULL,
    status TEXT NOT NULL,
    status_detail TEXT,
    revoked INTEGER NOT NULL DEFAULT 0,
    last_seen INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    bytes_downloaded INTEGER NOT NULL DEFAULT 0,
    bytes_uploaded INTEGER NOT NULL DEFAULT 0,
    jobs_completed INTEGER NOT NULL DEFAULT 0,
    jobs_failed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE enrollment_tokens (
    token_hash TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER,
    worker_id TEXT
);
CREATE TABLE assignments (
    id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL REFERENCES jobs(id),
    worker_id TEXT NOT NULL REFERENCES workers(id),
    lease_token_hash TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('active','completed','failed','expired','cancelled','released')),
    assigned_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    last_heartbeat INTEGER,
    ended_at INTEGER
);
CREATE UNIQUE INDEX one_active_assignment_per_job ON assignments(job_id) WHERE state = 'active';
CREATE INDEX assignments_expiry ON assignments(state, expires_at);
CREATE TABLE nzbs (
    id TEXT PRIMARY KEY,
    job_id TEXT,
    provenance TEXT NOT NULL CHECK (provenance IN ('local_generated','indexer','manual_import')),
    state TEXT NOT NULL CHECK (state IN ('partial','complete','verified','unavailable')),
    indexer TEXT,
    size INTEGER NOT NULL,
    xml_sha256 TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE catalog_files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT,
    nzb_id TEXT NOT NULL REFERENCES nzbs(id),
    original_name TEXT NOT NULL,
    publish_name TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT,
    provenance TEXT NOT NULL,
    confidence TEXT NOT NULL CHECK (confidence IN ('confirmed','probable','unverified')),
    worker_id TEXT,
    published_at INTEGER NOT NULL,
    last_verified_at INTEGER
);
CREATE INDEX catalog_sha ON catalog_files(sha256, size);
CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at INTEGER NOT NULL,
    job_id TEXT,
    worker_id TEXT,
    kind TEXT NOT NULL,
    detail TEXT
);
CREATE TABLE admin_sessions (
    token_hash TEXT PRIMARY KEY,
    csrf TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
"#,
    // What each link is: film or series episode, TMDB id, quality and audio.
    r#"
ALTER TABLE jobs ADD COLUMN kind TEXT CHECK (kind IN ('movie','series'));
ALTER TABLE jobs ADD COLUMN tmdb_id INTEGER;
ALTER TABLE jobs ADD COLUMN season INTEGER;
ALTER TABLE jobs ADD COLUMN episode INTEGER;
ALTER TABLE jobs ADD COLUMN quality TEXT;
ALTER TABLE jobs ADD COLUMN audio TEXT;
ALTER TABLE catalog_files ADD COLUMN kind TEXT CHECK (kind IN ('movie','series'));
ALTER TABLE catalog_files ADD COLUMN tmdb_id INTEGER;
ALTER TABLE catalog_files ADD COLUMN season INTEGER;
ALTER TABLE catalog_files ADD COLUMN episode INTEGER;
ALTER TABLE catalog_files ADD COLUMN quality TEXT;
ALTER TABLE catalog_files ADD COLUMN audio TEXT;
CREATE INDEX jobs_kind ON jobs(kind, tmdb_id, season, episode);
CREATE INDEX catalog_kind ON catalog_files(kind, tmdb_id, season, episode);
"#,
    // Paging the jobs list (newest first) without sorting the whole table.
    r#"
CREATE INDEX jobs_created ON jobs(created_at);
CREATE INDEX jobs_kind_created ON jobs(kind, created_at);
CREATE INDEX jobs_state_created ON jobs(state, created_at);
"#,
    r#"
CREATE TABLE external_nzb_jobs (
    guid TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    source TEXT,
    state TEXT NOT NULL CHECK (state IN ('pending','stored','sending','sent','failed','uncertain')),
    nzb_id TEXT REFERENCES nzbs(id) ON DELETE SET NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    telegram_message_id INTEGER,
    retry_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE external_nzb_media (
    guid TEXT NOT NULL REFERENCES external_nzb_jobs(guid) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    tmdb_id INTEGER NOT NULL,
    season INTEGER,
    episode INTEGER,
    quality TEXT NOT NULL,
    audio TEXT NOT NULL
);
CREATE UNIQUE INDEX external_nzb_media_identity
    ON external_nzb_media(guid,kind,tmdb_id,COALESCE(season,-1),COALESCE(episode,-1),quality,audio);
CREATE INDEX external_nzb_queue ON external_nzb_jobs(state,created_at,guid);
CREATE INDEX external_nzb_recent ON external_nzb_jobs(created_at,guid);
"#,
];

mod external_nzb;
pub use external_nzb::{ExternalNzbBatch, ExternalNzbInput, ExternalNzbJob};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("migration: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("not found")]
    NotFound,
    #[error("unauthorized")]
    Unauthorized,
    #[error("lease invalid or expired")]
    LeaseInvalid,
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub fn hash_token(t: &str) -> String {
    data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(t.as_bytes()))
}

fn new_id() -> String {
    reborn_core::ids::random_name_id()
}

#[derive(Debug, Clone, Copy)]
pub struct QueueSettings {
    pub lease_secs: i64,
    pub heartbeat_secs: u64,
    pub max_attempts: i64,
}

impl Default for QueueSettings {
    fn default() -> Self {
        Self {
            lease_secs: 300,
            heartbeat_secs: 60,
            max_attempts: 5,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ImportReport {
    pub added: usize,
    pub duplicates: usize,
    pub invalid: usize,
    /// Added lines whose content was already uploaded or being uploaded
    /// (they go after the new content).
    pub existing: usize,
    /// Why lines were rejected (first 100), by line number (1-based).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rejected: Vec<Rejected>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Rejected {
    pub line: usize,
    pub problem: Problem,
}

const MAX_REJECTED: usize = 100;
const MAX_BULK: usize = 10_000;

/// Filter of the jobs list (also "every job matching" for bulk actions).
#[derive(Debug, Clone, Default)]
pub struct JobFilter {
    pub state: Option<String>,
    pub search: Option<String>,
    pub kind: Option<Kind>,
}

/// `?1` state, `?2` search, `?3` kind.
const JOB_FILTER: &str = "(?1 IS NULL OR state = ?1) AND (?2 IS NULL OR link LIKE '%' || ?2 || '%')
    AND (?3 IS NULL OR kind = ?3)";

impl JobFilter {
    fn params(&self) -> (Option<&str>, Option<&str>, Option<&'static str>) {
        (
            self.state.as_deref(),
            self.search.as_deref(),
            self.kind.map(Kind::as_str),
        )
    }
}

pub enum JobSelection {
    Ids(Vec<String>),
    Filter(JobFilter),
}

#[derive(Debug, Clone, Copy)]
pub enum BulkAction {
    Delete,
    Cancel,
    Retry,
    Priority(i64),
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct BulkReport {
    pub done: usize,
    pub skipped: usize,
}

/// Whether a job's content is repeated: already in the catalog (from another
/// job or an import) or being/already uploaded by another job. Same content =
/// same kind and TMDB id, and for series the same season and episode (quality
/// and audio do not matter). Repeated jobs are uploaded too, after the new ones.
const REPEATED: &str = "(jobs.kind IS NOT NULL AND (
    EXISTS (SELECT 1 FROM catalog_files c WHERE c.job_id IS NOT jobs.id
        AND c.kind = jobs.kind AND c.tmdb_id = jobs.tmdb_id AND c.season IS jobs.season AND c.episode IS jobs.episode)
    OR EXISTS (SELECT 1 FROM jobs o WHERE o.id != jobs.id AND o.state IN ('assigned','running','completed','reused')
        AND o.kind = jobs.kind AND o.tmdb_id = jobs.tmdb_id AND o.season IS jobs.season AND o.episode IS jobs.episode)))";

#[derive(Debug, Clone, Serialize)]
pub struct JobRow {
    pub id: String,
    pub link: String,
    pub normalized_link: String,
    pub source_id: Option<String>,
    pub priority: i64,
    pub state: String,
    pub attempts: i64,
    pub max_attempts: i64,
    pub last_error: Option<String>,
    pub worker_id: Option<String>,
    pub nzb_id: Option<String>,
    pub bytes_total: i64,
    pub bytes_confirmed: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
    pub kind: Option<Kind>,
    pub tmdb_id: Option<i64>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub quality: Option<String>,
    pub audio: Option<String>,
    /// Content already uploaded or being uploaded by another job: this job
    /// waits until the new content is done.
    pub repeated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkerRow {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub status: String,
    pub status_detail: Option<String>,
    pub revoked: bool,
    pub last_seen: i64,
    pub created_at: i64,
    pub bytes_downloaded: i64,
    pub bytes_uploaded: i64,
    pub jobs_completed: i64,
    pub jobs_failed: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogRow {
    pub id: i64,
    pub job_id: Option<String>,
    pub nzb_id: String,
    pub original_name: String,
    pub publish_name: String,
    pub size: i64,
    pub sha256: Option<String>,
    pub provenance: String,
    pub confidence: String,
    pub worker_id: Option<String>,
    pub published_at: i64,
    pub kind: Option<Kind>,
    pub tmdb_id: Option<i64>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub quality: Option<String>,
    pub audio: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Stats {
    pub workers_registered: i64,
    pub workers_connected: i64,
    pub workers_available: i64,
    pub workers_resting: i64,
    pub jobs_pending: i64,
    pub jobs_active: i64,
    pub jobs_completed: i64,
    pub jobs_failed: i64,
    pub jobs_reused: i64,
    pub files_processed: i64,
    pub bytes_downloaded: i64,
    pub bytes_uploaded: i64,
    pub nzbs_generated: i64,
    pub nzbs_imported: i64,
    pub matches_pending_verification: i64,
    /// Estimate: size of content found already published (not measured traffic).
    pub estimated_bytes_saved: i64,
}

pub struct ClaimedAssignment {
    pub assignment: reborn_protocol::Assignment,
}

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    pub settings: QueueSettings,
}

fn job_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        id: r.get(0)?,
        link: r.get(1)?,
        normalized_link: r.get(2)?,
        source_id: r.get(3)?,
        priority: r.get(4)?,
        state: r.get(5)?,
        attempts: r.get(6)?,
        max_attempts: r.get(7)?,
        last_error: r.get(8)?,
        worker_id: r.get(9)?,
        nzb_id: r.get(10)?,
        bytes_total: r.get(11)?,
        bytes_confirmed: r.get(12)?,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
        completed_at: r.get(15)?,
        kind: kind_at(r, 16)?,
        tmdb_id: r.get(17)?,
        season: r.get(18)?,
        episode: r.get(19)?,
        quality: r.get(20)?,
        audio: r.get(21)?,
        repeated: r.get(22)?,
    })
}

/// Columns of [`JobRow`], read `FROM jobs` (the table must not be aliased).
static JOB_COLS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "id, link, normalized_link, source_id, priority, state, attempts, max_attempts, last_error,
        worker_id, nzb_id, bytes_total, bytes_confirmed, created_at, updated_at, completed_at,
        kind, tmdb_id, season, episode, quality, audio, {REPEATED}"
    )
});

fn invalid_meta(p: Problem) -> StoreError {
    StoreError::Invalid(format!("invalid {}", p.as_str()))
}

fn kind_at(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<Kind>> {
    Ok(r.get::<_, Option<String>>(i)?
        .as_deref()
        .and_then(Kind::parse))
}

impl Store {
    pub fn open(path: &Path, settings: QueueSettings) -> Result<Self, StoreError> {
        Self::init(Connection::open(path)?, settings)
    }

    pub fn open_in_memory(settings: QueueSettings) -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?, settings)
    }

    fn init(mut conn: Connection, settings: QueueSettings) -> Result<Self, StoreError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        Migrations::new(MIGRATIONS.iter().map(|m| M::up(m)).collect()).to_latest(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            settings,
        })
    }

    /// Runs `f` on the blocking pool (rusqlite is synchronous).
    pub async fn run<R: Send + 'static>(
        &self,
        f: impl FnOnce(&Store) -> Result<R, StoreError> + Send + 'static,
    ) -> Result<R, StoreError> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || f(&s))
            .await
            .expect("store task panicked")
    }

    /// Records an event not tied to a transaction.
    pub fn log_event(&self, job: Option<&str>, kind: &str, detail: Option<&str>, now: i64) {
        let c = self.conn.lock().unwrap();
        Self::event(&c, now, job, None, kind, detail);
    }

    fn event(
        conn: &Connection,
        now: i64,
        job: Option<&str>,
        worker: Option<&str>,
        kind: &str,
        detail: Option<&str>,
    ) {
        let _ = conn.execute(
            "INSERT INTO events (at, job_id, worker_id, kind, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now, job, worker, kind, detail],
        );
    }

    // ───────────── settings ─────────────

    pub fn queue_paused(&self) -> Result<bool, StoreError> {
        let c = self.conn.lock().unwrap();
        Ok(c.query_row(
            "SELECT value FROM settings WHERE key = 'queue_paused'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|v| v == "1"))
    }

    pub fn set_queue_paused(&self, paused: bool) -> Result<(), StoreError> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO settings (key, value) VALUES ('queue_paused', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [if paused { "1" } else { "0" }],
        )?;
        Ok(())
    }

    /// Free-form setting (`None` if unset).
    pub fn setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        let c = self.conn.lock().unwrap();
        Ok(
            c.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?,
        )
    }

    /// Sets (`Some`) or removes (`None`) a setting.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<(), StoreError> {
        let c = self.conn.lock().unwrap();
        match value {
            Some(v) => c.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, v],
            )?,
            None => c.execute("DELETE FROM settings WHERE key = ?1", [key])?,
        };
        Ok(())
    }

    /// Aggregate figures for workers (no identities). `day_start` is the
    /// unix time of the current day's 00:00 UTC.
    pub fn network_overview(
        &self,
        now: i64,
        offline_after: i64,
        day_start: i64,
    ) -> Result<reborn_protocol::NetworkOverview, StoreError> {
        let c = self.conn.lock().unwrap();
        let q = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Result<u64, StoreError> {
            Ok(c.query_row(sql, p, |r| r.get::<_, Option<i64>>(0))?
                .unwrap_or(0)
                .max(0) as u64)
        };
        let latest = match c
            .query_row(
                "SELECT value FROM settings WHERE key = 'latest_worker_version'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            Some(v) => Some(v),
            None => {
                let mut st = c.prepare("SELECT app_version FROM workers WHERE revoked = 0")?;
                let versions = st
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                versions
                    .into_iter()
                    .filter_map(|v| reborn_protocol::parse_version(&v).map(|p| (p, v)))
                    .max_by_key(|(p, _)| *p)
                    .map(|(_, v)| v)
            }
        };
        Ok(reborn_protocol::NetworkOverview {
            jobs_pending: q(
                "SELECT COUNT(*) FROM jobs WHERE state IN ('pending','retrying')",
                &[],
            )?,
            jobs_active: q(
                "SELECT COUNT(*) FROM jobs WHERE state IN ('assigned','running')",
                &[],
            )?,
            workers_active: q(
                "SELECT COUNT(*) FROM workers WHERE revoked = 0 AND last_seen > ?1",
                &[&(now - offline_after)],
            )?,
            files_published_today: q(
                "SELECT COUNT(*) FROM catalog_files WHERE provenance = 'local_generated' AND published_at >= ?1",
                &[&day_start],
            )?,
            bytes_published_today: q(
                "SELECT SUM(size) FROM catalog_files WHERE provenance = 'local_generated' AND published_at >= ?1",
                &[&day_start],
            )?,
            latest_worker_version: latest,
        })
    }

    // ───────────── links / jobs ─────────────

    /// Adds bare links without metadata (CSV `link,priority` accepted). Only for
    /// tests and tooling: the admin API requires [`Store::import_typed`].
    /// Lines starting with `#` and blank lines are ignored. Duplicates are
    /// detected by the normalized form.
    pub fn import_links(
        &self,
        text: &str,
        default_priority: i64,
        now: i64,
    ) -> Result<ImportReport, StoreError> {
        self.import_lines(text, now, |line| {
            if line.eq_ignore_ascii_case("link,priority") {
                return Err(None);
            }
            let (link, prio) = match line.rsplit_once(',') {
                Some((l, p)) if p.trim().parse::<i64>().is_ok() => {
                    (l.trim().trim_matches('"'), p.trim().parse().unwrap())
                }
                _ => (line.trim_matches('"'), default_priority),
            };
            Ok((link.to_string(), prio.clamp(-1000, 1000), None))
        })
    }

    /// Adds films or series episodes, every line complete (see
    /// [`crate::media`] for the formats). Incomplete lines are rejected and
    /// reported with the reason.
    pub fn import_typed(
        &self,
        text: &str,
        kind: Kind,
        now: i64,
    ) -> Result<ImportReport, StoreError> {
        self.import_lines(text, now, |line| {
            if media::is_header(line) {
                return Err(None);
            }
            let (link, prio, meta) = media::parse_line(line, kind).map_err(Some)?;
            Ok((link, prio, Some(meta)))
        })
    }

    /// `parse` returns `Err(None)` to skip a line, `Err(Some(p))` to reject it.
    fn import_lines(
        &self,
        text: &str,
        now: i64,
        parse: impl Fn(&str) -> Result<(String, i64, Option<MediaMeta>), Option<Problem>>,
    ) -> Result<ImportReport, StoreError> {
        if text.len() > 16 * 1024 * 1024 {
            return Err(StoreError::Invalid("import too large".into()));
        }
        let mut rep = ImportReport::default();
        let reject = |rep: &mut ImportReport, line: usize, problem: Problem| {
            rep.invalid += 1;
            if rep.rejected.len() < MAX_REJECTED {
                rep.rejected.push(Rejected { line, problem });
            }
        };
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        for (n, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (link, prio, meta) = match parse(line) {
                Ok(v) => v,
                Err(None) => continue,
                Err(Some(p)) => {
                    reject(&mut rep, n + 1, p);
                    continue;
                }
            };
            let Some(norm) = reborn_provider_alldebrid::normalize_link(&link) else {
                reject(&mut rep, n + 1, Problem::Link);
                continue;
            };
            let m = meta.as_ref();
            // Repeated content is added too (it goes after the new content);
            // the report only says how many.
            if let Some(m) = m {
                let uploaded: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM catalog_files
                        WHERE kind = ?1 AND tmdb_id = ?2 AND season IS ?3 AND episode IS ?4)
                     OR EXISTS (SELECT 1 FROM jobs WHERE state IN ('assigned','running','completed','reused')
                        AND kind = ?1 AND tmdb_id = ?2 AND season IS ?3 AND episode IS ?4)",
                    params![m.kind.as_str(), m.tmdb_id, m.season, m.episode],
                    |r| r.get(0),
                )?;
                if uploaded {
                    rep.existing += 1;
                }
            }
            let inserted = tx.execute(
                "INSERT INTO jobs (id, link, normalized_link, priority, state, max_attempts, created_at, updated_at,
                    kind, tmdb_id, season, episode, quality, audio)
                 VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(normalized_link) DO NOTHING",
                params![
                    new_id(),
                    link,
                    norm,
                    prio,
                    self.settings.max_attempts,
                    now,
                    m.map(|m| m.kind.as_str()),
                    m.map(|m| m.tmdb_id),
                    m.and_then(|m| m.season),
                    m.and_then(|m| m.episode),
                    m.map(|m| m.quality.as_str()),
                    m.map(|m| m.audio.as_str())
                ],
            )?;
            if inserted == 1 {
                rep.added += 1
            } else {
                rep.duplicates += 1
            }
        }
        tx.commit()?;
        Ok(rep)
    }

    pub fn job(&self, id: &str) -> Result<JobRow, StoreError> {
        let c = self.conn.lock().unwrap();
        c.query_row(
            &format!("SELECT {} FROM jobs WHERE id = ?1", *JOB_COLS),
            [id],
            job_from_row,
        )
        .optional()?
        .ok_or(StoreError::NotFound)
    }

    pub fn list_jobs(
        &self,
        state: Option<&str>,
        search: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<JobRow>, StoreError> {
        self.list_jobs_in(state, search, None, limit, offset)
    }

    /// Like [`Store::list_jobs`], optionally only films or only series.
    pub fn list_jobs_in(
        &self,
        state: Option<&str>,
        search: Option<&str>,
        kind: Option<Kind>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<JobRow>, StoreError> {
        let f = JobFilter {
            state: state.map(Into::into),
            search: search.map(Into::into),
            kind,
        };
        Ok(self.jobs_page(&f, limit, offset)?.0)
    }

    /// One page of the jobs matching `f` (newest first) and how many match.
    pub fn jobs_page(
        &self,
        f: &JobFilter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<JobRow>, i64), StoreError> {
        let c = self.conn.lock().unwrap();
        let total: i64 = c.query_row(
            &format!("SELECT COUNT(*) FROM jobs WHERE {JOB_FILTER}"),
            f.params(),
            |r| r.get(0),
        )?;
        let mut st = c.prepare(&format!(
            "SELECT {} FROM jobs WHERE {JOB_FILTER}
             ORDER BY created_at DESC, rowid DESC LIMIT ?4 OFFSET ?5",
            *JOB_COLS
        ))?;
        let rows = st
            .query_map(
                params![
                    f.state.as_deref(),
                    f.search.as_deref(),
                    f.kind.map(Kind::as_str),
                    limit.clamp(1, 1000),
                    offset.max(0)
                ],
                job_from_row,
            )?
            .collect::<Result<_, _>>()?;
        Ok((rows, total))
    }

    /// Sets what a job is (validated) and copies it to its catalog entries.
    pub fn set_job_meta(&self, id: &str, meta: MediaMeta, now: i64) -> Result<(), StoreError> {
        let m = meta.validate().map_err(invalid_meta)?;
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        let n = tx.execute(
            "UPDATE jobs SET kind = ?2, tmdb_id = ?3, season = ?4, episode = ?5, quality = ?6, audio = ?7,
                updated_at = ?8 WHERE id = ?1",
            params![id, m.kind.as_str(), m.tmdb_id, m.season, m.episode, m.quality, m.audio, now],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound);
        }
        tx.execute(
            "UPDATE catalog_files SET kind = ?2, tmdb_id = ?3, season = ?4, episode = ?5, quality = ?6, audio = ?7
             WHERE job_id = ?1",
            params![id, m.kind.as_str(), m.tmdb_id, m.season, m.episode, m.quality, m.audio],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Sets what one catalog entry is (validated).
    pub fn set_catalog_meta(&self, id: i64, meta: MediaMeta) -> Result<(), StoreError> {
        let m = meta.validate().map_err(invalid_meta)?;
        let n = self.conn.lock().unwrap().execute(
            "UPDATE catalog_files SET kind = ?2, tmdb_id = ?3, season = ?4, episode = ?5, quality = ?6, audio = ?7
             WHERE id = ?1",
            params![id, m.kind.as_str(), m.tmdb_id, m.season, m.episode, m.quality, m.audio],
        )?;
        if n == 0 {
            Err(StoreError::NotFound)
        } else {
            Ok(())
        }
    }

    pub fn set_priority(&self, id: &str, priority: i64, now: i64) -> Result<(), StoreError> {
        Self::priority_tx(&self.conn.lock().unwrap(), id, priority, now)
    }

    fn priority_tx(c: &Connection, id: &str, priority: i64, now: i64) -> Result<(), StoreError> {
        let n = c.execute(
            "UPDATE jobs SET priority = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, priority.clamp(-1000, 1000), now],
        )?;
        if n == 0 {
            Err(StoreError::NotFound)
        } else {
            Ok(())
        }
    }

    /// Cancels a job. An active assignment is ended: the worker learns it at
    /// its next heartbeat and its lease token stops being accepted.
    pub fn cancel_job(&self, id: &str, now: i64) -> Result<(), StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        Self::cancel_tx(&tx, id, now)?;
        tx.commit()?;
        Ok(())
    }

    fn cancel_tx(tx: &Connection, id: &str, now: i64) -> Result<(), StoreError> {
        let n = tx.execute(
            "UPDATE jobs SET state = 'cancelled', updated_at = ?2 WHERE id = ?1
                AND state NOT IN ('completed','reused','cancelled')",
            params![id, now],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound);
        }
        tx.execute(
            "UPDATE assignments SET state = 'cancelled', ended_at = ?2 WHERE job_id = ?1 AND state = 'active'",
            params![id, now],
        )?;
        Self::event(tx, now, Some(id), None, "cancelled", None);
        Ok(())
    }

    /// Removes a job that no worker is working on. Its published NZB and
    /// catalog entries stay (they are removed from the catalog); the link can
    /// be imported again afterwards.
    pub fn delete_job(&self, id: &str, now: i64) -> Result<(), StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        Self::delete_tx(&tx, id, now)?;
        tx.commit()?;
        Ok(())
    }

    fn delete_tx(tx: &Connection, id: &str, now: i64) -> Result<(), StoreError> {
        let busy: bool = tx
            .query_row(
                "SELECT state IN ('assigned','running')
                    OR EXISTS (SELECT 1 FROM assignments WHERE job_id = ?1 AND state = 'active')
                 FROM jobs WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        if busy {
            return Err(StoreError::Invalid(
                "the job is in progress: cancel it first".into(),
            ));
        }
        tx.execute("DELETE FROM assignments WHERE job_id = ?1", [id])?;
        tx.execute(
            "UPDATE catalog_files SET job_id = NULL WHERE job_id = ?1",
            [id],
        )?;
        tx.execute("UPDATE nzbs SET job_id = NULL WHERE job_id = ?1", [id])?;
        tx.execute("DELETE FROM jobs WHERE id = ?1", [id])?;
        Self::event(tx, now, Some(id), None, "deleted", None);
        Ok(())
    }

    /// Puts a failed/cancelled job back in the queue with a fresh attempt budget.
    pub fn retry_job(&self, id: &str, now: i64) -> Result<(), StoreError> {
        Self::retry_tx(&self.conn.lock().unwrap(), id, now)
    }

    fn retry_tx(c: &Connection, id: &str, now: i64) -> Result<(), StoreError> {
        let n = c.execute(
            "UPDATE jobs SET state = 'pending', attempts = 0, last_error = NULL, updated_at = ?2
             WHERE id = ?1 AND state IN ('failed','cancelled')",
            params![id, now],
        )?;
        if n == 0 {
            Err(StoreError::NotFound)
        } else {
            Ok(())
        }
    }

    /// Applies one action to the selected jobs (explicit ids, or every job
    /// matching a filter) in a single transaction, with set-based SQL so even
    /// hundreds of thousands of jobs take little time. Jobs the action does
    /// not apply to (e.g. deleting one in progress) are skipped and counted.
    pub fn bulk_jobs(
        &self,
        selection: &JobSelection,
        action: BulkAction,
        now: i64,
    ) -> Result<BulkReport, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS bulk_ids (id TEXT PRIMARY KEY); DELETE FROM bulk_ids;",
        )?;
        let selected = match selection {
            JobSelection::Ids(ids) => {
                let mut ins = tx.prepare("INSERT OR IGNORE INTO bulk_ids (id) VALUES (?1)")?;
                for id in ids.iter().take(MAX_BULK) {
                    ins.execute([id])?;
                }
                ids.len().min(MAX_BULK)
            }
            JobSelection::Filter(f) => tx.execute(
                &format!("INSERT INTO bulk_ids (id) SELECT id FROM jobs WHERE {JOB_FILTER}"),
                f.params(),
            )?,
        };
        const IN_BULK: &str = "id IN (SELECT id FROM bulk_ids)";
        let done = match action {
            BulkAction::Delete => {
                // never a job a worker holds
                tx.execute(
                    "DELETE FROM bulk_ids WHERE id IN (SELECT id FROM jobs WHERE state IN ('assigned','running'))
                        OR id IN (SELECT job_id FROM assignments WHERE state = 'active')",
                    [],
                )?;
                tx.execute("DELETE FROM assignments WHERE job_id IN (SELECT id FROM bulk_ids)", [])?;
                tx.execute(
                    "UPDATE catalog_files SET job_id = NULL WHERE job_id IN (SELECT id FROM bulk_ids)",
                    [],
                )?;
                tx.execute("UPDATE nzbs SET job_id = NULL WHERE job_id IN (SELECT id FROM bulk_ids)", [])?;
                tx.execute(&format!("DELETE FROM jobs WHERE {IN_BULK}"), [])?
            }
            BulkAction::Cancel => {
                let open = "state NOT IN ('completed','reused','cancelled')";
                tx.execute(
                    &format!(
                        "UPDATE assignments SET state = 'cancelled', ended_at = ?1 WHERE state = 'active'
                         AND job_id IN (SELECT id FROM jobs WHERE {IN_BULK} AND {open})"
                    ),
                    [now],
                )?;
                tx.execute(
                    &format!("UPDATE jobs SET state = 'cancelled', updated_at = ?1 WHERE {IN_BULK} AND {open}"),
                    [now],
                )?
            }
            BulkAction::Retry => tx.execute(
                &format!(
                    "UPDATE jobs SET state = 'pending', attempts = 0, last_error = NULL, updated_at = ?1
                     WHERE {IN_BULK} AND state IN ('failed','cancelled')"
                ),
                [now],
            )?,
            BulkAction::Priority(p) => tx.execute(
                &format!("UPDATE jobs SET priority = ?1, updated_at = ?2 WHERE {IN_BULK}"),
                params![p.clamp(-1000, 1000), now],
            )?,
        };
        tx.execute("DELETE FROM bulk_ids", [])?;
        Self::event(
            &tx,
            now,
            None,
            None,
            "bulk",
            Some(&format!("{action:?}: {done} of {selected}")),
        );
        tx.commit()?;
        Ok(BulkReport {
            done,
            skipped: selected.saturating_sub(done),
        })
    }

    // ───────────── workers ─────────────

    pub fn create_enrollment_token(
        &self,
        label: &str,
        ttl_secs: i64,
        now: i64,
    ) -> Result<String, StoreError> {
        let token = format!("enr_{}", random_token());
        self.conn.lock().unwrap().execute(
            "INSERT INTO enrollment_tokens (token_hash, label, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash_token(&token), label.chars().take(100).collect::<String>(), now, now + ttl_secs],
        )?;
        Ok(token)
    }

    /// One-time enrollment: consumes the enrollment token, returns (id, token).
    pub fn register_worker(
        &self,
        enrollment_token: &str,
        name: &str,
        platform: &str,
        app_version: &str,
        now: i64,
    ) -> Result<(String, String), StoreError> {
        let clean = |s: &str| {
            s.chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect::<String>()
        };
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = tx.execute(
            "UPDATE enrollment_tokens SET used_at = ?2 WHERE token_hash = ?1 AND used_at IS NULL AND expires_at > ?2",
            params![hash_token(enrollment_token), now],
        )?;
        if n != 1 {
            return Err(StoreError::Unauthorized);
        }
        let id = new_id();
        let token = format!("wkr_{}", random_token());
        tx.execute(
            "INSERT INTO workers (id, name, token_hash, platform, app_version, status, last_seen, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'available', ?6, ?6)",
            params![id, clean(name), hash_token(&token), clean(platform), clean(app_version), now],
        )?;
        tx.execute(
            "UPDATE enrollment_tokens SET worker_id = ?2 WHERE token_hash = ?1",
            params![hash_token(enrollment_token), id],
        )?;
        Self::event(&tx, now, None, Some(&id), "worker_registered", None);
        tx.commit()?;
        Ok((id, token))
    }

    /// Resolves a worker token to a non-revoked worker id and records last_seen.
    pub fn authenticate_worker(&self, token: &str, now: i64) -> Result<String, StoreError> {
        let c = self.conn.lock().unwrap();
        let id: Option<String> = c
            .query_row(
                "SELECT id FROM workers WHERE token_hash = ?1 AND revoked = 0",
                [hash_token(token)],
                |r| r.get(0),
            )
            .optional()?;
        let id = id.ok_or(StoreError::Unauthorized)?;
        c.execute(
            "UPDATE workers SET last_seen = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(id)
    }

    pub fn set_worker_status(
        &self,
        id: &str,
        status: &str,
        detail: Option<&str>,
        now: i64,
    ) -> Result<(), StoreError> {
        let detail = detail.map(|d| reborn_core::redact(d).chars().take(300).collect::<String>());
        self.conn.lock().unwrap().execute(
            "UPDATE workers SET status = ?2, status_detail = ?3, last_seen = ?4 WHERE id = ?1",
            params![id, status, detail, now],
        )?;
        Ok(())
    }

    /// Revokes a worker; its active assignments are released immediately.
    pub fn revoke_worker(&self, id: &str, now: i64) -> Result<(), StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        let n = tx.execute("UPDATE workers SET revoked = 1 WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(StoreError::NotFound);
        }
        let jobs: Vec<String> = {
            let mut st = tx.prepare(
                "SELECT job_id FROM assignments WHERE worker_id = ?1 AND state = 'active'",
            )?;
            st.query_map([id], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        tx.execute(
            "UPDATE assignments SET state = 'released', ended_at = ?2 WHERE worker_id = ?1 AND state = 'active'",
            params![id, now],
        )?;
        for j in jobs {
            tx.execute(
                "UPDATE jobs SET state = CASE WHEN attempts < max_attempts THEN 'retrying' ELSE 'failed' END,
                    worker_id = NULL, updated_at = ?2 WHERE id = ?1 AND state IN ('assigned','running')",
                params![j, now],
            )?;
        }
        Self::event(&tx, now, None, Some(id), "worker_revoked", None);
        tx.commit()?;
        Ok(())
    }

    pub fn list_workers(&self, now: i64, offline_after: i64) -> Result<Vec<WorkerRow>, StoreError> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, name, platform, app_version, status, status_detail, revoked, last_seen, created_at,
                    bytes_downloaded, bytes_uploaded, jobs_completed, jobs_failed FROM workers ORDER BY created_at",
        )?;
        let rows = st.query_map([], |r| {
            let last_seen: i64 = r.get(7)?;
            let status: String = r.get(4)?;
            Ok(WorkerRow {
                id: r.get(0)?,
                name: r.get(1)?,
                platform: r.get(2)?,
                app_version: r.get(3)?,
                status: if now - last_seen > offline_after {
                    "disconnected".into()
                } else {
                    status
                },
                status_detail: r.get(5)?,
                revoked: r.get::<_, i64>(6)? != 0,
                last_seen,
                created_at: r.get(8)?,
                bytes_downloaded: r.get(9)?,
                bytes_uploaded: r.get(10)?,
                jobs_completed: r.get(11)?,
                jobs_failed: r.get(12)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ───────────── assignments (pull + leases) ─────────────

    /// Atomically assigns the highest-priority runnable job to `worker_id`.
    /// Next job to hand out: new content first, repeated content only when no
    /// new content is waiting; then priority and age. One query per state so
    /// SQLite walks the `jobs_queue` index in order and stops at the first
    /// match instead of sorting every pending job.
    fn next_job(
        tx: &Connection,
        supports_nzb_source: bool,
    ) -> Result<Option<(String, String, i64)>, StoreError> {
        let compatible_source = if supports_nzb_source {
            ""
        } else {
            "AND normalized_link NOT LIKE 'https://nzbindex.com/download/%'"
        };
        for only_new in [true, false] {
            let new_filter = if only_new {
                format!("AND NOT {REPEATED}")
            } else {
                String::new()
            };
            let mut best: Option<(i64, i64, String, String, i64)> = None;
            for state in ["pending", "retrying"] {
                let sql = format!(
                    "SELECT priority, created_at, id, link, attempts FROM jobs
                     WHERE state = ?1 AND attempts < max_attempts
                       AND NOT EXISTS (SELECT 1 FROM assignments a WHERE a.job_id = jobs.id AND a.state = 'active')
                       {new_filter} {compatible_source}
                     ORDER BY priority DESC, created_at ASC LIMIT 1"
                );
                let row: Option<(i64, i64, String, String, i64)> = tx
                    .query_row(&sql, [state], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                    })
                    .optional()?;
                // higher priority, then older
                if let Some(r) = row
                    && best.as_ref().is_none_or(|b| (-r.0, r.1) < (-b.0, b.1))
                {
                    best = Some(r);
                }
            }
            if let Some((_, _, id, link, attempts)) = best {
                return Ok(Some((id, link, attempts)));
            }
        }
        Ok(None)
    }

    pub fn claim(
        &self,
        worker_id: &str,
        now: i64,
    ) -> Result<Option<ClaimedAssignment>, StoreError> {
        self.claim_with_nzb_source(worker_id, now, false)
    }

    /// Claims a job while respecting worker support for direct NZB source URLs.
    /// `claim` remains the conservative behavior for existing callers.
    pub fn claim_with_nzb_source(
        &self,
        worker_id: &str,
        now: i64,
        supports_nzb_source: bool,
    ) -> Result<Option<ClaimedAssignment>, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let paused = tx
            .query_row(
                "SELECT value FROM settings WHERE key = 'queue_paused'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|v| v == "1");
        if paused {
            return Ok(None);
        }
        // One active job per worker.
        let busy: i64 = tx.query_row(
            "SELECT COUNT(*) FROM assignments WHERE worker_id = ?1 AND state = 'active' AND expires_at > ?2",
            params![worker_id, now],
            |r| r.get(0),
        )?;
        if busy > 0 {
            return Ok(None);
        }
        let job = Self::next_job(&tx, supports_nzb_source)?;
        let Some((job_id, link, attempts)) = job else {
            return Ok(None);
        };
        let assignment_id = new_id();
        let lease_token = format!("lse_{}", random_token());
        let attempt = attempts + 1;
        let expires = now + self.settings.lease_secs;
        tx.execute(
            "INSERT INTO assignments (id, job_id, worker_id, lease_token_hash, attempt, state, assigned_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, ?7)",
            params![assignment_id, job_id, worker_id, hash_token(&lease_token), attempt, now, expires],
        )?;
        tx.execute(
            "UPDATE jobs SET state = 'assigned', attempts = ?2, worker_id = ?3, updated_at = ?4 WHERE id = ?1",
            params![job_id, attempt, worker_id, now],
        )?;
        tx.execute(
            "UPDATE workers SET status = 'transferring' WHERE id = ?1",
            [worker_id],
        )?;
        Self::event(
            &tx,
            now,
            Some(&job_id),
            Some(worker_id),
            "assigned",
            Some(&format!("attempt {attempt}")),
        );
        tx.commit()?;
        Ok(Some(ClaimedAssignment {
            assignment: reborn_protocol::Assignment {
                job_id,
                assignment_id,
                lease_token,
                attempt: attempt as u32,
                link,
                assigned_at: now,
                lease_expires_at: expires,
                heartbeat_interval_secs: self.settings.heartbeat_secs,
            },
        }))
    }

    /// Validates the fencing triple inside `tx`; returns the job id.
    fn check_lease(
        tx: &rusqlite::Transaction<'_>,
        worker_id: &str,
        assignment_id: &str,
        lease_token: &str,
        now: i64,
    ) -> Result<String, StoreError> {
        let row: Option<(String, String, String, i64)> = tx
            .query_row(
                "SELECT job_id, worker_id, state, expires_at FROM assignments WHERE id = ?1 AND lease_token_hash = ?2",
                params![assignment_id, hash_token(lease_token)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        match row {
            Some((job, w, state, exp)) if w == worker_id && state == "active" && exp > now => {
                Ok(job)
            }
            Some((_, w, _, _)) if w != worker_id => Err(StoreError::Unauthorized),
            _ => Err(StoreError::LeaseInvalid),
        }
    }

    /// Renews the lease and records progress. `Err(LeaseInvalid)` means the
    /// worker must stop posting at once.
    pub fn heartbeat(
        &self,
        worker_id: &str,
        assignment_id: &str,
        lease_token: &str,
        p: &reborn_protocol::ProgressReport,
        source_id: Option<&str>,
        now: i64,
    ) -> Result<(i64, Option<reborn_protocol::StopReason>), StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = Self::check_lease(&tx, worker_id, assignment_id, lease_token, now)?;
        let expires = now + self.settings.lease_secs;
        tx.execute(
            "UPDATE assignments SET expires_at = ?2, last_heartbeat = ?3 WHERE id = ?1",
            params![assignment_id, expires, now],
        )?;
        tx.execute(
            "UPDATE jobs SET state = 'running', bytes_total = ?2, bytes_confirmed = ?3, updated_at = ?4,
                source_id = COALESCE(?5, source_id) WHERE id = ?1",
            params![job, p.bytes_total as i64, p.bytes_confirmed as i64, now, source_id],
        )?;
        // Content already published by another job (same provider id)?
        let mut stop = None;
        if let Some(sid) = source_id {
            let other: Option<String> = tx
                .query_row(
                    "SELECT id FROM jobs WHERE source_id = ?1 AND id != ?2 AND state IN ('completed','reused') LIMIT 1",
                    params![sid, job],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(o) = other {
                tx.execute(
                    "UPDATE jobs SET state = 'reused', nzb_id = o.nzb_id, completed_at = ?3, updated_at = ?3,
                        kind = COALESCE(jobs.kind, o.kind), tmdb_id = COALESCE(jobs.tmdb_id, o.tmdb_id),
                        season = COALESCE(jobs.season, o.season), episode = COALESCE(jobs.episode, o.episode),
                        quality = COALESCE(jobs.quality, o.quality), audio = COALESCE(jobs.audio, o.audio)
                     FROM (SELECT nzb_id, kind, tmdb_id, season, episode, quality, audio FROM jobs WHERE id = ?2) AS o
                     WHERE jobs.id = ?1",
                    params![job, o, now],
                )?;
                tx.execute(
                    "UPDATE assignments SET state = 'released', ended_at = ?2 WHERE id = ?1",
                    params![assignment_id, now],
                )?;
                Self::event(&tx, now, Some(&job), Some(worker_id), "reused", Some(&o));
                stop = Some(reborn_protocol::StopReason::AlreadyAvailable);
            }
        }
        tx.commit()?;
        Ok((expires, stop))
    }

    /// Stores the NZB and completes the job. Idempotent: repeating the same
    /// completion for an already-completed assignment succeeds.
    pub fn complete(
        &self,
        worker_id: &str,
        req: &reborn_protocol::CompleteRequest,
        nzb_dir: &Path,
        now: i64,
    ) -> Result<String, StoreError> {
        self.complete_once(worker_id, req, nzb_dir, now)
            .map(|(id, _)| id)
    }

    /// The NZB id if this assignment was already completed (same worker and
    /// lease token).
    fn completed_nzb(
        c: &Connection,
        worker_id: &str,
        req: &reborn_protocol::CompleteRequest,
    ) -> Result<Option<String>, StoreError> {
        let done: Option<(String, String)> = c
            .query_row(
                "SELECT a.state, j.nzb_id FROM assignments a JOIN jobs j ON j.id = a.job_id
                 WHERE a.id = ?1 AND a.lease_token_hash = ?2 AND a.worker_id = ?3",
                params![req.assignment_id, hash_token(&req.lease_token), worker_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                },
            )
            .optional()?;
        Ok(done
            .filter(|(state, _)| state == "completed")
            .map(|(_, nzb_id)| nzb_id))
    }

    /// Like [`Store::complete`]; the flag is `true` only for the call that
    /// actually completed the job (not for an idempotent repeat).
    pub fn complete_once(
        &self,
        worker_id: &str,
        req: &reborn_protocol::CompleteRequest,
        nzb_dir: &Path,
        now: i64,
    ) -> Result<(String, bool), StoreError> {
        let nzb = reborn_nzb::Nzb::parse(req.nzb_xml.as_bytes())
            .map_err(|e| StoreError::Invalid(format!("NZB: {e}")))?;
        if req.files.len() != nzb.files.len() {
            return Err(StoreError::Invalid("file list does not match NZB".into()));
        }
        for f in &req.files {
            if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(StoreError::Invalid("invalid sha256".into()));
            }
        }
        // Idempotency: already completed by this same assignment? Checked
        // before compressing too, so a worker retrying after a timeout gets
        // its answer at once instead of waiting for another compression.
        if let Some(nzb_id) = Self::completed_nzb(&self.conn.lock().unwrap(), worker_id, req)? {
            return Ok((nzb_id, false));
        }
        // Compressed outside the database lock (0.05 s for the NZB of a
        // 10 GB file, 0.6 s for a 215 GB upload; see `nzb_storage`).
        let stored = crate::nzb_storage::compress(req.nzb_xml.as_bytes())
            .map_err(|e| StoreError::Invalid(format!("storage: {e}")))?;
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(nzb_id) = Self::completed_nzb(&tx, worker_id, req)? {
            return Ok((nzb_id, false));
        }
        let job = Self::check_lease(&tx, worker_id, &req.assignment_id, &req.lease_token, now)?;
        let nzb_id = new_id();
        let xml_sha = data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(req.nzb_xml.as_bytes()));
        std::fs::create_dir_all(nzb_dir)
            .map_err(|e| StoreError::Invalid(format!("storage: {e}")))?;
        let path = nzb_dir.join(crate::nzb_storage::file_name(&nzb_id));
        std::fs::write(&path, &stored).map_err(|e| StoreError::Invalid(format!("storage: {e}")))?;
        tx.execute(
            "INSERT INTO nzbs (id, job_id, provenance, state, size, xml_sha256, created_at)
             VALUES (?1, ?2, 'local_generated', 'complete', ?3, ?4, ?5)",
            params![nzb_id, job, req.nzb_xml.len() as i64, xml_sha, now],
        )?;
        // The catalog entries take what the job is (set at import).
        for f in &req.files {
            tx.execute(
                "INSERT INTO catalog_files (job_id, nzb_id, original_name, publish_name, size, sha256, provenance,
                    confidence, worker_id, published_at, kind, tmdb_id, season, episode, quality, audio)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, 'local_generated', 'confirmed', ?7, ?8,
                    kind, tmdb_id, season, episode, quality, audio FROM jobs WHERE id = ?1",
                params![job, nzb_id, f.original_name, f.publish_name, f.size as i64, f.sha256.to_ascii_lowercase(), worker_id, now],
            )?;
        }
        tx.execute(
            "UPDATE assignments SET state = 'completed', ended_at = ?2 WHERE id = ?1",
            params![req.assignment_id, now],
        )?;
        tx.execute(
            "UPDATE jobs SET state = 'completed', nzb_id = ?2, completed_at = ?3, updated_at = ?3,
                source_id = COALESCE(?4, source_id), bytes_confirmed = bytes_total WHERE id = ?1",
            params![job, nzb_id, now, req.source_id],
        )?;
        tx.execute(
            "UPDATE workers SET jobs_completed = jobs_completed + 1, bytes_downloaded = bytes_downloaded + ?2,
                bytes_uploaded = bytes_uploaded + ?3, status = 'available' WHERE id = ?1",
            params![worker_id, req.bytes_downloaded as i64, req.bytes_uploaded as i64],
        )?;
        Self::event(
            &tx,
            now,
            Some(&job),
            Some(worker_id),
            "completed",
            Some(&nzb_id),
        );
        tx.commit()?;
        Ok((nzb_id, true))
    }

    pub fn fail(
        &self,
        worker_id: &str,
        req: &reborn_protocol::FailRequest,
        now: i64,
    ) -> Result<(), StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = Self::check_lease(&tx, worker_id, &req.assignment_id, &req.lease_token, now)?;
        let err = reborn_core::redact(&req.error)
            .chars()
            .take(500)
            .collect::<String>();
        tx.execute(
            "UPDATE assignments SET state = 'failed', ended_at = ?2 WHERE id = ?1",
            params![req.assignment_id, now],
        )?;
        tx.execute(
            "UPDATE jobs SET state = CASE WHEN ?2 AND attempts < max_attempts THEN 'retrying' ELSE 'failed' END,
                last_error = ?3, worker_id = NULL, updated_at = ?4 WHERE id = ?1",
            params![job, req.retryable, err, now],
        )?;
        tx.execute(
            "UPDATE workers SET jobs_failed = jobs_failed + 1 WHERE id = ?1",
            [worker_id],
        )?;
        Self::event(&tx, now, Some(&job), Some(worker_id), "failed", Some(&err));
        tx.commit()?;
        Ok(())
    }

    /// Expires leases past their deadline and requeues their jobs (or fails
    /// them when out of attempts). Returns the number of expired leases.
    pub fn reap_expired(&self, now: i64) -> Result<usize, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired: Vec<(String, String)> = {
            let mut st = tx.prepare(
                "SELECT id, job_id FROM assignments WHERE state = 'active' AND expires_at <= ?1",
            )?;
            st.query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        };
        for (a, job) in &expired {
            tx.execute(
                "UPDATE assignments SET state = 'expired', ended_at = ?2 WHERE id = ?1",
                params![a, now],
            )?;
            tx.execute(
                "UPDATE jobs SET state = CASE WHEN attempts < max_attempts THEN 'retrying' ELSE 'failed' END,
                    last_error = 'lease expired (worker stopped responding)', worker_id = NULL, updated_at = ?2
                 WHERE id = ?1 AND state IN ('assigned','running')",
                params![job, now],
            )?;
            Self::event(&tx, now, Some(job), None, "lease_expired", Some(a));
        }
        tx.commit()?;
        Ok(expired.len())
    }

    // ───────────── NZB / catalog / stats ─────────────

    pub fn nzb_path(&self, nzb_dir: &Path, id: &str) -> Result<std::path::PathBuf, StoreError> {
        let c = self.conn.lock().unwrap();
        let exists: Option<String> = c
            .query_row("SELECT id FROM nzbs WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        let id = exists.ok_or(StoreError::NotFound)?;
        // ids are generated by us ([a-z2-7]); never derived from user input.
        // NZBs stored by older versions are plain `{id}.nzb`.
        let stored = nzb_dir.join(crate::nzb_storage::file_name(&id));
        let legacy = nzb_dir.join(format!("{id}.nzb"));
        Ok(if !stored.exists() && legacy.exists() {
            legacy
        } else {
            stored
        })
    }

    /// Imports an NZB that was not generated by our workers. `provenance` is
    /// `manual_import` or `indexer`; `confidence` starts as `unverified` (or
    /// `probable` after evaluation) and only becomes `confirmed` through a
    /// verification or an explicit admin review.
    pub fn import_nzb(
        &self,
        xml: &str,
        provenance: &str,
        indexer: Option<&str>,
        confidence: &str,
        nzb_dir: &Path,
        now: i64,
    ) -> Result<String, StoreError> {
        if !["manual_import", "indexer"].contains(&provenance)
            || !["unverified", "probable"].contains(&confidence)
        {
            return Err(StoreError::Invalid("invalid provenance/confidence".into()));
        }
        let nzb = reborn_nzb::Nzb::parse(xml.as_bytes())
            .map_err(|e| StoreError::Invalid(format!("NZB: {e}")))?;
        let id = new_id();
        let stored = crate::nzb_storage::compress(xml.as_bytes())
            .map_err(|e| StoreError::Invalid(format!("storage: {e}")))?;
        std::fs::create_dir_all(nzb_dir).map_err(|e| StoreError::Invalid(e.to_string()))?;
        std::fs::write(nzb_dir.join(crate::nzb_storage::file_name(&id)), stored)
            .map_err(|e| StoreError::Invalid(e.to_string()))?;
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO nzbs (id, provenance, state, indexer, size, xml_sha256, created_at) VALUES (?1, ?2, 'complete', ?3, ?4, ?5, ?6)",
            params![id, provenance, indexer, xml.len() as i64, data_encoding::HEXLOWER.encode(&sha2::Sha256::digest(xml.as_bytes())), now],
        )?;
        for f in &nzb.files {
            let name = f
                .subject
                .split('"')
                .nth(1)
                .unwrap_or(&f.subject)
                .to_string();
            tx.execute(
                "INSERT INTO catalog_files (nzb_id, original_name, publish_name, size, provenance, confidence, published_at)
                 VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, f.segments.iter().map(|s| s.bytes).sum::<u64>() as i64, provenance, confidence, now],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Manual review result for a catalog entry. Confirming requires the
    /// SHA-256 established by the reviewer's verification.
    pub fn review_catalog(
        &self,
        id: i64,
        confirm: bool,
        sha256: Option<&str>,
        now: i64,
    ) -> Result<(), StoreError> {
        let n = if confirm {
            let sha = sha256
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(|| {
                    StoreError::Invalid("a verified sha256 is required to confirm".into())
                })?;
            self.conn.lock().unwrap().execute(
                "UPDATE catalog_files SET confidence = 'confirmed', sha256 = ?2, last_verified_at = ?3 WHERE id = ?1",
                params![id, sha.to_ascii_lowercase(), now],
            )?
        } else {
            self.conn.lock().unwrap().execute(
                "UPDATE catalog_files SET confidence = 'unverified', last_verified_at = ?2 WHERE id = ?1",
                params![id, now],
            )?
        };
        if n == 0 {
            Err(StoreError::NotFound)
        } else {
            Ok(())
        }
    }

    /// Removes a catalog entry (e.g. a bad upload). When it was the last entry
    /// of its NZB, the NZB record goes too and the jobs that pointed to it are
    /// marked failed so they can be retried. Returns the id of the removed NZB,
    /// whose file the caller deletes.
    pub fn delete_catalog(&self, id: i64, now: i64) -> Result<Option<String>, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        let (nzb_id, name): (String, String) = tx
            .query_row(
                "SELECT nzb_id, original_name FROM catalog_files WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        tx.execute("DELETE FROM catalog_files WHERE id = ?1", [id])?;
        let left: i64 = tx.query_row(
            "SELECT COUNT(*) FROM catalog_files WHERE nzb_id = ?1",
            [&nzb_id],
            |r| r.get(0),
        )?;
        let removed = if left == 0 {
            tx.execute(
                "UPDATE jobs SET state = 'failed', nzb_id = NULL, last_error = 'removed from catalog',
                    completed_at = NULL, updated_at = ?2
                 WHERE nzb_id = ?1 AND state IN ('completed','reused')",
                params![nzb_id, now],
            )?;
            tx.execute("DELETE FROM nzbs WHERE id = ?1", [&nzb_id])?;
            Some(nzb_id)
        } else {
            None
        };
        Self::event(&tx, now, None, None, "catalog_deleted", Some(&name));
        tx.commit()?;
        Ok(removed)
    }

    pub fn catalog(
        &self,
        search: Option<&str>,
        confidence: Option<&str>,
        limit: i64,
    ) -> Result<Vec<CatalogRow>, StoreError> {
        self.catalog_in(search, confidence, None, limit)
    }

    /// Like [`Store::catalog`], optionally only films or only series.
    pub fn catalog_in(
        &self,
        search: Option<&str>,
        confidence: Option<&str>,
        kind: Option<Kind>,
        limit: i64,
    ) -> Result<Vec<CatalogRow>, StoreError> {
        let c = self.conn.lock().unwrap();
        let mut st = c.prepare(
            "SELECT id, job_id, nzb_id, original_name, publish_name, size, sha256, provenance, confidence, worker_id, published_at,
                kind, tmdb_id, season, episode, quality, audio
             FROM catalog_files WHERE (?1 IS NULL OR original_name LIKE '%' || ?1 || '%' OR sha256 = ?1)
               AND (?2 IS NULL OR confidence = ?2) AND (?4 IS NULL OR kind = ?4)
             ORDER BY published_at DESC LIMIT ?3",
        )?;
        let rows = st.query_map(
            params![
                search,
                confidence,
                limit.clamp(1, 1000),
                kind.map(Kind::as_str)
            ],
            |r| {
                Ok(CatalogRow {
                    id: r.get(0)?,
                    job_id: r.get(1)?,
                    nzb_id: r.get(2)?,
                    original_name: r.get(3)?,
                    publish_name: r.get(4)?,
                    size: r.get(5)?,
                    sha256: r.get(6)?,
                    provenance: r.get(7)?,
                    confidence: r.get(8)?,
                    worker_id: r.get(9)?,
                    published_at: r.get(10)?,
                    kind: kind_at(r, 11)?,
                    tmdb_id: r.get(12)?,
                    season: r.get(13)?,
                    episode: r.get(14)?,
                    quality: r.get(15)?,
                    audio: r.get(16)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Confirmed catalog entry with exactly this SHA-256 and size.
    pub fn find_confirmed(
        &self,
        sha256: &str,
        size: u64,
    ) -> Result<Option<CatalogRow>, StoreError> {
        Ok(self
            .catalog(Some(sha256), Some("confirmed"), 50)?
            .into_iter()
            .find(|r| r.size == size as i64))
    }

    pub fn stats(&self, now: i64, offline_after: i64) -> Result<Stats, StoreError> {
        let c = self.conn.lock().unwrap();
        let q = |sql: &str| -> Result<i64, StoreError> {
            Ok(c.query_row(sql, [], |r| r.get::<_, Option<i64>>(0))?
                .unwrap_or(0))
        };
        let online = format!("revoked = 0 AND last_seen > {}", now - offline_after);
        Ok(Stats {
            workers_registered: q("SELECT COUNT(*) FROM workers WHERE revoked = 0")?,
            workers_connected: q(&format!("SELECT COUNT(*) FROM workers WHERE {online}"))?,
            workers_available: q(&format!(
                "SELECT COUNT(*) FROM workers WHERE {online} AND status = 'available'"
            ))?,
            workers_resting: q(&format!(
                "SELECT COUNT(*) FROM workers WHERE {online} AND status = 'resting'"
            ))?,
            jobs_pending: q("SELECT COUNT(*) FROM jobs WHERE state IN ('pending','retrying')")?,
            jobs_active: q("SELECT COUNT(*) FROM jobs WHERE state IN ('assigned','running')")?,
            jobs_completed: q("SELECT COUNT(*) FROM jobs WHERE state = 'completed'")?,
            jobs_failed: q("SELECT COUNT(*) FROM jobs WHERE state = 'failed'")?,
            jobs_reused: q("SELECT COUNT(*) FROM jobs WHERE state = 'reused'")?,
            files_processed: q(
                "SELECT COUNT(*) FROM catalog_files WHERE provenance = 'local_generated'",
            )?,
            bytes_downloaded: q("SELECT SUM(bytes_downloaded) FROM workers")?,
            bytes_uploaded: q("SELECT SUM(bytes_uploaded) FROM workers")?,
            nzbs_generated: q("SELECT COUNT(*) FROM nzbs WHERE provenance = 'local_generated'")?,
            nzbs_imported: q(
                "SELECT COUNT(*) FROM nzbs WHERE provenance IN ('manual_import','indexer')",
            )?,
            matches_pending_verification: q(
                "SELECT COUNT(*) FROM catalog_files WHERE confidence = 'probable'",
            )?,
            estimated_bytes_saved: q(
                "SELECT SUM(c.size) FROM jobs j JOIN catalog_files c ON c.nzb_id = j.nzb_id WHERE j.state = 'reused'",
            )?,
        })
    }

    // ───────────── admin sessions ─────────────

    pub fn create_session(&self, ttl: i64, now: i64) -> Result<(String, String), StoreError> {
        let token = random_token();
        let csrf = random_token();
        self.conn.lock().unwrap().execute(
            "INSERT INTO admin_sessions (token_hash, csrf, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash_token(&token), csrf, now, now + ttl],
        )?;
        Ok((token, csrf))
    }

    /// Returns the CSRF token of a valid session.
    pub fn session_csrf(&self, token: &str, now: i64) -> Result<String, StoreError> {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT csrf FROM admin_sessions WHERE token_hash = ?1 AND expires_at > ?2",
                params![hash_token(token), now],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::Unauthorized)
    }

    pub fn delete_session(&self, token: &str) -> Result<(), StoreError> {
        self.conn.lock().unwrap().execute(
            "DELETE FROM admin_sessions WHERE token_hash = ?1",
            [hash_token(token)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod claim_capability_tests {
    use super::*;

    #[test]
    fn legacy_claim_skips_nzbindex_sources_but_capable_claim_can_take_them() {
        let store = Store::open_in_memory(QueueSettings::default()).unwrap();
        let token = store.create_enrollment_token("test", 3600, 100).unwrap();
        let (worker, _) = store
            .register_worker(&token, "worker", "test", "0.1", 100)
            .unwrap();
        let nzb_link = "https://nzbindex.com/download/123e4567-e89b-12d3-a456-426614174000.nzb";
        store
            .import_links(&format!("{nzb_link}\nhttps://example.com/older"), 0, 100)
            .unwrap();

        let ordinary = store.claim(&worker, 100).unwrap().unwrap().assignment;
        assert_eq!(ordinary.link, "https://example.com/older");

        let (capable_worker, _) = store
            .register_worker(
                &store.create_enrollment_token("capable", 3600, 100).unwrap(),
                "capable",
                "test",
                "0.1",
                100,
            )
            .unwrap();
        let capable = store
            .claim_with_nzb_source(&capable_worker, 100, true)
            .unwrap()
            .unwrap()
            .assignment;
        assert_eq!(capable.link, nzb_link);
    }
}
