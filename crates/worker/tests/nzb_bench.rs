//! Benchmark of how an NZB re-post shares one Usenet account's connections
//! between downloading and posting (D35). Simulated network only: a source
//! server and a sink server, each behind a shaping proxy calibrated so that
//! one connection fetching one article at a time does ~1 MB/s, like the
//! real measurement on 2026-12-01.
//!
//! ```text
//! cargo test --release -p reborn-worker --test nzb_bench -- --ignored --nocapture
//! ```
//!
//! `REBORN_BENCH_MB` sets the file size (default 768 MiB).

use reborn_core::Secret;
use reborn_nntp::NntpConfig;
use reborn_nzb::{NzbFile, Segment};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig, StoreMode, StoredArticle};
use reborn_testkit::shaper::{ShapeConfig, ShapedProxy};
use reborn_transfer::{
    CheckpointStore, ConnectionSplit, Engine, EngineConfig, FileInput, Limits, Progress,
    TransferControl, transfer_job,
};
use reborn_worker::nzb_source::{NzbByteSource, NzbFetch};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const CONNECTIONS: usize = 50;
const SEGMENT: usize = 716_800;
const MB: f64 = 1_000_000.0;

struct Scenario {
    name: &'static str,
    one_way_ms: u64,
    body_delay_ms: u64,
    conn_down: f64,
    conn_up: f64,
    line_down: f64,
    line_up: f64,
}

const SCENARIOS: &[Scenario] = &[
    // The provider takes ~0.5 s to start sending each article.
    Scenario {
        name: "servidor lento por artículo",
        one_way_ms: 20,
        body_delay_ms: 500,
        conn_down: 5.0,
        conn_up: 5.8,
        line_down: 100.0,
        line_up: 46.0,
    },
    // The provider caps each download connection at ~1.1 MB/s.
    Scenario {
        name: "bajada limitada por conexión",
        one_way_ms: 20,
        body_delay_ms: 0,
        conn_down: 1.1,
        conn_up: 5.8,
        line_down: 100.0,
        line_up: 46.0,
    },
    // Long network path (300 ms RTT).
    Scenario {
        name: "latencia de red alta",
        one_way_ms: 150,
        body_delay_ms: 200,
        conn_down: 4.0,
        conn_up: 5.8,
        line_down: 100.0,
        line_up: 46.0,
    },
    // Posting is the slow side: 1 MB/s per connection, 30 MB/s line.
    Scenario {
        name: "subida lenta",
        one_way_ms: 20,
        body_delay_ms: 500,
        conn_down: 5.0,
        conn_up: 1.0,
        line_down: 100.0,
        line_up: 30.0,
    },
];

#[derive(Clone, Copy)]
enum Strategy {
    Fixed { download: usize },
    Adaptive,
}

impl Strategy {
    fn label(self) -> String {
        match self {
            Strategy::Fixed { download } => {
                format!("fijo {download}↓/{}↑", CONNECTIONS - download)
            }
            Strategy::Adaptive => "adaptativo".into(),
        }
    }
}

const STRATEGIES: &[Strategy] = &[
    Strategy::Fixed { download: 10 },
    Strategy::Fixed { download: 25 },
    Strategy::Adaptive,
];

fn bps(mb: f64) -> Option<u64> {
    Some((mb * MB) as u64)
}

fn nntp(addr: std::net::SocketAddr) -> NntpConfig {
    NntpConfig::new("127.0.0.1", addr.port(), false).with_credentials("user", Secret::new("pass"))
}

/// Stores the source file as yEnc articles directly in the mock's memory.
fn seed(server: &MockNntp, size: u64) -> NzbFile {
    let total = size.div_ceil(SEGMENT as u64);
    let file_crc = {
        let mut h = crc32fast::Hasher::new();
        let mut off = 0;
        while off < size {
            let len = (size - off).min(SEGMENT as u64) as usize;
            h.update(&reborn_testkit::synthetic::bytes(7, off, len));
            off += len as u64;
        }
        h.finalize()
    };
    let mut segments = Vec::new();
    let mut articles = server.state.articles.lock().unwrap();
    for i in 0..total {
        let off = i * SEGMENT as u64;
        let len = (size - off).min(SEGMENT as u64) as usize;
        let data = reborn_testkit::synthetic::bytes(7, off, len);
        let mut body = Vec::new();
        reborn_yenc::encode_part(
            &data,
            &reborn_yenc::PartHeader {
                name: "source.mkv",
                part: i as u32 + 1,
                total: total as u32,
                file_size: size,
                offset: off,
                file_crc32: (i + 1 == total).then_some(file_crc),
                line_len: 128,
            },
            &mut body,
        )
        .unwrap();
        let id = format!("bench-{i}@source.example");
        segments.push(Segment {
            number: i as u32 + 1,
            bytes: body.len() as u64,
            message_id: id.clone(),
        });
        articles.insert(
            id,
            StoredArticle {
                headers: String::new(),
                body: Some(body),
                part_crc32: None,
                part_offset: None,
                part_len: None,
            },
        );
    }
    NzbFile {
        poster: "poster@source.example".into(),
        date: 1,
        subject: "\"source.mkv\" yEnc".into(),
        groups: vec!["alt.binaries.test".into()],
        segments,
    }
}

