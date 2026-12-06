//! Persistent pool of authenticated NNTP posting connections.
//!
//! Reuses live TCP+TLS+AUTH connections across files of the same job
//! (including PAR 2.0 companion volumes) and across consecutive jobs in a
//! worker, eliminating per-file TLS handshakes, `AUTHINFO` round-trips and
//! poster start stagger.

use reborn_nntp::{NntpConfig, NntpConnection};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default time an unused connection may remain pooled before being closed
/// with `QUIT`. Long enough to survive `LINK_DOWN` bursts without dropping
/// warm connections mid-startup; server-closed sockets are already detected
/// and replaced transparently on the next `POST`/`STAT`.
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(180);

/// Maximum time spent sending `QUIT` when closing evicted or drained sockets.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PoolKey {
    host: String,
    port: u16,
    tls: bool,
    username: Option<String>,
    ca_pem: Option<String>,
}

impl PoolKey {
    fn from_config(cfg: &NntpConfig) -> Self {
        Self {
            host: cfg.host.to_ascii_lowercase(),
            port: cfg.port,
            tls: cfg.tls,
            username: cfg.username.clone(),
            ca_pem: cfg.ca_pem.clone(),
        }
    }
}

struct PooledEntry {
    conn: NntpConnection,
    idle_since: Instant,
}

/// Thread-safe LIFO pool of idle authenticated [`NntpConnection`]s keyed by
/// account identity (never storing or logging passwords).
pub struct NntpPool {
    idle_ttl: Duration,
    entries: Mutex<HashMap<PoolKey, VecDeque<PooledEntry>>>,
    /// Keep a concurrent checkout from opening a replacement while evicted
    /// idle sockets are still closing outside the entries lock.
    maintenance: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for NntpPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count: usize = self
            .entries
            .lock()
            .unwrap()
            .values()
            .map(VecDeque::len)
            .sum();
        f.debug_struct("NntpPool")
            .field("idle_ttl", &self.idle_ttl)
            .field("idle_connections", &count)
            .finish()
    }
}

impl Default for NntpPool {
    fn default() -> Self {
        Self::new()
    }
}

impl NntpPool {
    pub fn new() -> Self {
        Self::with_idle_ttl(DEFAULT_IDLE_TTL)
    }

    pub fn with_idle_ttl(idle_ttl: Duration) -> Self {
        Self {
            idle_ttl,
            entries: Mutex::new(HashMap::new()),
            maintenance: tokio::sync::Mutex::new(()),
        }
    }

    /// Takes the most recently used non-expired connection for `cfg`, if any.
    /// Any expired connections evicted while searching are closed cleanly with
    /// `QUIT` before returning, so the server frees their slots before the
    /// caller opens a replacement connection.
    pub async fn take(&self, cfg: &NntpConfig) -> Option<NntpConnection> {
        let _maintenance = self.maintenance.lock().await;
        let key = PoolKey::from_config(cfg);
        let now = Instant::now();
        let mut expired = Vec::new();
        let found = {
            let mut map = self.entries.lock().unwrap();
            let mut chosen = None;
            if let Some(q) = map.get_mut(&key) {
                while let Some(entry) = q.pop_back() {
                    if now.duration_since(entry.idle_since) < self.idle_ttl {
                        chosen = Some(entry.conn);
                        break;
                    }
                    expired.push(entry.conn);
                }
                if q.is_empty() {
                    map.remove(&key);
                }
            }
            chosen
        };
        quit_all(expired).await;
        found
    }

    /// Returns a healthy connection to the pool for reuse.
    ///
    /// Expired entries and any overflow beyond `max_idle` (including `conn`
    /// itself if the pool is already full or `max_idle == 0`) are closed
    /// cleanly with `QUIT` outside the lock.
    pub async fn put(&self, cfg: &NntpConfig, conn: NntpConnection, max_idle: usize) {
        let _maintenance = self.maintenance.lock().await;
        if max_idle == 0 || self.idle_ttl.is_zero() {
            quit_all(vec![conn]).await;
            return;
        }
        let key = PoolKey::from_config(cfg);
        let now = Instant::now();
        let mut to_close = Vec::new();
        {
            let mut map = self.entries.lock().unwrap();
            let q = map.entry(key).or_default();
            // Evict expired entries and any excess over `max_idle` from the
            // oldest end first.
            while let Some(front) = q.front() {
                if now.duration_since(front.idle_since) >= self.idle_ttl || q.len() > max_idle {
                    if let Some(e) = q.pop_front() {
                        to_close.push(e.conn);
                    }
                } else {
                    break;
                }
            }
            if q.len() >= max_idle {
                to_close.push(conn);
            } else {
                q.push_back(PooledEntry {
                    conn,
                    idle_since: now,
                });
            }
        }
        quit_all(to_close).await;
    }

    /// Number of currently pooled idle connections for `cfg` (non-expired).
    pub fn idle_count(&self, cfg: &NntpConfig) -> usize {
        let key = PoolKey::from_config(cfg);
        let now = Instant::now();
        let map = self.entries.lock().unwrap();
        map.get(&key)
            .map(|q| {
                q.iter()
                    .filter(|e| now.duration_since(e.idle_since) < self.idle_ttl)
                    .count()
            })
            .unwrap_or(0)
    }

