//! Split of one Usenet account's connections between downloading (an NZB
//! source re-read from Usenet) and posting, adjustable while a file is
//! transferred (D35).
//!
//! Both sides draw permits from a [`DynamicLimit`]; their capacities always
//! add up to the account's connection limit. In adaptive mode a controller
//! watches which side waits for the other and moves connections towards the
//! bottleneck:
//!
//! * posters idle waiting for segments → the download is too slow → one more
//!   download connection;
//! * the reader blocked on a full queue / memory budget → posting is too slow
//!   → one more posting connection.
//!
//! Every move is checked against the measured throughput of the next window
//! and undone (with a smaller step) if it made things worse, so the split
//! settles where the transfer is fastest.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// A counting limit whose capacity can change at any time. Lowering it does
/// not revoke permits already handed out; new ones wait until usage drops.
pub struct DynamicLimit {
    state: Mutex<LimitState>,
    notify: Notify,
}

struct LimitState {
    capacity: usize,
    used: usize,
}

/// Returned by [`DynamicLimit::acquire`]; releases its slot on drop.
pub struct LimitPermit {
    limit: Arc<DynamicLimit>,
}

impl Drop for LimitPermit {
    fn drop(&mut self) {
        self.limit.state.lock().unwrap().used -= 1;
        self.limit.notify.notify_waiters();
    }
}

impl DynamicLimit {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LimitState { capacity, used: 0 }),
            notify: Notify::new(),
        })
    }

    pub fn capacity(&self) -> usize {
        self.state.lock().unwrap().capacity
    }

    pub fn in_use(&self) -> usize {
        self.state.lock().unwrap().used
    }

    pub fn set_capacity(&self, capacity: usize) {
        self.state.lock().unwrap().capacity = capacity;
        self.notify.notify_waiters();
    }

    pub fn try_acquire(self: &Arc<Self>) -> Option<LimitPermit> {
        let mut s = self.state.lock().unwrap();
        if s.used < s.capacity {
            s.used += 1;
            Some(LimitPermit {
                limit: Arc::clone(self),
            })
        } else {
            None
        }
    }

    pub async fn acquire(self: &Arc<Self>) -> LimitPermit {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(p) = self.try_acquire() {
                return p;
            }
            notified.await;
        }
    }
}

/// How one account's connections are shared between download and posting.
pub struct ConnectionSplit {
    total: usize,
    /// Work slots: how many connections each side may be using.
    pub download: Arc<DynamicLimit>,
    pub upload: Arc<DynamicLimit>,
    /// One token per *open* connection, of either side (capacity `total`).
    /// Slots move instantly; tokens only once the other side has closed a
    /// connection, so the account limit holds during every transition.
    pub connections: Arc<DynamicLimit>,
    adaptive: bool,
    max_download: usize,
    window: Duration,
    /// Microseconds posters holding a slot spent waiting for a segment.
    posters_starved_us: AtomicU64,
    /// Microseconds the reader spent waiting for queue space / memory budget.
    reader_blocked_us: AtomicU64,
    /// Number of split changes made by the controller (diagnostics).
    changes: AtomicUsize,
}

impl std::fmt::Debug for ConnectionSplit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionSplit")
            .field("total", &self.total)
            .field("download", &self.download.capacity())
            .field("upload", &self.upload.capacity())
            .field("adaptive", &self.adaptive)
            .finish()
    }
}

/// Default measuring window of the adaptive controller.
pub const DEFAULT_WINDOW: Duration = Duration::from_secs(8);

impl ConnectionSplit {
    /// A fixed split: `download` connections read, the rest post.
    pub fn fixed(total: usize, download: usize) -> Arc<Self> {
        Arc::new(Self::build(total, download, false))
    }

    /// Starts from an even split and adapts.
    pub fn adaptive(total: usize) -> Arc<Self> {
        Arc::new(Self::build(total, total / 2, true))
    }

    /// Changes the controller's measuring window (tests and benchmarks).
    pub fn with_window(mut self: Arc<Self>, window: Duration) -> Arc<Self> {
        Arc::get_mut(&mut self)
            .expect("split not shared yet")
            .window = window;
        self
    }

    fn build(total: usize, download: usize, adaptive: bool) -> Self {
        let total = total.max(2);
        // Keep at least a quarter of the connections posting: memory held
        // by in-flight downloads is bounded by `max_download`.
        let max_download = (total - (total / 4).max(1)).max(1);
        let download = download.clamp(1, max_download);
        Self {
            total,
            download: DynamicLimit::new(download),
            upload: DynamicLimit::new(total - download),
            connections: DynamicLimit::new(total),
            adaptive,
            max_download,
            window: DEFAULT_WINDOW,
            posters_starved_us: AtomicU64::new(0),
            reader_blocked_us: AtomicU64::new(0),
            changes: AtomicUsize::new(0),
        }
    }

    pub fn total(&self) -> usize {
        self.total
    }

    pub fn is_adaptive(&self) -> bool {
        self.adaptive
    }

    /// Most connections the download side may ever use.
    pub fn max_download(&self) -> usize {
        self.max_download
    }

