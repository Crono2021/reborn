//! Persistence for optional NZB replica verification across reference Usenet
//! backbones (`nzb_replicas`, `settings['replica_accounts']` and `nzbs.worker_*`).
//!
//! Design goals:
//! * Accounts are optional (up to 5). With zero accounts, public catalog
//!   visibility and completion behave exactly as before.
//! * Passwords are held in [`reborn_core::Secret`] and never returned by any
//!   read view.
//! * Catalog and dashboard lookups run in batched SQL queries (zero N+1).

use super::{Store, StoreError};
use reborn_core::Secret;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Settings key holding the JSON array of configured verification accounts.
pub const KEY_REPLICA_ACCOUNTS: &str = "replica_accounts";
pub const MAX_REPLICA_ACCOUNTS: usize = 5;
pub const DEFAULT_REPLICA_CONNECTIONS: usize = 4;
pub const MAX_REPLICA_CONNECTIONS: usize = 20;
/// Cap on persisted missing-segment lists (above this we simply re-STAT all).
const MAX_STORED_MISSING_IDS: usize = 20_000;
/// SQLite bind-parameter chunk size for batched `IN (...)` lookups.
const BATCH_CHUNK: usize = 400;

fn default_true() -> bool {
    true
}

fn default_connections() -> usize {
    DEFAULT_REPLICA_CONNECTIONS
}

/// Configured NNTP verification account (runtime representation with `Secret`).
#[derive(Debug, Clone)]
pub struct ReplicaAccount {
    pub label: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: Option<String>,
    pub password: Option<Secret>,
    pub connections: usize,
}

impl ReplicaAccount {
    pub fn view(&self) -> ReplicaAccountView {
        ReplicaAccountView {
            label: self.label.clone(),
            host: self.host.clone(),
            port: self.port,
            tls: self.tls,
            username: self.username.clone(),
            password_set: self.password.is_some(),
            connections: self.connections,
        }
    }

    pub fn to_nntp_config(&self) -> reborn_nntp::NntpConfig {
        let mut cfg = reborn_nntp::NntpConfig::new(self.host.clone(), self.port, self.tls);
        if let Some(u) = &self.username {
            cfg.username = Some(u.clone());
            cfg.password = Some(
                self.password
                    .clone()
                    .unwrap_or_else(|| Secret::new(String::new())),
            );
        }
        cfg
    }
}

/// Public admin API view of a verification account. Never contains passwords.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReplicaAccountView {
    pub label: String,
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: Option<String>,
    pub password_set: bool,
    pub connections: usize,
}

/// Admin API input to add or update a verification account.
#[derive(Debug, Clone, Deserialize)]
pub struct ReplicaAccountInput {
    /// When renaming/updating an existing account, its previous label.
    #[serde(default)]
    pub original_label: Option<String>,
    pub label: String,
    pub host: String,
    pub port: u16,
    #[serde(default = "default_true")]
    pub tls: bool,
    #[serde(default)]
    pub username: Option<String>,
    /// Write-only. Absent or empty preserves the stored password when updating.
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_connections")]
    pub connections: usize,
}

/// Admin API input to test a connection (either inline or reusing a saved
/// account's password when `password` is empty and `label` matches).
#[derive(Debug, Clone, Deserialize)]
pub struct ReplicaAccountTestInput {
    #[serde(default)]
    pub label: Option<String>,
    pub host: String,
    pub port: u16,
    #[serde(default = "default_true")]
    pub tls: bool,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

/// Private storage record serialized into `settings['replica_accounts']`.
#[derive(Serialize, Deserialize)]
struct StoredAccount {
    label: String,
    host: String,
    port: u16,
    tls: bool,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default = "default_connections")]
    connections: usize,
}

/// One due verification or weekly maintenance job for a specific account.
#[derive(Debug, Clone)]
pub struct ReplicaWorkItem {
    pub nzb_id: String,
    pub account_label: String,
    pub status: String,
    pub segments_total: i64,
    pub segments_present: i64,
    pub attempts: i64,
    pub first_failed_at: Option<i64>,
    pub missing_ids: Vec<String>,
    pub is_maintenance: bool,
}

/// Per-account replica status row exposed in the admin Catalog UI.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReplicaAccountStatus {
    pub account_label: String,
    pub status: String,
    pub segments_total: i64,
    pub segments_present: i64,
    pub bodies_sampled: i64,
    pub bodies_ok: i64,
    pub attempts: i64,
    pub checked_at: Option<i64>,
    pub next_check_at: Option<i64>,
    pub last_error: Option<String>,
    pub check_duration_ms: Option<i64>,
}

/// Worker-reported post-upload verification summary stored on `nzbs`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WorkerVerificationView {
    pub checked: i64,
    pub not_propagated: i64,
    pub cross_server: bool,
    pub elapsed_ms: i64,
}

/// Aggregate replica status for one NZB (shown in Catalog).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NzbReplicaSummary {
    pub nzb_state: String,
    /// One of: `verified`, `pending`, `incomplete`, `corrupt`, `unavailable`, `unchecked`.
    pub status: String,
    pub segments_present: i64,
    pub segments_total: i64,
    pub accounts: Vec<ReplicaAccountStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_verification: Option<WorkerVerificationView>,
}