async fn run(
    file: &NzbFile,
    source_cfg: &NntpConfig,
    sink_cfg: &NntpConfig,
    strategy: Strategy,
) -> (f64, usize) {
    let split = match strategy {
        Strategy::Fixed { download } => ConnectionSplit::fixed(CONNECTIONS, download),
        Strategy::Adaptive => ConnectionSplit::adaptive(CONNECTIONS),
    };
    let (source, size, name) = NzbByteSource::inspect(source_cfg.clone(), file.clone())
        .await
        .unwrap();
    let source = source.with_fetch(NzbFetch::with_split(Arc::clone(&split)));
    let engine = Engine::new(
        EngineConfig {
            newsgroups: vec!["alt.binaries.test".into()],
            nntp_connections: CONNECTIONS,
            split: Some(Arc::clone(&split)),
            ..EngineConfig::default()
        },
        sink_cfg.clone(),
        CheckpointStore::open_in_memory().unwrap(),
        Arc::new(Limits::unlimited()),
    )
    .unwrap();
    let progress = Arc::new(Progress::default());
    let started = Instant::now();
    let reporter = {
        let progress = Arc::clone(&progress);
        let split = Arc::clone(&split);
        tokio::spawn(async move {
            let mut last = 0;
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let now = progress.bytes_confirmed.load(Ordering::Relaxed);
                eprintln!(
                    "      t={:>3}s  {:>6.1} MB/s  reparto {}↓/{}↑",
                    started.elapsed().as_secs(),
                    (now - last) as f64 / 5.0 / MB,
                    split.download_connections(),
                    split.upload_connections()
                );
                last = now;
            }
        })
    };
    transfer_job(
        &engine,
        "bench",
        vec![FileInput {
            file_id: "bench-file".into(),
            job_id: "bench".into(),
            original_name: name,
            path: Vec::new(),
            file_index: 0,
            file_count: 1,
            size,
            source: Arc::new(source),
        }],
        &TransferControl::new(),
        &[Arc::clone(&progress)],
    )
    .await
    .unwrap();
    reporter.abort();
    let secs = started.elapsed().as_secs_f64();
    (size as f64 / secs / MB, split.download_connections())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "benchmark: run explicitly in release mode"]
async fn connection_split_strategies() {
    let size_mb: u64 = std::env::var("REBORN_BENCH_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(768);
    let size = size_mb * 1024 * 1024;
    let mut table = Vec::new();
    for sc in SCENARIOS {
        eprintln!("\n== {} ==", sc.name);
        let source = MockNntp::start(MockNntpConfig {
            max_connections: 200,
            body_delay: Duration::from_millis(sc.body_delay_ms),
            ..MockNntpConfig::default()
        })
        .await;
        let file = seed(&source, size);
        let sink = MockNntp::start(MockNntpConfig {
            max_connections: 200,
            store: StoreMode::VerifyOnly,
            ..MockNntpConfig::default()
        })
        .await;
        let delay = Duration::from_millis(sc.one_way_ms);
        let down_proxy = ShapedProxy::start(
            source.addr,
            ShapeConfig {
                one_way_delay: delay,
                conn_down_bps: bps(sc.conn_down),
                line_down_bps: bps(sc.line_down),
                ..ShapeConfig::default()
            },
        )
        .await;
        let up_proxy = ShapedProxy::start(
            sink.addr,
            ShapeConfig {
                one_way_delay: delay,
                conn_up_bps: bps(sc.conn_up),
                line_up_bps: bps(sc.line_up),
                ..ShapeConfig::default()
            },
        )
        .await;
        for &st in STRATEGIES {
            eprintln!("   -- {}", st.label());
            sink.state.articles.lock().unwrap().clear();
            let (mbps, final_down) =
                run(&file, &nntp(down_proxy.addr), &nntp(up_proxy.addr), st).await;
            eprintln!("   => {mbps:.1} MB/s (reparto final {final_down}↓)");
            table.push((sc.name, st.label(), mbps, final_down));
        }
    }
    eprintln!("\n| Escenario | Estrategia | MB/s | Reparto final ↓ |\n|---|---|---|---|");
    for (sc, st, mbps, down) in table {
        eprintln!("| {sc} | {st} | {mbps:.1} | {down} |");
    }
}