    /// Trims expired or excess idle connections for `cfg` down to `max_idle`
    /// and closes any evicted connections cleanly (`QUIT`).
    pub async fn trim(&self, cfg: &NntpConfig, max_idle: usize) {
        let _maintenance = self.maintenance.lock().await;
        let key = PoolKey::from_config(cfg);
        let now = Instant::now();
        let evicted: Vec<NntpConnection> = {
            let mut map = self.entries.lock().unwrap();
            let mut out = Vec::new();
            if let Some(q) = map.get_mut(&key) {
                while let Some(front) = q.front() {
                    if now.duration_since(front.idle_since) >= self.idle_ttl || q.len() > max_idle {
                        if let Some(e) = q.pop_front() {
                            out.push(e.conn);
                        }
                    } else {
                        break;
                    }
                }
                if q.is_empty() {
                    map.remove(&key);
                }
            }
            out
        };
        quit_all(evicted).await;
    }

    /// Closes all idle connections for a single account (e.g. before a shared
    /// NZB download/upload split takes over the account's connection budget).
    pub async fn close_account(&self, cfg: &NntpConfig) {
        let _maintenance = self.maintenance.lock().await;
        let key = PoolKey::from_config(cfg);
        let conns: Vec<NntpConnection> = {
            let mut map = self.entries.lock().unwrap();
            map.remove(&key)
                .map(|q| q.into_iter().map(|e| e.conn).collect())
                .unwrap_or_default()
        };
        quit_all(conns).await;
    }

    /// Closes every idle connection in the pool cleanly (`QUIT`).
    pub async fn close_all(&self) {
        let _maintenance = self.maintenance.lock().await;
        let conns: Vec<NntpConnection> = {
            let mut map = self.entries.lock().unwrap();
            map.drain()
                .flat_map(|(_, q)| q.into_iter().map(|e| e.conn))
                .collect()
        };
        quit_all(conns).await;
    }
}

async fn quit_all(conns: Vec<NntpConnection>) {
    if conns.is_empty() {
        return;
    }
    let futs = conns.into_iter().map(|c| c.quit());
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, futures::future::join_all(futs)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use reborn_core::Secret;
    use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig};

    #[tokio::test]
    async fn lifo_reuse_and_max_idle_cap() {
        let m = MockNntp::start(MockNntpConfig::default()).await;
        let cfg = NntpConfig::new("127.0.0.1", m.addr.port(), false)
            .with_credentials("user", Secret::new("pass"));
        let pool = NntpPool::new();
        let c1 = NntpConnection::connect(&cfg).await.unwrap();
        let c2 = NntpConnection::connect(&cfg).await.unwrap();
        let c3 = NntpConnection::connect(&cfg).await.unwrap();

        pool.put(&cfg, c1, 2).await;
        pool.put(&cfg, c2, 2).await;
        assert_eq!(pool.idle_count(&cfg), 2);
        pool.put(&cfg, c3, 2).await;
        assert_eq!(pool.idle_count(&cfg), 2);
        assert_eq!(
            m.state
                .quits_received
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );

        let taken = pool.take(&cfg).await;
        assert!(taken.is_some());
        assert_eq!(pool.idle_count(&cfg), 1);
        taken.unwrap().quit().await;
        pool.close_all().await;
        assert_eq!(pool.idle_count(&cfg), 0);
        assert_eq!(
            m.state
                .quits_received
                .load(std::sync::atomic::Ordering::Relaxed),
            3
        );
    }

    #[tokio::test]
    async fn expired_connections_are_not_returned_and_send_quit() {
        let m = MockNntp::start(MockNntpConfig::default()).await;
        let cfg = NntpConfig::new("127.0.0.1", m.addr.port(), false)
            .with_credentials("user", Secret::new("pass"));
        let pool = NntpPool::with_idle_ttl(Duration::from_millis(20));
        let c1 = NntpConnection::connect(&cfg).await.unwrap();
        let c2 = NntpConnection::connect(&cfg).await.unwrap();
        pool.put(&cfg, c1, 2).await;
        pool.put(&cfg, c2, 2).await;
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert!(pool.take(&cfg).await.is_none());
        assert_eq!(pool.idle_count(&cfg), 0);
        assert_eq!(
            m.state
                .quits_received
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
    }

    #[tokio::test]
    async fn put_sends_quit_for_expired_entries() {
        let m = MockNntp::start(MockNntpConfig::default()).await;
        let cfg = NntpConfig::new("127.0.0.1", m.addr.port(), false)
            .with_credentials("user", Secret::new("pass"));
        let pool = NntpPool::with_idle_ttl(Duration::from_millis(20));
        let c1 = NntpConnection::connect(&cfg).await.unwrap();
        pool.put(&cfg, c1, 2).await;
        tokio::time::sleep(Duration::from_millis(35)).await;
        let c2 = NntpConnection::connect(&cfg).await.unwrap();
        pool.put(&cfg, c2, 2).await;
        assert_eq!(
            m.state
                .quits_received
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
        pool.close_all().await;
        assert_eq!(
            m.state
                .quits_received
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
    }

    #[tokio::test]
    async fn trim_evicts_excess_idle_connections() {
        let m = MockNntp::start(MockNntpConfig::default()).await;
        let cfg = NntpConfig::new("127.0.0.1", m.addr.port(), false)
            .with_credentials("user", Secret::new("pass"));
        let pool = NntpPool::new();
        for _ in 0..4 {
            let c = NntpConnection::connect(&cfg).await.unwrap();
            pool.put(&cfg, c, 4).await;
        }
        assert_eq!(pool.idle_count(&cfg), 4);
        pool.trim(&cfg, 2).await;
        assert_eq!(pool.idle_count(&cfg), 2);
        assert_eq!(
            m.state
                .quits_received
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
        pool.close_all().await;
        assert_eq!(pool.idle_count(&cfg), 0);
        assert_eq!(
            m.state
                .quits_received
                .load(std::sync::atomic::Ordering::Relaxed),
            4
        );
    }
}
