//! Posting through multiple upload accounts.

use reborn_core::Secret;
use reborn_nntp::NntpConfig;
use reborn_providers::net_guard::NetPolicy;
use reborn_providers::{HttpByteSource, HttpClientOptions};
use reborn_testkit::http_origin::{FileSpec, HttpOrigin};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig};
use reborn_testkit::synthetic;
use reborn_transfer::engine::{FileInput, PostAccount};
use reborn_transfer::*;
use std::sync::Arc;
use std::time::Duration;

const SEG: u64 = 100_000;

fn nntp_cfg(m: &MockNntp) -> NntpConfig {
    NntpConfig::new("127.0.0.1", m.addr.port(), false).with_credentials("user", Secret::new("pass"))
}

fn engine_cfg(par2: bool) -> EngineConfig {
    EngineConfig {
        segment_size: SEG,
        buffer_budget: 8 * 1024 * 1024,
        nntp_connections: 2,
        newsgroups: vec!["alt.binaries.test".into()],
        backoff_base: Duration::from_millis(10),
        backoff_max: Duration::from_millis(100),
        par2: if par2 {
            Par2Config::default()
        } else {
            Par2Config::disabled()
        },
        ..Default::default()
    }
}

fn engine(accounts: &[(&MockNntp, usize)], store: CheckpointStore, par2: bool) -> Engine {
    Engine::with_accounts(
        engine_cfg(par2),
        accounts
            .iter()
            .map(|(m, c)| PostAccount {
                nntp: nntp_cfg(m),
                connections: *c,
            })
            .collect(),
        store,
        Arc::new(Limits::unlimited()),
    )
    .unwrap()
}

fn input(origin: &HttpOrigin, name: &str, size: u64) -> FileInput {
    let src = HttpByteSource::new(
        Secret::new(origin.url(name)),
        HttpClientOptions {
            policy: NetPolicy::LOCAL_TESTING,
        },
    )
    .unwrap();
    FileInput {
        file_id: format!("f-{name}"),
        job_id: "job-v".into(),
        file_index: 0,
        file_count: 1,
        original_name: name.into(),
        path: vec![],
        size,
        source: Arc::new(src),
    }
}

async fn run(
    e: &Engine,
    origin: &HttpOrigin,
    name: &str,
    size: u64,
) -> Result<JobOutcome, TransferError> {
    transfer_job(
        e,
        "job-v",
        vec![input(origin, name, size)],
        &TransferControl::new(),
        &[Arc::new(Progress::default())],
    )
    .await
}

fn ids(out: &JobOutcome) -> Vec<String> {
    out.nzb
        .files
        .iter()
        .flat_map(|f| f.segments.iter().map(|s| s.message_id.clone()))
        .collect()
}

#[tokio::test]
async fn posts_through_every_upload_account() {
    let origin = HttpOrigin::start().await;
    let a = MockNntp::start(MockNntpConfig::default()).await;
    let b = MockNntp::start(MockNntpConfig::default()).await;
    // Large enough that every staggered poster gets work.
    let size: u64 = 15_000_000;
    origin.add("m.mkv", FileSpec::new(size, 3));
    let e = engine(
        &[(&a, 2), (&b, 2)],
        CheckpointStore::open_in_memory().unwrap(),
        false,
    );
    assert_eq!(e.cfg.nntp_connections, 4);
    let out = run(&e, &origin, "m.mkv", size).await.unwrap();
    let total = size.div_ceil(SEG) as usize;
    assert_eq!(a.article_count() + b.article_count(), total);
    assert!(
        a.article_count() > 0 && b.article_count() > 0,
        "both accounts post"
    );
    for id in ids(&out) {
        assert!(
            a.article(&id).is_some() ^ b.article(&id).is_some(),
            "each article once"
        );
    }
    assert_eq!(
        out.files[0].record.sha256.as_deref(),
        Some(synthetic::sha256_hex(3, size).as_str())
    );
}

#[tokio::test]
async fn a_split_needs_a_single_upload_account() {
    let a = MockNntp::start(MockNntpConfig::default()).await;
    let mut cfg = engine_cfg(false);
    cfg.split = Some(ConnectionSplit::adaptive(4));
    let r = Engine::with_accounts(
        cfg,
        vec![
            PostAccount {
                nntp: nntp_cfg(&a),
                connections: 2,
            },
            PostAccount {
                nntp: nntp_cfg(&a),
                connections: 2,
            },
        ],
        CheckpointStore::open_in_memory().unwrap(),
        Arc::new(Limits::unlimited()),
    );
    assert!(matches!(r, Err(TransferError::Config(_))));
}