    pub fn download_connections(&self) -> usize {
        self.download.capacity()
    }

    pub fn upload_connections(&self) -> usize {
        self.upload.capacity()
    }

    pub fn changes(&self) -> usize {
        self.changes.load(Ordering::Relaxed)
    }

    fn set_download(&self, download: usize) {
        let d = download.clamp(1, self.max_download);
        self.download.set_capacity(d);
        self.upload.set_capacity(self.total - d);
        self.changes.fetch_add(1, Ordering::Relaxed);
        tracing::debug!(
            download = d,
            upload = self.total - d,
            "connection split changed"
        );
    }

    pub(crate) fn record_starved(&self, d: Duration) {
        self.posters_starved_us
            .fetch_add(d.as_micros() as u64, Ordering::Relaxed);
    }

    pub(crate) fn record_blocked(&self, d: Duration) {
        self.reader_blocked_us
            .fetch_add(d.as_micros() as u64, Ordering::Relaxed);
    }

    /// Runs until aborted: every window, decides whether to move a
    /// connection. `confirmed` returns the bytes confirmed so far;
    /// `paused` skips windows while the transfer is paused.
    pub(crate) async fn control(&self, confirmed: impl Fn() -> u64, paused: impl Fn() -> bool) {
        let mut step = (self.total / 8).max(1);
        let mut last_dir = 0i64;
        // (download before the change, throughput before the change)
        let mut probe: Option<(usize, f64)> = None;
        let mut cooldown = 0u32;
        let mut last_bytes = confirmed();
        self.posters_starved_us.swap(0, Ordering::Relaxed);
        self.reader_blocked_us.swap(0, Ordering::Relaxed);
        loop {
            tokio::time::sleep(self.window).await;
            let bytes = confirmed();
            let starved_us = self.posters_starved_us.swap(0, Ordering::Relaxed);
            let blocked_us = self.reader_blocked_us.swap(0, Ordering::Relaxed);
            let secs = self.window.as_secs_f64();
            let tput = bytes.saturating_sub(last_bytes) as f64 / secs;
            last_bytes = bytes;
            if paused() {
                probe = None;
                continue;
            }
            let window_us = self.window.as_micros() as f64;
            let starved = starved_us as f64 / (window_us * self.upload_connections() as f64);
            let blocked = blocked_us as f64 / window_us;
            let download = self.download_connections();

            if let Some((before, before_tput)) = probe.take()
                && tput < before_tput * 0.92
            {
                // The last move made things worse: undo it, smaller steps.
                self.set_download(before);
                step = (step / 2).max(1);
                cooldown = 1;
                last_dir = 0;
                continue;
            }
            if cooldown > 0 {
                cooldown -= 1;
                continue;
            }
            let dir = if starved > 0.15 && blocked < 0.5 {
                1
            } else if blocked > 0.5 && starved < 0.15 {
                -1
            } else {
                0
            };
            if dir == 0 {
                continue;
            }
            if last_dir != 0 && dir != last_dir {
                step = (step / 2).max(1);
            }
            last_dir = dir;
            let target =
                (download as i64 + dir * step as i64).clamp(1, self.max_download as i64) as usize;
            if target != download {
                probe = Some((download, tput));
                self.set_download(target);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dynamic_limit_waits_and_follows_capacity_changes() {
        let l = DynamicLimit::new(1);
        let a = l.try_acquire().unwrap();
        assert!(l.try_acquire().is_none());
        let l2 = Arc::clone(&l);
        let waiter = tokio::spawn(async move { l2.acquire().await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());
        l.set_capacity(2);
        let b = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(l.in_use(), 2);
        l.set_capacity(1);
        drop(a);
        assert!(
            l.try_acquire().is_none(),
            "still at capacity 1 with one in use"
        );
        drop(b);
        assert!(l.try_acquire().is_some());
    }

    #[test]
    fn split_always_adds_up_and_keeps_posters() {
        for total in [1, 2, 3, 8, 50, 100] {
            let s = ConnectionSplit::adaptive(total);
            assert_eq!(s.download_connections() + s.upload_connections(), s.total());
            assert!(s.download_connections() >= 1);
            s.set_download(1000);
            assert_eq!(s.download_connections(), s.max_download());
            assert!(s.upload_connections() >= 1);
        }
    }

    #[tokio::test]
    async fn controller_moves_towards_the_starved_side() {
        let s = ConnectionSplit::adaptive(20).with_window(Duration::from_millis(30));
        let start = s.download_connections();
        let bytes = Arc::new(AtomicU64::new(0));
        let ctl = {
            let s = Arc::clone(&s);
            let bytes = Arc::clone(&bytes);
            tokio::spawn(async move { s.control(|| bytes.load(Ordering::Relaxed), || false).await })
        };
        // Posters starve all the time while throughput keeps rising.
        for i in 0..10u64 {
            s.record_starved(Duration::from_millis(30 * s.upload_connections() as u64));
            bytes.store((i + 1) * (i + 1) * 1_000_000, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        ctl.abort();
        assert!(s.download_connections() > start, "{s:?}");
    }
}