/// Aggregate counters for the admin Dashboard.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ReplicaStats {
    pub accounts_configured: i64,
    pub verified: i64,
    pub pending: i64,
    pub incomplete: i64,
    pub corrupt: i64,
    pub unavailable: i64,
    pub avg_check_ms: Option<i64>,
}

/// Outcome returned when recording an incomplete check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncompleteOutcome {
    /// Scheduled for another retry at the given Unix timestamp.
    Retrying { next_check_at: i64 },
    /// Exceeded the 24 h window: marked `unavailable` and requeued if tied to a job.
    MarkedUnavailable { requeued: bool },
}

fn validate_label(raw: &str) -> Result<String, StoreError> {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > 64 {
        return Err(StoreError::Invalid(
            "account label must be 1..=64 characters".into(),
        ));
    }
    if s.chars().any(|c| c.is_control() || c == '/') {
        return Err(StoreError::Invalid(
            "account label contains invalid characters".into(),
        ));
    }
    Ok(s.to_string())
}

fn validate_host(raw: &str) -> Result<String, StoreError> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 255 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(StoreError::Invalid("invalid NNTP host".into()));
    }
    Ok(s.to_string())
}

fn validate_cred(name: &str, value: &str, max_len: usize) -> Result<(), StoreError> {
    if value.len() > max_len || reborn_nntp::validate_header_value(value).is_err() {
        return Err(StoreError::Invalid(format!("invalid {name}")));
    }
    Ok(())
}

pub(crate) fn load_accounts_conn(c: &Connection) -> Result<Vec<ReplicaAccount>, StoreError> {
    let raw: Option<String> = c
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            [KEY_REPLICA_ACCOUNTS],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let stored: Vec<StoredAccount> = serde_json::from_str(&raw)
        .map_err(|e| StoreError::Invalid(format!("corrupt replica_accounts setting: {e}")))?;
    Ok(stored
        .into_iter()
        .map(|a| ReplicaAccount {
            label: a.label,
            host: a.host,
            port: a.port,
            tls: a.tls,
            username: a.username.filter(|u| !u.is_empty()),
            password: a.password.filter(|p| !p.is_empty()).map(Secret::new),
            connections: a.connections.clamp(1, MAX_REPLICA_CONNECTIONS),
        })
        .collect())
}

fn save_accounts_conn(c: &Connection, accounts: &[ReplicaAccount]) -> Result<(), StoreError> {
    if accounts.is_empty() {
        c.execute(
            "DELETE FROM settings WHERE key = ?1",
            [KEY_REPLICA_ACCOUNTS],
        )?;
        return Ok(());
    }
    let stored: Vec<StoredAccount> = accounts
        .iter()
        .map(|a| StoredAccount {
            label: a.label.clone(),
            host: a.host.clone(),
            port: a.port,
            tls: a.tls,
            username: a.username.clone(),
            password: a.password.as_ref().map(|s| s.expose().to_string()),
            connections: a.connections,
        })
        .collect();
    let json = serde_json::to_string(&stored)
        .map_err(|e| StoreError::Invalid(format!("serialize replica_accounts: {e}")))?;
    c.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY_REPLICA_ACCOUNTS, json],
    )?;
    Ok(())
}

pub(crate) fn has_replica_accounts_conn(c: &Connection) -> Result<bool, StoreError> {
    Ok(!load_accounts_conn(c)?.is_empty())
}

/// Inserts `'pending'` replica rows for a newly created NZB when accounts are
/// configured. Called inside `complete_once` and `import_nzb`.
pub(crate) fn enqueue_nzb_replicas_tx(
    tx: &Transaction<'_>,
    nzb_id: &str,
    next_check_at: i64,
) -> Result<usize, StoreError> {
    let accounts = load_accounts_conn(tx)?;
    if accounts.is_empty() {
        return Ok(0);
    }
    let mut ins = tx.prepare(
        "INSERT OR IGNORE INTO nzb_replicas (nzb_id, account_label, status, next_check_at)
         VALUES (?1, ?2, 'pending', ?3)",
    )?;
    let mut added = 0usize;
    for a in &accounts {
        added += ins.execute(params![nzb_id, a.label, next_check_at])?;
    }
    Ok(added)
}

fn record_catalog_replica_events_tx(
    tx: &Transaction<'_>,
    nzb_id: &str,
    event_type: &str,
    detail: Option<&str>,
    now: i64,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO catalog_events (catalog_file_id, nzb_id, event_type, original_name, normalized_name, match_source, detail, created_at)
         SELECT id, nzb_id, ?2, original_name, normalized_name, match_source, ?3, ?4
         FROM catalog_files WHERE nzb_id = ?1",
        params![nzb_id, event_type, detail, now],
    )?;
    Ok(())
}

