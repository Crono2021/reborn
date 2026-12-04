//! Several upload accounts and the post-upload check (download account):
//! lost articles are reposted alone, articles still propagating are only
//! reported, and the check never runs without a download account.

use reborn_core::Secret;
use reborn_nntp::NntpConfig;
use reborn_providers::net_guard::NetPolicy;
use reborn_providers::{HttpByteSource, HttpClientOptions};
use reborn_testkit::http_origin::{FileSpec, HttpOrigin};
use reborn_testkit::nntp_server::{Fault, MockNntp, MockNntpConfig};
use reborn_testkit::synthetic;
use reborn_transfer::engine::{FileInput, PostAccount};
use reborn_transfer::verify::VerifyTarget;
use reborn_transfer::*;
use std::sync::Arc;
use std::sync::atomic::Ordering;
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

fn target(m: &MockNntp, cross_server: bool) -> VerifyTarget {
    VerifyTarget {
        nntp: nntp_cfg(m),
        connections: 2,
        cross_server,
        background: cross_server,
        min_age: Duration::ZERO,
        grace: vec![Duration::from_millis(10), Duration::from_millis(20)],
    }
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
    assert!(out.verification.is_none(), "no download account, no check");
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

#[tokio::test]
async fn an_accepted_but_lost_article_is_reposted_alone() {
    let origin = HttpOrigin::start().await;
    let m = MockNntp::start(MockNntpConfig::default()).await;
    let size: u64 = 1_250_000;
    let total = size.div_ceil(SEG);
    origin.add("lost.mkv", FileSpec::new(size, 5));
    // The 4th POST is answered 240 but never stored.
    {
        let mut f = m.state.faults.lock().unwrap();
        f.extend([None, None, None, Some(Fault::AcceptButLose)]);
    }
    let store = CheckpointStore::open_in_memory().unwrap();
    let e = engine(&[(&m, 2)], store, false).with_verifier(Some(target(&m, false)));
    let err = run(&e, &origin, "lost.mkv", size).await.unwrap_err();
    assert!(
        matches!(err, TransferError::LostArticles { lost: 1 }),
        "{err:?}"
    );
    assert!(err.is_retryable());
    assert_eq!(m.article_count() as u64, total - 1);

    // The retry re-reads the source but posts only the lost article.
    let posts_before = m.state.posts_received.load(Ordering::SeqCst);
    let out = run(&e, &origin, "lost.mkv", size).await.unwrap();
    assert_eq!(
        m.state.posts_received.load(Ordering::SeqCst),
        posts_before + 1
    );
    assert_eq!(m.article_count() as u64, total);
    let report = out.verification.expect("checked");
    assert_eq!(
        (report.checked, report.lost, report.not_propagated),
        (total, 0, 0)
    );
    for id in ids(&out) {
        assert!(m.article(&id).is_some());
    }
    assert_eq!(
        out.files[0].record.sha256.as_deref(),
        Some(synthetic::sha256_hex(5, size).as_str())
    );
}

#[tokio::test]
async fn a_lost_par2_volume_article_is_regenerated_and_reposted() {
    let origin = HttpOrigin::start().await;
    let size = 900_000;
    origin.add("p.mkv", FileSpec::new(size, 8));
    // Count the POSTs of the job (data + PAR2) on a scratch server.
    let scratch = MockNntp::start(MockNntpConfig::default()).await;
    let e = engine(
        &[(&scratch, 1)],
        CheckpointStore::open_in_memory().unwrap(),
        true,
    );
    let posts = run(&e, &origin, "p.mkv", size)
        .await
        .unwrap()
        .nzb
        .files
        .iter()
        .map(|f| f.segments.len())
        .sum::<usize>();

    // With one poster, the last POST is a PAR2 volume article: lose it.
    let m = MockNntp::start(MockNntpConfig::default()).await;
    {
        let mut f = m.state.faults.lock().unwrap();
        f.extend(std::iter::repeat_n(None, posts - 1));
        f.push_back(Some(Fault::AcceptButLose));
    }
    let e = engine(&[(&m, 1)], CheckpointStore::open_in_memory().unwrap(), true)
        .with_verifier(Some(target(&m, false)));
    let err = run(&e, &origin, "p.mkv", size).await.unwrap_err();
    assert!(
        matches!(err, TransferError::LostArticles { lost: 1 }),
        "{err:?}"
    );
    let before = m.state.posts_received.load(Ordering::SeqCst);
    let out = run(&e, &origin, "p.mkv", size).await.unwrap();
    assert_eq!(m.state.posts_received.load(Ordering::SeqCst), before + 1);
    assert_eq!(m.article_count(), posts);
    assert_eq!(out.verification.unwrap().lost, 0);
    for id in ids(&out) {
        assert!(m.article(&id).is_some());
    }
}

#[tokio::test]
async fn articles_not_yet_on_the_download_server_are_only_reported() {
    let origin = HttpOrigin::start().await;
    let upload = MockNntp::start(MockNntpConfig::default()).await;
    // A different backbone the articles have not reached yet.
    let download = MockNntp::start(MockNntpConfig::default()).await;
    let size: u64 = 600_000;
    origin.add("n.mkv", FileSpec::new(size, 2));
    let e = engine(
        &[(&upload, 2)],
        CheckpointStore::open_in_memory().unwrap(),
        false,
    )
    .with_verifier(Some(target(&download, true)));
    let out = run(&e, &origin, "n.mkv", size).await.unwrap();
    let total = size.div_ceil(SEG);
    let report = out.verification.unwrap();
    assert_eq!(
        (report.checked, report.not_propagated, report.lost),
        (total, total, 0)
    );
    assert!(report.cross_server);
    assert_eq!(
        upload.state.posts_received.load(Ordering::SeqCst),
        total,
        "nothing reposted"
    );
}

#[tokio::test]
async fn an_unreachable_download_account_never_fails_the_job() {
    let origin = HttpOrigin::start().await;
    let m = MockNntp::start(MockNntpConfig::default()).await;
    let size = 300_000;
    origin.add("u.mkv", FileSpec::new(size, 4));
    let mut bad = target(&m, true);
    bad.nntp = NntpConfig::new("127.0.0.1", 1, false);
    bad.nntp.connect_timeout_secs = 1;
    let e = engine(
        &[(&m, 2)],
        CheckpointStore::open_in_memory().unwrap(),
        false,
    )
    .with_verifier(Some(bad));
    let out = run(&e, &origin, "u.mkv", size).await.unwrap();
    assert!(out.verification.is_none());
}

/// Cost of the check on a large job (pipelined STAT against the mock): the
/// background check must add almost nothing once posting ends.
#[tokio::test]
async fn background_check_adds_little_wall_time() {
    let origin = HttpOrigin::start().await;
    let upload = MockNntp::start(MockNntpConfig::default()).await;
    let size = 40 * SEG * 50; // 2 000 segments
    origin.add("big.mkv", FileSpec::new(size, 6));
    let e = engine(
        &[(&upload, 4)],
        CheckpointStore::open_in_memory().unwrap(),
        false,
    )
    .with_verifier(Some(VerifyTarget {
        background: true,
        ..target(&upload, false)
    }));
    let started = std::time::Instant::now();
    let out = run(&e, &origin, "big.mkv", size).await.unwrap();
    let total_ms = started.elapsed().as_millis() as u64;
    let report = out.verification.unwrap();
    assert_eq!(report.checked, 2_000);
    eprintln!(
        "job {total_ms} ms, waited for the check {} ms ({:.1} %)",
        report.waited_ms,
        report.waited_ms as f64 * 100.0 / total_ms.max(1) as f64
    );
    assert!(
        report.waited_ms * 5 < total_ms,
        "the check must not dominate the job"
    );
}
