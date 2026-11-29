use reborn_core::{ByteSize, Secret};
use reborn_nzb::Nzb;
use reborn_providers::net_guard::NetPolicy;
use reborn_testkit::alldebrid_mock::{AllDebridMock, MOCK_API_KEY, MockLink};
use reborn_testkit::http_origin::{FileSpec, HttpOrigin};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig};
use reborn_testkit::synthetic;
use reborn_transfer::{NamingMode, TransferControl};
use reborn_worker::runner::Overrides;
use reborn_worker::schedule::Availability;
use reborn_worker::secrets::{MemorySecretStore, SecretStore, names};
use reborn_worker::*;
use std::sync::Arc;
use std::time::Duration;

struct Env {
    _dir: tempfile::TempDir,
    ad: AllDebridMock,
    origin: HttpOrigin,
    nntp: MockNntp,
    ctx: WorkerContext,
}

async fn env(naming: NamingMode, schedule: schedule::SchedulePolicy) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let ad = AllDebridMock::start().await;
    let origin = HttpOrigin::start().await;
    let nntp = MockNntp::start(MockNntpConfig::default()).await;
    let mut cfg = WorkerConfig::default();
    cfg.usenet_profiles.push(UsenetProfile {
        name: "main".into(),
        host: "127.0.0.1".into(),
        port: nntp.addr.port(),
        tls: false,
        username: Some("user".into()),
        max_connections: 3,
        newsgroups: vec!["alt.binaries.test".into()],
        segment_size: ByteSize(100_000),
        ca_pem: None,
        poster: "t <t@reborn.invalid>".into(),
        message_id_domain: "reborn.invalid".into(),
    });
    cfg.active_usenet_profile = Some("main".into());
    cfg.naming = naming;
    cfg.schedule = schedule;
    cfg.limits.buffer_budget = ByteSize(4 * 1024 * 1024);
    let secrets = Arc::new(MemorySecretStore::default());
    secrets
        .set(names::ALLDEBRID_API_KEY, &Secret::new(MOCK_API_KEY))
        .unwrap();
    secrets
        .set(&names::usenet_password("main"), &Secret::new("pass"))
        .unwrap();
    let mut ctx = WorkerContext::open(Paths::under(dir.path()), cfg, secrets).unwrap();
    ctx.overrides = Overrides {
        alldebrid_base_url: Some(ad.base_url()),
        policy: NetPolicy::LOCAL_TESTING,
        retry_base: Duration::from_millis(10),
        schedule_tick: Duration::from_millis(50),
    };
    Env {
        _dir: dir,
        ad,
        origin,
        nntp,
        ctx,
    }
}

#[tokio::test]
async fn link_to_nzb_on_disk() {
    let e = env(NamingMode::Random, Default::default()).await;
    let url = e.origin.add("f", FileSpec::new(777_777, 3));
    e.ad.add_link(
        "https://hoster.example/abc",
        MockLink {
            filename: "Holiday.mp4".into(),
            size: 777_777,
            download_urls: vec![url],
            delayed_polls: 0,
            error: None,
        },
    );
    assert!(runner::check_alldebrid(&e.ctx).await.unwrap().is_premium);
    let chk = runner::check_usenet(&e.ctx).await.unwrap();
    assert_eq!(chk.posting_allowed, Some(true));

    let r = e
        .ctx
        .run_link(
            "https://hoster.example/abc",
            &TransferControl::new(),
            None,
            3,
        )
        .await
        .unwrap();
    let xml = std::fs::read_to_string(&r.nzb_path).unwrap();
    assert!(!xml.contains("Holiday"));
    let manifest = std::fs::read_to_string(&r.manifest_path).unwrap();
    assert!(manifest.contains("Holiday.mp4"));
    let nzb = Nzb::parse(xml.as_bytes()).unwrap();
    let nntp = e.ctx.nntp_config(e.ctx.profile().unwrap()).unwrap();
    let d = reborn_transfer::verify::download_file(&nntp, &nzb.files[0], None)
        .await
        .unwrap();
    assert_eq!(d.sha256, synthetic::sha256_hex(3, 777_777));
    // usage was accounted and persisted
    let usage = std::fs::read_to_string(e.ctx.paths.counters_file()).unwrap();
    assert!(usage.contains("uploaded_today"));
    // second run of the same link is idempotent (same job, no new posts)
    let posts = e.nntp.article_count();
    let r2 = e
        .ctx
        .run_link(
            "https://hoster.example/abc",
            &TransferControl::new(),
            None,
            3,
        )
        .await
        .unwrap();
    assert_eq!(r2.job_id, r.job_id);
    assert_eq!(e.nntp.article_count(), posts);
}

#[tokio::test]
async fn quota_pauses_transfer_until_reset() {
    let policy = schedule::SchedulePolicy {
        daily_download_limit: Some(ByteSize(300_000)),
        ..Default::default()
    };
    let e = env(NamingMode::Original, policy).await;
    let mut spec = FileSpec::new(1_000_000, 4);
    spec.throttle_bps = 2_000_000;
    let url = e.origin.add("q", spec);
    e.ad.add_link(
        "https://hoster.example/q",
        MockLink {
            filename: "q.bin".into(),
            size: 1_000_000,
            download_urls: vec![url],
            delayed_polls: 0,
            error: None,
        },
    );
    let ctx = Arc::new(e.ctx);
    let c2 = Arc::clone(&ctx);
    let ctl = TransferControl::new();
    let ctl2 = ctl.clone();
    let h = tokio::spawn(async move {
        c2.run_link("https://hoster.example/q", &ctl2, None, 3)
            .await
    });
    // wait until the quota pauses the transfer
    let mut paused = false;
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if ctl.is_paused() {
            paused = true;
            break;
        }
    }
    assert!(paused, "quota must pause the transfer");
    assert!(matches!(
        ctx.availability().await,
        Availability::QuotaReached { .. }
    ));
    // simulate the new day: reset counters → supervisor resumes
    ctx.scheduler.lock().await.counters.day = None;
    ctx.scheduler.lock().await.policy.daily_download_limit = None;
    let r = tokio::time::timeout(Duration::from_secs(20), h)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        r.outcome.files[0].record.sha256.as_deref(),
        Some(synthetic::sha256_hex(4, 1_000_000).as_str())
    );
    drop(e.nntp);
}

#[tokio::test]
async fn missing_configuration_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = WorkerContext::open(
        Paths::under(dir.path()),
        WorkerConfig::default(),
        Arc::new(MemorySecretStore::default()),
    )
    .unwrap();
    assert!(matches!(
        ctx.alldebrid(),
        Err(WorkerError::NotConfigured(_))
    ));
    assert!(matches!(ctx.profile(), Err(WorkerError::NotConfigured(_))));
}

#[tokio::test]
async fn bad_alldebrid_key_stops_worker() {
    let e = env(NamingMode::Original, Default::default()).await;
    e.ctx
        .secrets
        .set(names::ALLDEBRID_API_KEY, &Secret::new("bad"))
        .unwrap();
    let err = e
        .ctx
        .run_link("https://hoster.example/x", &TransferControl::new(), None, 3)
        .await
        .unwrap_err();
    assert!(err.is_account_problem(), "{err:?}");
}