/// Promotes `nzb_id` to `verified` if every currently configured account has
/// `status = 'ok'` for it.
fn maybe_promote_verified_tx(
    tx: &Transaction<'_>,
    nzb_id: &str,
    accounts: &[ReplicaAccount],
    now: i64,
) -> Result<bool, StoreError> {
    if accounts.is_empty() {
        return Ok(false);
    }
    let placeholders = std::iter::repeat_n("?", accounts.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT COUNT(*) FROM nzb_replicas
         WHERE nzb_id = ?1 AND status = 'ok' AND account_label IN ({placeholders})"
    );
    let mut args: Vec<rusqlite::types::Value> = Vec::with_capacity(accounts.len() + 1);
    args.push(nzb_id.to_string().into());
    for a in accounts {
        args.push(a.label.clone().into());
    }
    let ok_count: i64 =
        tx.query_row(&sql, rusqlite::params_from_iter(args.iter()), |r| r.get(0))?;
    if ok_count < accounts.len() as i64 {
        return Ok(false);
    }
    let changed = tx.execute(
        "UPDATE nzbs SET state = 'verified' WHERE id = ?1 AND state != 'verified'",
        [nzb_id],
    )?;
    if changed > 0 {
        tx.execute(
            "UPDATE catalog_files SET last_verified_at = ?2 WHERE nzb_id = ?1",
            params![nzb_id, now],
        )?;
        let job_id: Option<String> = tx
            .query_row("SELECT job_id FROM nzbs WHERE id = ?1", [nzb_id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();
        Store::event(
            tx,
            now,
            job_id.as_deref(),
            None,
            "replica_verified",
            Some(nzb_id),
        );
        record_catalog_replica_events_tx(tx, nzb_id, "replica_verified", None, now)?;
        return Ok(true);
    }
    Ok(false)
}

/// Marks `nzb_id` as `unavailable`, logs audit events, stops further scheduled
/// checks for this NZB, and requeues its originating job using the existing
/// retry mechanism. Idempotent if `nzb_id` is already `unavailable`.
fn mark_unavailable_and_requeue_tx(
    tx: &Transaction<'_>,
    nzb_id: &str,
    reason: &str,
    now: i64,
) -> Result<bool, StoreError> {
    let row: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT state, job_id FROM nzbs WHERE id = ?1",
            [nzb_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((state, job_id)) = row else {
        return Ok(false);
    };
    if state == "unavailable" {
        return Ok(false);
    }
    tx.execute(
        "UPDATE nzbs SET state = 'unavailable' WHERE id = ?1",
        [nzb_id],
    )?;
    // Stop polling other accounts for an already-unavailable NZB.
    tx.execute(
        "UPDATE nzb_replicas SET next_check_at = NULL WHERE nzb_id = ?1",
        [nzb_id],
    )?;
    let safe_reason: String = reborn_core::redact(reason).chars().take(400).collect();
    let detail = format!("{nzb_id}: {safe_reason}");
    Store::event(
        tx,
        now,
        job_id.as_deref(),
        None,
        "replica_unavailable",
        Some(&detail),
    );
    record_catalog_replica_events_tx(tx, nzb_id, "replica_unavailable", Some(&safe_reason), now)?;

    let mut requeued = false;
    if let Some(jid) = job_id {
        // Move the completed/reused job back through failed -> retry_tx so it
        // reuses the exact queue retry semantics with a fresh attempt budget.
        let detached = tx.execute(
            "UPDATE jobs
             SET state = 'failed', nzb_id = NULL, worker_id = NULL,
                 completed_at = NULL, bytes_confirmed = 0, last_error = ?2, updated_at = ?3
             WHERE id = ?1 AND state IN ('completed','reused')",
            params![jid, safe_reason, now],
        )?;
        if detached > 0 {
            Store::retry_tx(tx, &jid, now)?;
            Store::event(tx, now, Some(&jid), None, "replica_requeued", Some(nzb_id));
            requeued = true;
        }
    }
    Ok(requeued)
}

impl Store {
    /// Lists all configured replica verification accounts (runtime representation).
    pub fn replica_accounts(&self) -> Result<Vec<ReplicaAccount>, StoreError> {
        let c = self.conn.lock().unwrap();
        load_accounts_conn(&c)
    }

    /// Lists all configured replica verification accounts without passwords.
    pub fn replica_account_views(&self) -> Result<Vec<ReplicaAccountView>, StoreError> {
        Ok(self
            .replica_accounts()?
            .into_iter()
            .map(|a| a.view())
            .collect())
    }

    /// True if at least one replica verification account is configured.
    pub fn has_replica_accounts(&self) -> Result<bool, StoreError> {
        let c = self.conn.lock().unwrap();
        has_replica_accounts_conn(&c)
    }

    /// Builds a runtime [`ReplicaAccount`] for a connection test, reusing the
    /// stored password when `input.password` is empty/absent and `input.label`
    /// matches a saved account.
    pub fn resolve_replica_account_for_test(
        &self,
        input: &ReplicaAccountTestInput,
    ) -> Result<ReplicaAccount, StoreError> {
        let host = validate_host(&input.host)?;
        if input.port == 0 {
            return Err(StoreError::Invalid("port must be 1..=65535".into()));
        }
        let username = input
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        if let Some(u) = &username {
            validate_cred("username", u, 255)?;
        }
        let saved_pw = if let Some(lbl) = input.label.as_deref().map(str::trim)
            && !lbl.is_empty()
        {
            self.replica_accounts()?
                .into_iter()
                .find(|a| a.label == lbl)
                .and_then(|a| a.password)
        } else {
            None
        };
        let password = match input.password.as_deref().filter(|p| !p.is_empty()) {
            Some(p) => {
                validate_cred("password", p, 512)?;
                Some(Secret::new(p.to_string()))
            }
            None => saved_pw,
        };
        Ok(ReplicaAccount {
            label: input.label.clone().unwrap_or_else(|| "test".into()),
            host,
            port: input.port,
            tls: input.tls,
            username,
            password,
            connections: 1,
        })
    }

    /// Adds or updates a replica verification account (up to 5 total).
    ///
    /// When the first account is saved (or a new account is added), every NZB
    /// currently in state `complete` without a replica row for this account is
    /// enqueued staggered over time (`now + idx * stagger_secs`).
    ///
    /// Returns `(saved_view, backfilled_count)`.
    pub fn save_replica_account(
        &self,
        input: ReplicaAccountInput,
        now: i64,
        stagger_secs: i64,
    ) -> Result<(ReplicaAccountView, usize), StoreError> {
        let label = validate_label(&input.label)?;
        let host = validate_host(&input.host)?;
        if input.port == 0 {
            return Err(StoreError::Invalid("port must be 1..=65535".into()));
        }
        if input.connections == 0 || input.connections > MAX_REPLICA_CONNECTIONS {
            return Err(StoreError::Invalid(format!(
                "connections must be 1..={MAX_REPLICA_CONNECTIONS}"
            )));
        }
        let username = input
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        if let Some(u) = &username {
            validate_cred("username", u, 255)?;
        }
        let incoming_pw = input.password.filter(|p| !p.is_empty());
        if let Some(p) = &incoming_pw {
            validate_cred("password", p, 512)?;
        }

        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut accounts = load_accounts_conn(&tx)?;
        let lookup_label = input
            .original_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&label);

        let existing_idx = accounts.iter().position(|a| a.label == lookup_label);
        if let Some(idx) = existing_idx {
            // Check rename collision
            if lookup_label != label && accounts.iter().any(|a| a.label == label) {
                return Err(StoreError::Invalid("account label already exists".into()));
            }
            let password = match incoming_pw {
                Some(p) => Some(Secret::new(p)),
                None => accounts[idx].password.clone(),
            };
            let renamed = lookup_label != label;
            let old_label = accounts[idx].label.clone();
            accounts[idx] = ReplicaAccount {
                label: label.clone(),
                host,
                port: input.port,
                tls: input.tls,
                username,
                password,
                connections: input.connections,
            };
            if renamed {
                tx.execute(
                    "UPDATE nzb_replicas SET account_label = ?2 WHERE account_label = ?1",
                    params![old_label, label],
                )?;
            }
        } else {
            if accounts.len() >= MAX_REPLICA_ACCOUNTS {
                return Err(StoreError::Invalid(format!(
                    "maximum {MAX_REPLICA_ACCOUNTS} replica accounts allowed"
                )));
            }
            accounts.push(ReplicaAccount {
                label: label.clone(),
                host,
                port: input.port,
                tls: input.tls,
                username,
                password: incoming_pw.map(Secret::new),
                connections: input.connections,
            });
        }

        save_accounts_conn(&tx, &accounts)?;

        // Enqueue every `complete` NZB that lacks a replica row for this account,
        // staggered over time so a large existing catalog does not stampede.
        let stagger = stagger_secs.max(0);
        let to_backfill: Vec<String> = {
            let mut st = tx.prepare(
                "SELECT n.id FROM nzbs n
                 WHERE n.state = 'complete'
                   AND NOT EXISTS (
                     SELECT 1 FROM nzb_replicas r
                     WHERE r.nzb_id = n.id AND r.account_label = ?1
                   )
                 ORDER BY n.created_at DESC, n.id ASC",
            )?;
            st.query_map([&label], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        let mut ins = tx.prepare(
            "INSERT OR IGNORE INTO nzb_replicas (nzb_id, account_label, status, next_check_at)
             VALUES (?1, ?2, 'pending', ?3)",
        )?;
        for (i, nzb_id) in to_backfill.iter().enumerate() {
            let at = now.saturating_add((i as i64).saturating_mul(stagger));
            ins.execute(params![nzb_id, label, at])?;
        }
        drop(ins);

        let view = accounts
            .iter()
            .find(|a| a.label == label)
            .expect("just saved")
            .view();
        tx.commit()?;
        Ok((view, to_backfill.len()))
    }

    /// Removes a replica verification account and its rows in `nzb_replicas`.
    /// Re-evaluates `complete` NZBs in case the remaining accounts already
    /// verified them.
    pub fn delete_replica_account(&self, label: &str, now: i64) -> Result<(), StoreError> {
        let label = label.trim();
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut accounts = load_accounts_conn(&tx)?;
        let before = accounts.len();
        accounts.retain(|a| a.label != label);
        if accounts.len() == before {
            return Err(StoreError::NotFound);
        }
        save_accounts_conn(&tx, &accounts)?;
        tx.execute("DELETE FROM nzb_replicas WHERE account_label = ?1", [label])?;

        if !accounts.is_empty() {
            let candidates: Vec<String> = {
                let mut st = tx.prepare("SELECT id FROM nzbs WHERE state = 'complete'")?;
                st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
            };
            for nzb_id in candidates {
                maybe_promote_verified_tx(&tx, &nzb_id, &accounts, now)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Schedules an immediate full re-check of `nzb_id` across all configured
    /// replica accounts ("Check now" button in the admin Catalog).
    pub fn trigger_replica_check_now(&self, nzb_id: &str, now: i64) -> Result<usize, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let accounts = load_accounts_conn(&tx)?;
        if accounts.is_empty() {
            return Err(StoreError::Invalid(
                "configure at least one replica account first".into(),
            ));
        }
        let exists: Option<String> = tx
            .query_row("SELECT id FROM nzbs WHERE id = ?1", [nzb_id], |r| r.get(0))
            .optional()?;
        if exists.is_none() {
            return Err(StoreError::NotFound);
        }
        // If previously marked unavailable, allow re-verification to restore it.
        tx.execute(
            "UPDATE nzbs SET state = 'complete' WHERE id = ?1 AND state = 'unavailable'",
            [nzb_id],
        )?;
        let mut stmt = tx.prepare(
            "INSERT INTO nzb_replicas (nzb_id, account_label, status, attempts, next_check_at, first_failed_at, missing_json, last_error)
             VALUES (?1, ?2, 'pending', 0, ?3, NULL, NULL, NULL)
             ON CONFLICT(nzb_id, account_label) DO UPDATE SET
               status = 'pending',
               attempts = 0,
               next_check_at = excluded.next_check_at,
               first_failed_at = NULL,
               missing_json = NULL,
               last_error = NULL",
        )?;
        for a in &accounts {
            stmt.execute(params![nzb_id, a.label, now])?;
        }
        drop(stmt);
        tx.commit()?;
        Ok(accounts.len())
    }

    /// Returns the next due replica check for `account_label` (non-maintenance
    /// items first; maintenance items only when `allow_maintenance` is true).
    pub fn next_due_replica(
        &self,
        account_label: &str,
        now: i64,
        allow_maintenance: bool,
    ) -> Result<Option<ReplicaWorkItem>, StoreError> {
        let c = self.conn.lock().unwrap();
        let maint_clause = if allow_maintenance {
            ""
        } else {
            "AND r.status != 'ok'"
        };
        let sql = format!(
            "SELECT r.nzb_id, r.account_label, r.status, r.segments_total, r.segments_present,
                    r.attempts, r.first_failed_at, r.missing_json
             FROM nzb_replicas r
             JOIN nzbs n ON n.id = r.nzb_id
             WHERE r.account_label = ?1
               AND r.next_check_at IS NOT NULL
               AND r.next_check_at <= ?2
               AND r.status IN ('pending','incomplete','ok')
               AND n.state != 'unavailable'
               {maint_clause}
             ORDER BY CASE WHEN r.status = 'ok' THEN 1 ELSE 0 END ASC,
                      r.next_check_at ASC,
                      r.nzb_id ASC
             LIMIT 1"
        );
        let row = c
            .query_row(&sql, params![account_label, now], |r| {
                let status: String = r.get(2)?;
                let missing_json: Option<String> = r.get(7)?;
                let missing_ids: Vec<String> = missing_json
                    .as_deref()
                    .and_then(|j| serde_json::from_str(j).ok())
                    .unwrap_or_default();
                Ok(ReplicaWorkItem {
                    nzb_id: r.get(0)?,
                    account_label: r.get(1)?,
                    is_maintenance: status == "ok",
                    status,
                    segments_total: r.get(3)?,
                    segments_present: r.get(4)?,
                    attempts: r.get(5)?,
                    first_failed_at: r.get(6)?,
                    missing_ids,
                })
            })
            .optional()?;
        Ok(row)
    }

    /// Records a successful verification (or successful weekly maintenance check)
    /// and promotes `nzbs.state` to `'verified'` if every configured account is
    /// now `'ok'`. Returns `true` if `nzbs.state` just became `'verified'`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_replica_ok(
        &self,
        nzb_id: &str,
        account_label: &str,
        segments_total: i64,
        bodies_sampled: Option<(i64, i64)>,
        elapsed_ms: i64,
        now: i64,
        maintenance_interval_secs: i64,
    ) -> Result<bool, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let next_maint = now.saturating_add(maintenance_interval_secs.max(60));
        match bodies_sampled {
            Some((sampled, ok)) => {
                tx.execute(
                    "UPDATE nzb_replicas
                     SET status = 'ok',
                         segments_total = ?3,
                         segments_present = ?3,
                         bodies_sampled = ?4,
                         bodies_ok = ?5,
                         attempts = attempts + 1,
                         checked_at = ?6,
                         next_check_at = ?7,
                         last_error = NULL,
                         first_failed_at = NULL,
                         check_duration_ms = ?8,
                         missing_json = NULL
                     WHERE nzb_id = ?1 AND account_label = ?2",
                    params![
                        nzb_id,
                        account_label,
                        segments_total,
                        sampled,
                        ok,
                        now,
                        next_maint,
                        elapsed_ms,
                    ],
                )?;
            }
            None => {
                // Maintenance check: preserve original body sample counts.
                tx.execute(
                    "UPDATE nzb_replicas
                     SET status = 'ok',
                         segments_total = ?3,
                         segments_present = ?3,
                         attempts = attempts + 1,
                         checked_at = ?4,
                         next_check_at = ?5,
                         last_error = NULL,
                         check_duration_ms = ?6
                     WHERE nzb_id = ?1 AND account_label = ?2",
                    params![
                        nzb_id,
                        account_label,
                        segments_total,
                        now,
                        next_maint,
                        elapsed_ms,
                    ],
                )?;
            }
        }
        let accounts = load_accounts_conn(&tx)?;
        let promoted = maybe_promote_verified_tx(&tx, nzb_id, &accounts, now)?;
        tx.commit()?;
        Ok(promoted)
    }

    /// Records an incomplete check (some segments returned 430). Retries only
    /// the missing segments along `retry_delays` until `unavailable_after_secs`
    /// has elapsed since the first incomplete check, at which point the NZB
    /// becomes `unavailable` and its job is requeued.
    #[allow(clippy::too_many_arguments)]
    pub fn record_replica_incomplete(
        &self,
        nzb_id: &str,
        account_label: &str,
        segments_total: i64,
        missing_ids: &[String],
        elapsed_ms: i64,
        now: i64,
        retry_delays: &[i64],
        unavailable_after_secs: i64,
    ) -> Result<IncompleteOutcome, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prev: Option<(i64, Option<i64>)> = tx
            .query_row(
                "SELECT attempts, first_failed_at FROM nzb_replicas
                 WHERE nzb_id = ?1 AND account_label = ?2",
                params![nzb_id, account_label],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((prev_attempts, prev_first_failed)) = prev else {
            return Err(StoreError::NotFound);
        };
        let segments_present = (segments_total - missing_ids.len() as i64).max(0);
        let first_failed = prev_first_failed.unwrap_or(now);
        let elapsed_since_first = now.saturating_sub(first_failed);

        if elapsed_since_first >= unavailable_after_secs {
            let reason = format!(
                "{account_label}: {} of {segments_total} segments missing after {} h",
                missing_ids.len(),
                unavailable_after_secs / 3600
            );
            tx.execute(
                "UPDATE nzb_replicas
                 SET status = 'missing',
                     segments_total = ?3,
                     segments_present = ?4,
                     attempts = attempts + 1,
                     checked_at = ?5,
                     next_check_at = NULL,
                     last_error = ?6,
                     first_failed_at = ?7,
                     check_duration_ms = ?8,
                     missing_json = NULL
                 WHERE nzb_id = ?1 AND account_label = ?2",
                params![
                    nzb_id,
                    account_label,
                    segments_total,
                    segments_present,
                    now,
                    reason,
                    first_failed,
                    elapsed_ms,
                ],
            )?;
            let requeued = mark_unavailable_and_requeue_tx(&tx, nzb_id, &reason, now)?;
            tx.commit()?;
            return Ok(IncompleteOutcome::MarkedUnavailable { requeued });
        }

        let deadline = first_failed.saturating_add(unavailable_after_secs);
        let retry_idx = usize::try_from(prev_attempts.max(0)).unwrap_or(usize::MAX);
        let next_check_at = match retry_delays.get(retry_idx) {
            Some(&delay) => now.saturating_add(delay.max(1)).min(deadline),
            None => deadline,
        };
        // Persist missing ids for incremental re-STAT when it saves work (subset
        // of segments, bounded size).
        let missing_json = if !missing_ids.is_empty()
            && (missing_ids.len() as i64) < segments_total
            && missing_ids.len() <= MAX_STORED_MISSING_IDS
        {
            serde_json::to_string(missing_ids).ok()
        } else {
            None
        };
        let err = format!("{} of {segments_total} segments missing", missing_ids.len());
        tx.execute(
            "UPDATE nzb_replicas
             SET status = 'incomplete',
                 segments_total = ?3,
                 segments_present = ?4,
                 attempts = attempts + 1,
                 checked_at = ?5,
                 next_check_at = ?6,
                 last_error = ?7,
                 first_failed_at = ?8,
                 check_duration_ms = ?9,
                 missing_json = ?10
             WHERE nzb_id = ?1 AND account_label = ?2",
            params![
                nzb_id,
                account_label,
                segments_total,
                segments_present,
                now,
                next_check_at,
                err,
                first_failed,
                elapsed_ms,
                missing_json,
            ],
        )?;
        tx.commit()?;
        Ok(IncompleteOutcome::Retrying { next_check_at })
    }

    /// Records a corrupt BODY sample (yEnc decode/CRC/offset mismatch).
    #[allow(clippy::too_many_arguments)]
    pub fn record_replica_corrupt(
        &self,
        nzb_id: &str,
        account_label: &str,
        segments_total: i64,
        segments_present: i64,
        bodies_sampled: i64,
        bodies_ok: i64,
        reason: &str,
        elapsed_ms: i64,
        now: i64,
    ) -> Result<(), StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let safe_reason: String = reborn_core::redact(reason).chars().take(400).collect();
        tx.execute(
            "UPDATE nzb_replicas
             SET status = 'corrupt',
                 segments_total = ?3,
                 segments_present = ?4,
                 bodies_sampled = ?5,
                 bodies_ok = ?6,
                 attempts = attempts + 1,
                 checked_at = ?7,
                 next_check_at = NULL,
                 last_error = ?8,
                 check_duration_ms = ?9,
                 missing_json = NULL
             WHERE nzb_id = ?1 AND account_label = ?2",
            params![
                nzb_id,
                account_label,
                segments_total,
                segments_present,
                bodies_sampled,
                bodies_ok,
                now,
                safe_reason,
                elapsed_ms,
            ],
        )?;
        // Never leave a corrupt NZB in `verified` state.
        tx.execute(
            "UPDATE nzbs SET state = 'complete' WHERE id = ?1 AND state = 'verified'",
            [nzb_id],
        )?;
        let job_id: Option<String> = tx
            .query_row("SELECT job_id FROM nzbs WHERE id = ?1", [nzb_id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();
        let detail = format!("{nzb_id} ({account_label}): {safe_reason}");
        Store::event(
            &tx,
            now,
            job_id.as_deref(),
            None,
            "replica_corrupt",
            Some(&detail),
        );
        record_catalog_replica_events_tx(&tx, nzb_id, "replica_corrupt", Some(&safe_reason), now)?;
        tx.commit()?;
        Ok(())
    }

    /// Records a weekly maintenance DMCA/takedown detection: marks the account
    /// `missing`, transitions `nzbs.state = 'unavailable'`, logs audit events,
    /// and requeues the job. Returns `true` if a job was requeued.
    #[allow(clippy::too_many_arguments)]
    pub fn record_replica_maintenance_missing(
        &self,
        nzb_id: &str,
        account_label: &str,
        segments_total: i64,
        missing_in_sample: i64,
        sample_size: i64,
        elapsed_ms: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let reason = format!(
            "{account_label}: maintenance check found {missing_in_sample} of {sample_size} sampled segments missing"
        );
        let segments_present = (segments_total - missing_in_sample).max(0);
        tx.execute(
            "UPDATE nzb_replicas
             SET status = 'missing',
                 segments_total = ?3,
                 segments_present = ?4,
                 attempts = attempts + 1,
                 checked_at = ?5,
                 next_check_at = NULL,
                 last_error = ?6,
                 check_duration_ms = ?7,
                 missing_json = NULL
             WHERE nzb_id = ?1 AND account_label = ?2",
            params![
                nzb_id,
                account_label,
                segments_total,
                segments_present,
                now,
                reason,
                elapsed_ms,
            ],
        )?;
        let requeued = mark_unavailable_and_requeue_tx(&tx, nzb_id, &reason, now)?;
        tx.commit()?;
        Ok(requeued)
    }

    /// Records a transient/network/account error without altering `status` or
    /// `missing_json`, scheduling a retry after `backoff_secs`.
    pub fn record_replica_error(
        &self,
        nzb_id: &str,
        account_label: &str,
        error: &str,
        now: i64,
        backoff_secs: i64,
    ) -> Result<(), StoreError> {
        let safe_err: String = reborn_core::redact(error).chars().take(400).collect();
        let next = now.saturating_add(backoff_secs.max(30));
        self.conn.lock().unwrap().execute(
            "UPDATE nzb_replicas
             SET checked_at = ?3,
                 next_check_at = ?4,
                 last_error = ?5
             WHERE nzb_id = ?1 AND account_label = ?2",
            params![nzb_id, account_label, now, next, safe_err],
        )?;
        Ok(())
    }

    /// Batched lookup of replica summaries for a page of NZB ids (zero N+1).
    pub fn nzb_replica_summaries(
        &self,
        nzb_ids: &[String],
    ) -> Result<HashMap<String, NzbReplicaSummary>, StoreError> {
        let unique: Vec<String> = {
            let mut seen = HashSet::with_capacity(nzb_ids.len());
            nzb_ids
                .iter()
                .filter(|id| seen.insert((*id).clone()))
                .cloned()
                .collect()
        };
        if unique.is_empty() {
            return Ok(HashMap::new());
        }

        let c = self.conn.lock().unwrap();
        let mut nzb_meta: HashMap<String, (String, Option<WorkerVerificationView>)> =
            HashMap::with_capacity(unique.len());
        let mut per_nzb_accounts: HashMap<String, Vec<ReplicaAccountStatus>> =
            HashMap::with_capacity(unique.len());

        for chunk in unique.chunks(BATCH_CHUNK) {
            let marks = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let args: Vec<rusqlite::types::Value> = chunk.iter().cloned().map(Into::into).collect();

            let mut st_nzb = c.prepare(&format!(
                "SELECT id, state, worker_checked, worker_not_propagated, worker_cross_server, worker_check_ms
                 FROM nzbs WHERE id IN ({marks})"
            ))?;
            for row in st_nzb.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                let id: String = r.get(0)?;
                let state: String = r.get(1)?;
                let w_checked: Option<i64> = r.get(2)?;
                let w_not_prop: Option<i64> = r.get(3)?;
                let w_cross: Option<i64> = r.get(4)?;
                let w_ms: Option<i64> = r.get(5)?;
                let wv = w_checked.map(|checked| WorkerVerificationView {
                    checked,
                    not_propagated: w_not_prop.unwrap_or(0),
                    cross_server: w_cross.unwrap_or(0) != 0,
                    elapsed_ms: w_ms.unwrap_or(0),
                });
                Ok((id, state, wv))
            })? {
                let (id, state, wv) = row?;
                nzb_meta.insert(id, (state, wv));
            }

            let mut st_rep = c.prepare(&format!(
                "SELECT nzb_id, account_label, status, segments_total, segments_present,
                        bodies_sampled, bodies_ok, attempts, checked_at, next_check_at,
                        last_error, check_duration_ms
                 FROM nzb_replicas WHERE nzb_id IN ({marks})
                 ORDER BY nzb_id ASC, account_label ASC"
            ))?;
            for row in st_rep.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ReplicaAccountStatus {
                        account_label: r.get(1)?,
                        status: r.get(2)?,
                        segments_total: r.get(3)?,
                        segments_present: r.get(4)?,
                        bodies_sampled: r.get(5)?,
                        bodies_ok: r.get(6)?,
                        attempts: r.get(7)?,
                        checked_at: r.get(8)?,
                        next_check_at: r.get(9)?,
                        last_error: r.get(10)?,
                        check_duration_ms: r.get(11)?,
                    },
                ))
            })? {
                let (nzb_id, acc) = row?;
                per_nzb_accounts.entry(nzb_id).or_default().push(acc);
            }
        }

        let mut out = HashMap::with_capacity(nzb_meta.len());
        for (id, (nzb_state, worker_verification)) in nzb_meta {
            let accounts = per_nzb_accounts.remove(&id).unwrap_or_default();
            let (status, segments_present, segments_total) = derive_summary(&nzb_state, &accounts);
            out.insert(
                id,
                NzbReplicaSummary {
                    nzb_state,
                    status,
                    segments_present,
                    segments_total,
                    accounts,
                    worker_verification,
                },
            );
        }
        Ok(out)
    }

    /// Aggregate replica verification stats for the Dashboard (single query
    /// over `nzbs` + `nzb_replicas`, zero N+1).
    pub fn replica_stats(&self) -> Result<ReplicaStats, StoreError> {
        let c = self.conn.lock().unwrap();
        let accounts_configured = load_accounts_conn(&c)?.len() as i64;
        let (verified, unavailable, corrupt, incomplete, pending): (i64, i64, i64, i64, i64) = c
            .query_row(
                "SELECT
                    COALESCE(SUM(CASE WHEN n.state = 'verified' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN n.state = 'unavailable' THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN n.state = 'complete' AND agg.has_corrupt = 1 THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN n.state = 'complete' AND agg.has_corrupt = 0 AND agg.has_incomplete = 1 THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN n.state = 'complete' AND agg.has_corrupt = 0 AND agg.has_incomplete = 0 AND agg.row_count > 0 THEN 1 ELSE 0 END), 0)
                 FROM nzbs n
                 LEFT JOIN (
                    SELECT nzb_id,
                           COUNT(*) AS row_count,
                           MAX(CASE WHEN status = 'corrupt' THEN 1 ELSE 0 END) AS has_corrupt,
                           MAX(CASE WHEN status IN ('incomplete','missing') THEN 1 ELSE 0 END) AS has_incomplete
                    FROM nzb_replicas
                    GROUP BY nzb_id
                 ) agg ON agg.nzb_id = n.id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        let avg_check_ms: Option<i64> = c.query_row(
            "SELECT CAST(ROUND(AVG(check_duration_ms)) AS INTEGER)
             FROM nzb_replicas WHERE check_duration_ms IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(ReplicaStats {
            accounts_configured,
            verified,
            pending,
            incomplete,
            corrupt,
            unavailable,
            avg_check_ms,
        })
    }

    /// Returns `true` when `nzb_id` may be downloaded through the public
    /// Newznab API (`GET /api?t=get`): if any replica account is configured,
    /// only `verified` NZBs are exposed; otherwise `complete` and `verified`.
    pub fn public_nzb_visible(&self, nzb_id: &str) -> Result<bool, StoreError> {
        let c = self.conn.lock().unwrap();
        let require_verified = has_replica_accounts_conn(&c)?;
        let state: Option<String> = c
            .query_row("SELECT state FROM nzbs WHERE id = ?1", [nzb_id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(match state.as_deref() {
            Some("verified") => true,
            Some("complete") => !require_verified,
            _ => false,
        })
    }
}

fn derive_summary(nzb_state: &str, accounts: &[ReplicaAccountStatus]) -> (String, i64, i64) {
    if nzb_state == "verified" {
        let segs = accounts
            .iter()
            .map(|a| (a.segments_present, a.segments_total))
            .max_by_key(|&(_, total)| total)
            .unwrap_or((0, 0));
        return ("verified".into(), segs.0, segs.1);
    }
    if nzb_state == "unavailable" {
        let worst = accounts
            .iter()
            .filter(|a| a.segments_total > 0)
            .min_by_key(|a| a.segments_present)
            .map(|a| (a.segments_present, a.segments_total))
            .unwrap_or((0, 0));
        return ("unavailable".into(), worst.0, worst.1);
    }
    if accounts.iter().any(|a| a.status == "corrupt") {
        let row = accounts
            .iter()
            .find(|a| a.status == "corrupt")
            .map(|a| (a.segments_present, a.segments_total))
            .unwrap_or((0, 0));
        return ("corrupt".into(), row.0, row.1);
    }
    if let Some(worst) = accounts
        .iter()
        .filter(|a| a.status == "incomplete" || a.status == "missing")
        .min_by_key(|a| a.segments_present)
    {
        return (
            "incomplete".into(),
            worst.segments_present,
            worst.segments_total,
        );
    }
    if !accounts.is_empty() {
        let total = accounts.iter().map(|a| a.segments_total).max().unwrap_or(0);
        let present = accounts
            .iter()
            .map(|a| a.segments_present)
            .max()
            .unwrap_or(0);
        return ("pending".into(), present, total);
    }
    ("unchecked".into(), 0, 0)
}
