use reborn_core::{ByteSize, Secret};
use reborn_nzb::Nzb;
use reborn_providers::net_guard::NetPolicy;
use reborn_testkit::alldebrid_mock::{AllDebridMock, MOCK_API_KEY, MockLink};
use reborn_testkit::http_origin::{FileSpec, HttpOrigin};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig};
use reborn_testkit::synthetic;
use reborn_transfer::TransferControl;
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

async fn env(schedule: schedule::SchedulePolicy) -> Env {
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
        usage_percent: 100,
        newsgroups: vec!["alt.binaries.test".into()],
        segment_size: ByteSize(100_000),
        ca_pem: None,
        role: None,
    });
    cfg.active_usenet_profile = Some("main".into());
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
        ..Default::default()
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
    let e = env(Default::default()).await;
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
    let e = env(policy).await;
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
    let e = env(Default::default()).await;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_transfer_at_a_time_by_default() {
    let e = env(Default::default()).await;
    assert_eq!(e.ctx.config.limits.max_concurrent_jobs, 1);
    for (i, link) in ["https://hoster.example/s1", "https://hoster.example/s2"]
        .iter()
        .enumerate()
    {
        let mut spec = FileSpec::new(800_000, 50 + i as u64);
        spec.throttle_bps = 1_000_000;
        let url = e.origin.add(&format!("s{i}"), spec);
        e.ad.add_link(
            link,
            MockLink {
                filename: format!("s{i}.bin"),
                size: 800_000,
                download_urls: vec![url],
                delayed_polls: 0,
                error: None,
            },
        );
    }
    let ctx = Arc::new(e.ctx);
    let (o1, o2) = (
        Arc::new(runner::RunObserver::default()),
        Arc::new(runner::RunObserver::default()),
    );
    let (c1, c2) = (Arc::clone(&ctx), Arc::clone(&ctx));
    let (p1, p2) = (Arc::clone(&o1), Arc::clone(&o2));
    let h1 = tokio::spawn(async move {
        c1.run_link(
            "https://hoster.example/s1",
            &TransferControl::new(),
            Some(p1),
            3,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let h2 = tokio::spawn(async move {
        c2.run_link(
            "https://hoster.example/s2",
            &TransferControl::new(),
            Some(p2),
            3,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        o2.queued.load(std::sync::atomic::Ordering::Relaxed),
        "second transfer waits for a free slot"
    );
    assert_eq!(o2.totals().bytes_downloaded, 0);
    h1.await.unwrap().unwrap();
    h2.await.unwrap().unwrap();
    assert!(!o2.queued.load(std::sync::atomic::Ordering::Relaxed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changed_source_is_restarted_once_with_fresh_ids() {
    let e = env(Default::default()).await;
    let size = 1_500_000;
    let mut spec = FileSpec::new(size, 61);
    spec.throttle_bps = 1_000_000;
    spec.etag = None;
    let url = e.origin.add("ch", spec);
    e.ad.add_link(
        "https://hoster.example/ch",
        MockLink {
            filename: "ch.bin".into(),
            size,
            download_urls: vec![url],
            delayed_polls: 0,
            error: None,
        },
    );
    let ctx = Arc::new(e.ctx);
    let ctl = TransferControl::new();
    let obs = Arc::new(runner::RunObserver::default());
    let (c2, ctl2, o2) = (Arc::clone(&ctx), ctl.clone(), Arc::clone(&obs));
    let h = tokio::spawn(async move {
        c2.run_link("https://hoster.example/ch", &ctl2, Some(o2), 1)
            .await
    });
    while obs.totals().segments_confirmed < 4 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ctl.cancel();
    assert!(h.await.unwrap().is_err());
    // same size, different content on the server
    e.origin.update("ch", |s| {
        s.seed = 62;
        s.throttle_bps = 0;
    });
    let r = ctx
        .run_link(
            "https://hoster.example/ch",
            &TransferControl::new(),
            None,
            3,
        )
        .await
        .unwrap();
    assert_eq!(
        r.outcome.files[0].record.sha256.as_deref(),
        Some(synthetic::sha256_hex(62, size).as_str())
    );
    assert_eq!(r.outcome.files[0].record.resets, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wrong_announced_size_uses_the_server_size() {
    // AllDebrid metadata says 42 bytes; the download server has the real file.
    let e = env(Default::default()).await;
    let size = 650_000;
    let url = e.origin.add("ws", FileSpec::new(size, 71));
    e.ad.add_link(
        "https://hoster.example/ws",
        MockLink {
            filename: "ws.bin".into(),
            size: 42,
            download_urls: vec![url],
            delayed_polls: 0,
            error: None,
        },
    );
    let obs = Arc::new(runner::RunObserver::default());
    let r = e
        .ctx
        .run_link(
            "https://hoster.example/ws",
            &TransferControl::new(),
            Some(Arc::clone(&obs)),
            3,
        )
        .await
        .unwrap();
    let rec = &r.outcome.files[0].record;
    assert_eq!(rec.size, size);
    assert_eq!(
        rec.sha256.as_deref(),
        Some(synthetic::sha256_hex(71, size).as_str())
    );
    // every NNTP connection was closed and counted back down
    assert_eq!(obs.totals().connections_open, 0);
    // the coordinator is told the corrected size
    assert_eq!(
        obs.files.lock().unwrap().clone(),
        vec![("ws.bin".to_string(), Some(size))]
    );
    // the posted file is downloadable and intact
    let xml = std::fs::read_to_string(&r.nzb_path).unwrap();
    let nzb = Nzb::parse(xml.as_bytes()).unwrap();
    let nntp = e.ctx.nntp_config(e.ctx.profile().unwrap()).unwrap();
    let d = reborn_transfer::verify::download_file(&nntp, &nzb.files[0], None)
        .await
        .unwrap();
    assert_eq!(d.sha256, synthetic::sha256_hex(71, size));
}

/// Worker with an upload-only account and, optionally, a separate
/// download-only account on another server.
async fn env_roles(with_download: bool) -> (Env, Option<MockNntp>) {
    let mut e = env(Default::default()).await;
    let check = if with_download {
        Some(MockNntp::start(MockNntpConfig::default()).await)
    } else {
        None
    };
    let mut cfg = e.ctx.config.clone();
    cfg.usenet_profiles[0].role = Some(config::UsenetRole::Upload);
    if let Some(m) = &check {
        cfg.usenet_profiles.push(UsenetProfile {
            name: "check".into(),
            host: "127.0.0.1".into(),
            port: m.addr.port(),
            tls: false,
            username: Some("user".into()),
            max_connections: 4,
            usage_percent: 100,
            newsgroups: vec![],
            segment_size: ByteSize(100_000),
            ca_pem: None,
            role: Some(config::UsenetRole::Download),
        });
        e.ctx
            .secrets
            .set(&names::usenet_password("check"), &Secret::new("pass"))
            .unwrap();
    }
    cfg.validate().unwrap();
    let overrides = e.ctx.overrides.clone();
    let paths = e.ctx.paths.clone();
    e.ctx = WorkerContext::open(paths, cfg, Arc::clone(&e.ctx.secrets)).unwrap();
    e.ctx.overrides = Overrides {
        verify_grace: Some(vec![Duration::from_millis(10)]),
        verify_min_age: Some(Duration::ZERO),
        ..overrides
    };
    (e, check)
}

fn add_link(e: &Env, link: &str, size: u64, seed: u64) {
    let url = e
        .origin
        .add(link.rsplit('/').next().unwrap(), FileSpec::new(size, seed));
    e.ad.add_link(
        link,
        MockLink {
            filename: "Clip.mkv".into(),
            size,
            download_urls: vec![url],
            delayed_polls: 0,
            error: None,
        },
    );
}

#[tokio::test]
async fn a_separate_download_account_checks_uploads_in_the_background() {
    let (e, check) = env_roles(true).await;
    let check = check.unwrap();
    add_link(&e, "https://hoster.example/roles", 650_000, 12);
    let r = e
        .ctx
        .run_link(
            "https://hoster.example/roles",
            &TransferControl::new(),
            None,
            3,
        )
        .await
        .unwrap();
    let v = r
        .outcome
        .verification
        .expect("checked on the download account");
    let total: u64 = r
        .outcome
        .nzb
        .files
        .iter()
        .map(|f| f.segments.len() as u64)
        .sum();
    // The check server is another "backbone" the articles have not reached:
    // they are found on the upload server, so nothing is reposted.
    assert_eq!((v.checked, v.not_propagated, v.lost), (total, total, 0));
    assert!(v.cross_server);
    assert_eq!(check.article_count(), 0, "download accounts never post");
    assert_eq!(e.nntp.article_count() as u64, total);
}

#[tokio::test]
async fn without_a_download_account_there_is_no_check() {
    let (e, _) = env_roles(false).await;
    add_link(&e, "https://hoster.example/nocheck", 300_000, 13);
    let r = e
        .ctx
        .run_link(
            "https://hoster.example/nocheck",
            &TransferControl::new(),
            None,
            3,
        )
        .await
        .unwrap();
    assert!(r.outcome.verification.is_none());
}
