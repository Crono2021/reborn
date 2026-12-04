//! Fast availability check of many articles: pipelined `STAT` over a few
//! parallel connections.
//!
//! `STAT` proves the server has an article, not that its content is right;
//! callers that need integrity also download a sample (see the coordinator's
//! replica checker). Measured on real providers: ~1 000–5 000 `STAT`/s per
//! account with 10 connections and batches of 200, i.e. a 140 GB file
//! (~190 000 segments) in 40–190 s and a 1 GB episode in about one second.

use crate::{NntpConfig, NntpConnection, NntpError};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `STAT` commands sent per write.
pub const STAT_BATCH: usize = 200;

/// Checks every id in `message_ids` with up to `connections` parallel
/// connections (at least one, never more than batches). Returns one flag per
/// id, in order: `true` = present. A batch whose connection fails is retried
/// once on a fresh connection; account problems fail the whole check.
pub async fn stat_all(
    cfg: &NntpConfig,
    message_ids: &[String],
    connections: usize,
) -> Result<Vec<bool>, NntpError> {
    if message_ids.is_empty() {
        return Ok(Vec::new());
    }
    let batches = message_ids.len().div_ceil(STAT_BATCH);
    let workers = connections.clamp(1, batches);
    let ids: Arc<Vec<String>> = Arc::new(message_ids.to_vec());
    let next = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::with_capacity(workers);
    for _ in 0..workers {
        let cfg = cfg.clone();
        let ids = Arc::clone(&ids);
        let next = Arc::clone(&next);
        tasks.push(tokio::spawn(async move {
            let mut found: Vec<(usize, Vec<bool>)> = Vec::new();
            let mut conn: Option<NntpConnection> = None;
            loop {
                let b = next.fetch_add(1, Ordering::Relaxed);
                if b >= batches {
                    break;
                }
                let start = b * STAT_BATCH;
                let end = (start + STAT_BATCH).min(ids.len());
                let batch: Vec<&str> = ids[start..end].iter().map(String::as_str).collect();
                let mut attempt = 0u32;
                let flags = loop {
                    attempt += 1;
                    let c = match conn.as_mut() {
                        Some(c) => c,
                        None => conn.insert(NntpConnection::connect(&cfg).await?),
                    };
                    match c.stat_pipelined(&batch).await {
                        Ok(flags) => break flags,
                        Err(e) if e.is_transient() && attempt < 3 => {
                            // The connection may be mid-response: never reuse it.
                            conn = None;
                            tokio::time::sleep(std::time::Duration::from_millis(
                                500 * u64::from(attempt),
                            ))
                            .await;
                        }
                        Err(e) => return Err(e),
                    }
                };
                found.push((start, flags));
            }
            if let Some(c) = conn {
                c.quit().await;
            }
            Ok::<_, NntpError>(found)
        }));
    }
    let mut out = vec![false; ids.len()];
    let mut first_err = None;
    for t in tasks {
        match t.await {
            Ok(Ok(parts)) => {
                for (start, flags) in parts {
                    out[start..start + flags.len()].copy_from_slice(&flags);
                }
            }
            Ok(Err(e)) => {
                first_err.get_or_insert(e);
            }
            Err(e) => {
                first_err.get_or_insert(NntpError::Protocol(format!("stat task: {e}")));
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(out),
    }
}
