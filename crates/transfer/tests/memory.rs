//! Bounded-memory test with large synthetic files (generated on the fly,
//! never stored). Run in release mode:
//!
//! ```sh
//! REBORN_MEM_TEST_GB=1  cargo test --release -p reborn-transfer --test memory -- --ignored --nocapture
//! REBORN_MEM_TEST_GB=10 cargo test --release -p reborn-transfer --test memory -- --ignored --nocapture
//! ```
//!
//! Peak RSS growth must stay below the buffer budget plus a fixed overhead
//! and must not depend on the file size.

use reborn_core::Secret;
use reborn_nntp::NntpConfig;
use reborn_providers::net_guard::NetPolicy;
use reborn_providers::{HttpByteSource, HttpClientOptions};
use reborn_testkit::http_origin::{FileSpec, HttpOrigin};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig, StoreMode};
use reborn_testkit::synthetic;
use reborn_transfer::engine::FileInput;
use reborn_transfer::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Counts live heap bytes, to tell real allocations from allocator retention.
struct CountingAlloc;
static LIVE: AtomicU64 = AtomicU64::new(0);
static LIVE_PEAK: AtomicU64 = AtomicU64::new(0);

unsafe impl std::alloc::GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc(l) };
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size() as u64, Ordering::Relaxed) + l.size() as u64;
            LIVE_PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(p, l) };
        LIVE.fetch_sub(l.size() as u64, Ordering::Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, new: usize) -> *mut u8 {
        let q = unsafe { std::alloc::System.realloc(p, l, new) };
        if !q.is_null() {
            if new > l.size() {
                let now = LIVE.fetch_add((new - l.size()) as u64, Ordering::Relaxed)
                    + (new - l.size()) as u64;
                LIVE_PEAK.fetch_max(now, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub((l.size() - new) as u64, Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const BUDGET: u64 = 64 * 1024 * 1024;
/// Allowance for allocator slack, tokio/hyper/rustls buffers, the mock
/// server's per-connection buffers and test bookkeeping.
const OVERHEAD: u64 = 96 * 1024 * 1024;

fn rss() -> u64 {
    memory_stats::memory_stats()
        .map(|m| m.physical_mem as u64)
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "large: run explicitly in release mode"]
async fn memory_stays_bounded_for_large_files() {
    let gb: f64 = std::env::var("REBORN_MEM_TEST_GB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1.0);
    let size = (gb * 1e9) as u64;
    let seed = 0xC0FFEE;
    let origin = HttpOrigin::start().await;
    let m = MockNntp::start(MockNntpConfig {
        store: StoreMode::VerifyOnly,
        ..Default::default()
    })
    .await;
    origin.add("big.bin", FileSpec::new(size, seed));

    let cfg = EngineConfig {
        buffer_budget: BUDGET,
        nntp_connections: 8,
        newsgroups: vec!["alt.binaries.test".into()],
        ..Default::default()
    };
    let nntp = NntpConfig::new("127.0.0.1", m.addr.port(), false)
        .with_credentials("user", Secret::new("pass"));
    // On-disk checkpoint DB, as in production (an in-memory DB would hold
    // every segment row in RAM and distort the measurement).
    let dir = tempfile::tempdir().unwrap();
    let store = CheckpointStore::open(&dir.path().join("cp.db")).unwrap();
    let e = Engine::new(cfg.clone(), nntp, store, Arc::new(Limits::unlimited())).unwrap();
    let src = HttpByteSource::new(
        Secret::new(origin.url("big.bin")),
        HttpClientOptions {
            policy: NetPolicy::LOCAL_TESTING,
        },
    )
    .unwrap();

    let baseline = rss();
    let heap_baseline = LIVE.load(Ordering::Relaxed);
    LIVE_PEAK.store(heap_baseline, Ordering::Relaxed);
    let peak = Arc::new(AtomicU64::new(baseline));
    let done = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (peak, done) = (Arc::clone(&peak), Arc::clone(&done));
        tokio::spawn(async move {
            while !done.load(Ordering::Relaxed) {
                peak.fetch_max(rss(), Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };

    let start = Instant::now();
    let input = FileInput {
        file_id: "big".into(),
        job_id: "j".into(),
        file_index: 0,
        file_count: 1,
        original_name: "big.bin".into(),
        path: vec![],
        size,
        source: Arc::new(src),
    };
    let progress = Arc::new(Progress::default());
    // Peak while streaming (until the last segment is confirmed), measured
    // separately from the final NZB construction.
    let streaming_peak = {
        let (progress, peak) = (Arc::clone(&progress), Arc::clone(&peak));
        let total = size.div_ceil(cfg.segment_size).max(1);
        tokio::spawn(async move {
            while progress.segments_confirmed.load(Ordering::Relaxed) < total {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            (
                peak.load(Ordering::Relaxed),
                LIVE_PEAK.load(Ordering::Relaxed),
                LIVE.load(Ordering::Relaxed),
            )
        })
    };
    let out = transfer_job(
        &e,
        "j",
        None,
        vec![input],
        &TransferControl::new(),
        &[progress],
    )
    .await
    .unwrap();
    let (streaming_peak, heap_peak, heap_at_end) = streaming_peak.await.unwrap();
    let elapsed = start.elapsed().as_secs_f64();
    done.store(true, Ordering::Relaxed);
    sampler.await.unwrap();
    let peak = peak.load(Ordering::Relaxed);
    let growth = peak.saturating_sub(baseline);

    // Integrity: engine SHA-256 and every published segment's CRC32.
    let expected_sha = synthetic::sha256_hex(seed, size);
    assert_eq!(
        out.files[0].record.sha256.as_deref(),
        Some(expected_sha.as_str())
    );
    let crcs = synthetic::segment_crcs(seed, size, cfg.segment_size as usize);
    let segs = &out.nzb.files[0].segments;
    assert_eq!(segs.len(), crcs.len());
    for s in segs {
        let a = m.article(&s.message_id).expect("article stored");
        assert_eq!(
            a.part_crc32,
            Some(crcs[s.number as usize - 1]),
            "segment {}",
            s.number
        );
        assert_eq!(
            a.part_offset,
            Some((s.number as u64 - 1) * cfg.segment_size)
        );
    }

    let streaming_growth = streaming_peak.saturating_sub(baseline);
    println!(
        "heap: baseline={} MB streaming_peak={} MB live_after_streaming={} MB",
        heap_baseline / 1_000_000,
        heap_peak / 1_000_000,
        heap_at_end / 1_000_000
    );
    println!(
        "size={:.2} GB segments={} time={:.1}s throughput={:.0} MB/s baseline_rss={} MB \
         streaming_peak_growth={} MB overall_peak_growth={} MB (includes in-memory NZB and mock index)",
        size as f64 / 1e9,
        segs.len(),
        elapsed,
        size as f64 / 1e6 / elapsed,
        baseline / 1_000_000,
        streaming_growth / 1_000_000,
        growth / 1_000_000
    );
    // Live heap while streaming: content buffers are bounded by the budget;
    // only small metadata grows with the number of segments (the mock
    // server's index here, ~300 B per article). Allow 1 KB per segment.
    let metadata_allowance = segs.len() as u64 * 1000;
    let heap_growth = heap_peak.saturating_sub(heap_baseline);
    assert!(
        heap_growth < BUDGET + 16 * 1024 * 1024 + metadata_allowance,
        "live heap grew by {} MB",
        heap_growth / 1_000_000
    );
    // RSS also includes memory the system allocator keeps after frees, so
    // the bound is looser; it must still be far below the file size.
    assert!(
        streaming_growth < BUDGET + OVERHEAD + 2 * metadata_allowance,
        "streaming RSS grew by {} MB",
        streaming_growth / 1_000_000
    );
}
