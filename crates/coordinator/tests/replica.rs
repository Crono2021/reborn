//! End-to-end tests and 50k-segment efficiency benchmark for optional NZB
//! replica verification against `reborn_testkit::MockNntp`.
//!
//! Covers:
//! * Complete NZB -> `verified` across single and multiple accounts.
//! * Missing segments -> `incomplete` -> incremental retries at 10 m, 30 m,
//!   2 h, 6 h -> 24 h cutoff -> `unavailable` + audit event + job requeue
//!   (clock-driven, no real waiting).
//! * Corrupt body (yEnc CRC32 mismatch and offset mismatch) -> `corrupt`.
//! * Weekly maintenance (32 random STATs) -> DMCA loss -> `unavailable` +
//!   requeue, respecting the hourly maintenance cap.
//! * Worker `UploadVerification` persistence and 30 s fast-path when
//!   `cross_server = true && not_propagated == 0`.
//! * Backfill on first account save, `check-now`, admin API CSRF, max 5
//!   accounts, write-only passwords (never leaked), and public Newznab gating.
//! * 50,000-segment mock benchmark verifying pipelined STAT speed and tiny
//!   BODY sample (`<= 16`).

use reborn_coordinator::media::{Kind, MediaMeta};
use reborn_coordinator::replica::{MaintenanceBudget, ReplicaConfig, run_due_all};
use reborn_coordinator::store::{QueueSettings, ReplicaAccountInput, Store};
use reborn_coordinator::{api, serve};
use reborn_nzb::{Nzb, NzbFile, Segment};
use reborn_protocol::{CompleteRequest, CompletedFile, UploadVerification};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig, StoredArticle};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const ADMIN_PW: &str = "correct horse battery staple";
const ACCOUNT_SECRET_A: &str = "super-secret-nntp-pass-alpha";
const ACCOUNT_SECRET_B: &str = "super-secret-nntp-pass-bravo";

/// Encodes one valid yEnc multipart segment and returns `(body, decoded_len)`.
fn encode_segment(
    file_name: &str,
    part: u32,
    total: u32,
    file_size: u64,
    offset: u64,
    data: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    let hdr = reborn_yenc::PartHeader {
        name: file_name,
        part,
        total,
        file_size,
        offset,
        file_crc32: None,
        line_len: 128,
    };
    reborn_yenc::encode_part(data, &hdr, &mut out).unwrap();
    out
}

/// Inserts a valid multipart file into `mock` (skipping any 1-based part in
/// `omit_parts`) and returns its `NzbFile`.
fn populate_file(
    mock: &MockNntp,
    prefix: &str,
    file_name: &str,
    parts: u32,
    part_len: usize,
    omit_parts: &[u32],
) -> NzbFile {
    let file_size = (parts as u64) * (part_len as u64);
    let mut segments = Vec::with_capacity(parts as usize);
    let mut arts = mock.state.articles.lock().unwrap();
    for p in 1..=parts {
        let msg_id = format!("{prefix}-p{p}@mock.invalid");
        let offset = u64::from(p - 1) * (part_len as u64);
        let payload: Vec<u8> = (0..part_len)
            .map(|i| ((p as usize * 31 + i) & 0xff) as u8)
            .collect();
        let body = encode_segment(file_name, p, parts, file_size, offset, &payload);
        let bytes = body.len() as u64;
        if !omit_parts.contains(&p) {
            arts.insert(
                msg_id.clone(),
                StoredArticle {
                    headers: format!(
                        "From: poster@mock.invalid\r\nNewsgroups: alt.binaries.test\r\nSubject: \"{file_name}\" yEnc ({p}/{parts})\r\nMessage-ID: <{msg_id}>"
                    ),
                    body: Some(body),
                    part_crc32: None,
                    part_offset: Some(offset),
                    part_len: Some(part_len as u64),
                },
            );
        }
        segments.push(Segment {
            number: p,
            bytes,
            message_id: msg_id,
        });
    }
    NzbFile {
        poster: "poster@mock.invalid".into(),
        date: 1_700_000_000,
        subject: format!("\"{file_name}\" yEnc (1/{parts})"),
        groups: vec!["alt.binaries.test".into()],
        segments,
    }
}

fn nzb_xml_for(files: Vec<NzbFile>) -> String {
    Nzb {
        meta: vec![],
        files,
    }
    .to_xml()
    .unwrap()
}

/// Completes a job on `store` and returns `(job_id, nzb_id)`.
#[allow(clippy::too_many_arguments)]
fn complete_job(
    store: &Store,
    nzb_dir: &std::path::Path,
    worker_id: &str,
    link: &str,
    file_name: &str,
    size: u64,
    xml: String,
    meta: Option<MediaMeta>,
    verification: Option<UploadVerification>,
    now: i64,
) -> (String, String) {
    if let Some(m) = meta {
        let line = match m.kind {
            Kind::Movie => format!("{},{link},0,{},\"{}\"", m.tmdb_id, m.quality, m.audio),
            Kind::Series => format!(
                "{},{},{},{link},0,{},\"{}\"",
                m.tmdb_id,
                m.season.unwrap_or(1),
                m.episode.unwrap_or(1),
                m.quality,
                m.audio
            ),
        };
        let rep = store.import_typed(&line, m.kind, now).unwrap();
        assert_eq!(rep.added, 1, "import failed: {rep:?}");
    } else {
        let rep = store.import_links(link, 0, now).unwrap();
        assert_eq!(rep.added, 1);
    }
    let claimed = store.claim(worker_id, now).unwrap().expect("job claimed");
    let a = claimed.assignment;
    let req = CompleteRequest {
        assignment_id: a.assignment_id,
        lease_token: a.lease_token,
        nzb_xml: xml,
        files: vec![CompletedFile {
            original_name: file_name.into(),
            publish_name: file_name.into(),
            size,
            sha256: "a".repeat(64),
            original_path: vec![],
            media_info: None,
        }],
        source_id: None,
        bytes_downloaded: size,
        bytes_uploaded: size,
        verification,
    };
    let nzb_id = store.complete(worker_id, &req, nzb_dir, now).unwrap();
    (a.job_id, nzb_id)
}

fn register_worker(store: &Store, now: i64) -> String {
    let tok = store.create_enrollment_token("w1", 3600, now).unwrap();
    store
        .register_worker(&tok, "worker-1", "linux", "0.1.12", now)
        .unwrap()
        .0
}

struct AdminClient {
    base: String,
    http: reqwest::Client,
    cookie: String,
    csrf: String,
    state: api::Shared,
    _dir: tempfile::TempDir,
    _task: tokio::task::JoinHandle<()>,
}

impl AdminClient {
    async fn start() -> Self {
        reborn_core::tls::install_default_provider();
        let dir = tempfile::tempdir().unwrap();
        let nzb_dir = dir.path().join("nzb");
        let st = Store::open(&dir.path().join("coord.db"), QueueSettings::default()).unwrap();
        let salt = [9u8; 16];
        let state = api::state(
            st,
            api::AppConfig {
                nzb_dir,
                admin_password_hash: api::hash_password(&salt, ADMIN_PW),
                admin_salt: salt,
                secure_cookies: false,
                trust_proxy: false,
                offline_after_secs: 300,
                recommended: Default::default(),
                telegram: Default::default(),
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let st_srv = Arc::clone(&state);
        let task = tokio::spawn(async move {
            let _ = serve(listener, st_srv).await;
        });
        let http = reqwest::Client::new();
        let r = http
            .post(format!("{base}/api/v1/admin/login"))
            .json(&json!({ "password": ADMIN_PW }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let cookie = r
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|s| s.split(';').next().map(String::from))
            .unwrap();
        let body: Value = r.json().await.unwrap();
        let csrf = body["csrf"].as_str().unwrap().to_string();
        Self {
            base,
            http,
            cookie,
            csrf,
            state,
            _dir: dir,
            _task: task,
        }
    }

    async fn get_admin(&self, path: &str) -> Value {
        let r = self
            .http
            .get(format!("{}/api/v1/admin{path}", self.base))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "GET {path}");
        let text = r.text().await.unwrap();
        assert!(
            !text.contains(ACCOUNT_SECRET_A) && !text.contains(ACCOUNT_SECRET_B),
            "password leaked in GET {path}: {text}"
        );
        serde_json::from_str(&text).unwrap()
    }

    async fn post_admin(&self, path: &str, body: Value) -> reqwest::Response {
        self.http
            .post(format!("{}/api/v1/admin{path}", self.base))
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn delete_admin(&self, path: &str) -> reqwest::Response {
        self.http
            .delete(format!("{}/api/v1/admin{path}", self.base))
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf)
            .send()
            .await
            .unwrap()
    }

    async fn newznab(&self, query: &str) -> (u16, String) {
        let r = self
            .http
            .get(format!("{}/api?{query}", self.base))
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
    }
}

#[tokio::test]
async fn complete_nzb_verifies_across_all_accounts_and_gates_newznab() {
    let srv = AdminClient::start().await;
    let mock_a = MockNntp::start(MockNntpConfig {
        credentials: Some(("user-a".into(), ACCOUNT_SECRET_A.into())),
        ..Default::default()
    })
    .await;
    let mock_b = MockNntp::start(MockNntpConfig {
        credentials: Some(("user-b".into(), ACCOUNT_SECRET_B.into())),
        ..Default::default()
    })
    .await;

    let t0 = api::now();
    let worker = register_worker(&srv.state.store, t0);
    // Mock A has all 12 segments; Mock B is initially missing segments 5 and 11.
    let file_a = populate_file(&mock_a, "m1", "Matrix.1999.mkv", 12, 256, &[]);
    let _file_b = populate_file(&mock_b, "m1", "Matrix.1999.mkv", 12, 256, &[5, 11]);
    let xml = nzb_xml_for(vec![file_a]);
    let (_job_id, nzb_id) = complete_job(
        &srv.state.store,
        &srv.state.cfg.nzb_dir,
        &worker,
        "https://hoster.example/matrix1",
        "Matrix.1999.mkv",
        12 * 256,
        xml,
        Some(MediaMeta {
            kind: Kind::Movie,
            tmdb_id: 603,
            season: None,
            episode: None,
            quality: "1080p".into(),
            audio: "esp,eng".into(),
        }),
        None,
        t0,
    );

    // 0 replica accounts configured: Newznab exposes `complete` NZB as before.
    let (code, rss) = srv.newznab("t=movie&tmdbid=603").await;
    assert_eq!(code, 200);
    assert_eq!(rss.matches("<item>").count(), 1);
    let (get_code, nzb_dl) = srv.newznab(&format!("t=get&id={nzb_id}")).await;
    assert_eq!(get_code, 200);
    assert!(nzb_dl.contains("<nzb"));

    // CSRF must be enforced on replica account mutations.
    let no_csrf = srv
        .http
        .post(format!("{}/api/v1/admin/replica-accounts", srv.base))
        .header("cookie", &srv.cookie)
        .json(&json!({
            "label": "Omicron-A",
            "host": "127.0.0.1",
            "port": mock_a.addr.port(),
            "tls": false,
            "username": "user-a",
            "password": ACCOUNT_SECRET_A,
            "connections": 4
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), 403);

    // Save Account A -> backfills the existing `complete` NZB.
    let r = srv
        .post_admin(
            "/replica-accounts",
            json!({
                "label": "Omicron-A",
                "host": "127.0.0.1",
                "port": mock_a.addr.port(),
                "tls": false,
                "username": "user-a",
                "password": ACCOUNT_SECRET_A,
                "connections": 4
            }),
        )
        .await;
    assert_eq!(r.status(), 200);
    let body_text = r.text().await.unwrap();
    assert!(!body_text.contains(ACCOUNT_SECRET_A), "password leaked!");
    let body: Value = serde_json::from_str(&body_text).unwrap();
    assert_eq!(body["backfilled"], 1);
    assert_eq!(body["account"]["password_set"], true);

    // Test connection with saved password (password omitted in payload).
    let test_res = srv
        .post_admin(
            "/replica-accounts/test",
            json!({
                "label": "Omicron-A",
                "host": "127.0.0.1",
                "port": mock_a.addr.port(),
                "tls": false,
                "username": "user-a"
            }),
        )
        .await;
    assert_eq!(test_res.status(), 200);
    let tj: Value = test_res.json().await.unwrap();
    assert_eq!(tj["connected"], true);
    assert_eq!(tj["authenticated"], true);
    assert_eq!(tj["stat_ok"], true);

    // Update Account A with empty password -> must preserve saved password.
    let upd = srv
        .post_admin(
            "/replica-accounts",
            json!({
                "original_label": "Omicron-A",
                "label": "Omicron-A",
                "host": "127.0.0.1",
                "port": mock_a.addr.port(),
                "tls": false,
                "username": "user-a",
                "password": "",
                "connections": 6
            }),
        )
        .await;
    assert_eq!(upd.status(), 200);
    // Test again without password -> still authenticates!
    let test_res2 = srv
        .post_admin(
            "/replica-accounts/test",
            json!({
                "label": "Omicron-A",
                "host": "127.0.0.1",
                "port": mock_a.addr.port(),
                "tls": false,
                "username": "user-a"
            }),
        )
        .await;
    assert_eq!(test_res2.status(), 200);

    // Save Account B as well (2 accounts configured).
    let r = srv
        .post_admin(
            "/replica-accounts",
            json!({
                "label": "Omicron-B",
                "host": "127.0.0.1",
                "port": mock_b.addr.port(),
                "tls": false,
                "username": "user-b",
                "password": ACCOUNT_SECRET_B,
                "connections": 4
            }),
        )
        .await;
    assert_eq!(r.status(), 200);

    // List accounts: passwords must NEVER be returned.
    let listed = srv.get_admin("/replica-accounts").await;
    assert_eq!(listed["accounts"].as_array().unwrap().len(), 2);
    assert!(listed["accounts"][0].get("password").is_none());

    // Now accounts are configured, and NZB is still `complete` (not `verified`):
    // Newznab must hide it from search AND `t=get`!
    let (_, rss_hidden) = srv.newznab("t=movie&tmdbid=603").await;
    assert_eq!(rss_hidden.matches("<item>").count(), 0);
    let (_, get_hidden) = srv.newznab(&format!("t=get&id={nzb_id}")).await;
    assert!(get_hidden.contains("code=\"300\""), "{get_hidden}");

    // Run due replica checks: A -> ok, B -> incomplete (10 of 12).
    let cfg = ReplicaConfig::default();
    let budget = Arc::new(Mutex::new(MaintenanceBudget::new()));
    let n = run_due_all(
        &srv.state.store,
        &srv.state.cfg.nzb_dir,
        &cfg,
        t0 + 10_000,
        &budget,
    )
    .await
    .unwrap();
    assert_eq!(n, 2);

    // Still NOT verified because Account B is incomplete!
    let (_, rss_still_hidden) = srv.newznab("t=movie&tmdbid=603").await;
    assert_eq!(rss_still_hidden.matches("<item>").count(), 0);

    let cat = srv.get_admin("/catalog").await;
    let rep = &cat["files"][0]["replica"];
    assert_eq!(rep["status"], "incomplete");
    assert_eq!(rep["segments_present"], 10);
    assert_eq!(rep["segments_total"], 12);

    // Now the missing 2 segments propagate to Account B.
    {
        let arts_a = mock_a.state.articles.lock().unwrap();
        let mut arts_b = mock_b.state.articles.lock().unwrap();
        for p in [5, 11] {
            let id = format!("m1-p{p}@mock.invalid");
            arts_b.insert(id.clone(), arts_a.get(&id).unwrap().clone());
        }
    }

    // Advance clock by 10 min: Account B retries only the 2 missing segments + BODY sample -> ok!
    let n2 = run_due_all(
        &srv.state.store,
        &srv.state.cfg.nzb_dir,
        &cfg,
        t0 + 10_000 + 600,
        &budget,
    )
    .await
    .unwrap();
    assert_eq!(n2, 1);

    // Both accounts are ok -> nzbs.state == 'verified' -> Newznab serves it!
    let (_, rss_ok) = srv.newznab("t=movie&tmdbid=603").await;
    assert_eq!(rss_ok.matches("<item>").count(), 1);
    let (get_ok_code, nzb_dl2) = srv.newznab(&format!("t=get&id={nzb_id}")).await;
    assert_eq!(get_ok_code, 200);
    assert!(nzb_dl2.contains("<nzb"));

    // Dashboard `/home` shows replica counters and average check time.
    let home = srv.get_admin("/home").await;
    assert_eq!(home["replica"]["accounts_configured"], 2);
    assert_eq!(home["replica"]["verified"], 1);
    assert_eq!(home["replica"]["pending"], 0);
    assert_eq!(home["replica"]["incomplete"], 0);
    assert_eq!(home["replica"]["unavailable"], 0);
    assert!(home["replica"]["avg_check_ms"].is_i64());

    // Admin HTTP `check-now` endpoint re-queues verification across both accounts.
    let cn = srv
        .post_admin(&format!("/nzbs/{nzb_id}/check-now"), json!({}))
        .await;
    assert_eq!(cn.status(), 200);
    let cnj: Value = cn.json().await.unwrap();
    assert_eq!(cnj["queued"], 2);

    // Delete both accounts -> max_accounts limit test + back to legacy behavior.
    for i in 3..=5 {
        let r = srv
            .post_admin(
                "/replica-accounts",
                json!({
                    "label": format!("Acc-{i}"),
                    "host": "127.0.0.1",
                    "port": mock_a.addr.port(),
                    "tls": false,
                    "connections": 2
                }),
            )
            .await;
        assert_eq!(r.status(), 200);
    }
    // 6th account must be rejected.
    let r6 = srv
        .post_admin(
            "/replica-accounts",
            json!({
                "label": "Acc-6",
                "host": "127.0.0.1",
                "port": mock_a.addr.port(),
                "tls": false,
                "connections": 2
            }),
        )
        .await;
    assert_eq!(r6.status(), 400);

    for lbl in ["Omicron-A", "Omicron-B", "Acc-3", "Acc-4", "Acc-5"] {
        let d = srv.delete_admin(&format!("/replica-accounts/{lbl}")).await;
        assert_eq!(d.status(), 204);
    }
    assert_eq!(
        srv.get_admin("/replica-accounts").await["accounts"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn missing_segments_retry_schedule_then_unavailable_and_requeue() {
    let dir = tempfile::tempdir().unwrap();
    let nzb_dir = dir.path().join("nzb");
    let store = Store::open(&dir.path().join("c.db"), QueueSettings::default()).unwrap();
    let mock = MockNntp::start(MockNntpConfig {
        credentials: Some(("u".into(), "p".into())),
        ..Default::default()
    })
    .await;

    let t0 = 2_000_000_000i64;
    store
        .save_replica_account(
            ReplicaAccountInput {
                original_label: None,
                label: "Backbone".into(),
                host: "127.0.0.1".into(),
                port: mock.addr.port(),
                tls: false,
                username: Some("u".into()),
                password: Some("p".into()),
                connections: 4,
            },
            t0,
            15,
        )
        .unwrap();

    let worker = register_worker(&store, t0);
    // 2 of 10 segments are missing (simulating lost propagation / AcceptButLose).
    let file = populate_file(&mock, "miss", "Lost.mkv", 10, 200, &[3, 8]);
    let xml = nzb_xml_for(vec![file]);
    let (job_id, nzb_id) = complete_job(
        &store,
        &nzb_dir,
        &worker,
        "https://hoster.example/lost",
        "Lost.mkv",
        2000,
        xml,
        None,
        None,
        t0,
    );

    let cfg = ReplicaConfig::default(); // first=120, retries=[600,1800,7200,21600], unavail=86400
    let budget = Arc::new(Mutex::new(MaintenanceBudget::new()));

    // Before t0 + 120: nothing due yet.
    assert_eq!(
        run_due_all(&store, &nzb_dir, &cfg, t0 + 119, &budget)
            .await
            .unwrap(),
        0
    );

    // Step through exact retry schedule:
    // 1) t0 + 120 -> incomplete, next = +600 (10 min)
    // 2) +600     -> incomplete, next = +1800 (30 min)
    // 3) +1800    -> incomplete, next = +7200 (2 h)
    // 4) +7200    -> incomplete, next = +21600 (6 h)
    // 5) +21600   -> incomplete, next = first_failed + 86400 (24 h)
    let first_check = t0 + 120;
    let checkpoints = [
        (first_check, first_check + 600),
        (first_check + 600, first_check + 600 + 1800),
        (first_check + 2400, first_check + 2400 + 7200),
        (first_check + 9600, first_check + 9600 + 21_600),
        (first_check + 31_200, first_check + 86_400),
    ];
    for (idx, (at, expected_next)) in checkpoints.into_iter().enumerate() {
        let ran = run_due_all(&store, &nzb_dir, &cfg, at, &budget)
            .await
            .unwrap();
        assert_eq!(ran, 1, "step {idx} at {at}");
        let sum = store
            .nzb_replica_summaries(std::slice::from_ref(&nzb_id))
            .unwrap();
        let s = &sum[&nzb_id];
        assert_eq!(s.nzb_state, "complete", "step {idx}");
        assert_eq!(s.status, "incomplete", "step {idx}");
        assert_eq!(s.segments_present, 8, "step {idx}");
        assert_eq!(s.segments_total, 10, "step {idx}");
        assert_eq!(
            s.accounts[0].next_check_at,
            Some(expected_next),
            "step {idx}"
        );
        assert_eq!(store.job(&job_id).unwrap().state, "completed", "step {idx}");
    }

    // 6) At 24 h (first_check + 86_400): marked `unavailable`, audited, and job requeued!
    let final_at = first_check + 86_400;
    let ran = run_due_all(&store, &nzb_dir, &cfg, final_at, &budget)
        .await
        .unwrap();
    assert_eq!(ran, 1);

    let sum = store
        .nzb_replica_summaries(std::slice::from_ref(&nzb_id))
        .unwrap();
    let s = &sum[&nzb_id];
    assert_eq!(s.nzb_state, "unavailable");
    assert_eq!(s.status, "unavailable");
    assert_eq!(s.accounts[0].status, "missing");
    assert_eq!(s.accounts[0].next_check_at, None);

    // Audit event recorded in catalog_events.
    let evs = store.catalog_events(None, 50).unwrap();
    assert!(
        evs.iter()
            .any(|e| e.nzb_id.as_deref() == Some(nzb_id.as_str())
                && e.event_type == "replica_unavailable"),
        "expected replica_unavailable catalog event: {evs:?}"
    );

    // Originating job was requeued to `pending` and can immediately be claimed!
    let job = store.job(&job_id).unwrap();
    assert_eq!(job.state, "pending");
    assert_eq!(job.attempts, 0);
    assert_eq!(job.nzb_id, None);
    let reclaimed = store.claim(&worker, final_at + 1).unwrap();
    assert_eq!(reclaimed.map(|c| c.assignment.job_id), Some(job_id));
}

#[tokio::test]
async fn corrupt_body_crc_and_offset_mismatch_marked_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let nzb_dir = dir.path().join("nzb");
    let store = Store::open(&dir.path().join("c.db"), QueueSettings::default()).unwrap();
    let mock = MockNntp::start(MockNntpConfig {
        credentials: Some(("u".into(), "p".into())),
        ..Default::default()
    })
    .await;

    let t0 = 2_100_000_000i64;
    store
        .save_replica_account(
            ReplicaAccountInput {
                original_label: None,
                label: "Ref".into(),
                host: "127.0.0.1".into(),
                port: mock.addr.port(),
                tls: false,
                username: Some("u".into()),
                password: Some("p".into()),
                connections: 4,
            },
            t0,
            15,
        )
        .unwrap();

    let worker = register_worker(&store, t0);
    let cfg = ReplicaConfig::default();
    let budget = Arc::new(Mutex::new(MaintenanceBudget::new()));

    // Case 1: flip a data byte in segment 1 (CRC32 mismatch).
    let f1 = populate_file(&mock, "crc", "CorruptCrc.mkv", 4, 256, &[]);
    {
        let mut arts = mock.state.articles.lock().unwrap();
        let art = arts.get_mut("crc-p1@mock.invalid").unwrap();
        let body = art.body.as_mut().unwrap();
        // Find the first payload line after `=ypart ...\r\n` and mutate a byte.
        let p = body.windows(7).position(|w| w == b"=ypart ").unwrap();
        let nl = body[p..].iter().position(|&b| b == b'\n').unwrap() + p + 1;
        body[nl] = body[nl].wrapping_add(1);
    }
    let (_, nzb1) = complete_job(
        &store,
        &nzb_dir,
        &worker,
        "https://hoster.example/crc",
        "CorruptCrc.mkv",
        1024,
        nzb_xml_for(vec![f1]),
        None,
        None,
        t0,
    );

    // Case 2: valid CRC32 on segment 4, but wrong yEnc offset (does not reach file_size).
    let f2 = populate_file(&mock, "off", "CorruptOff.mkv", 4, 256, &[]);
    {
        let mut arts = mock.state.articles.lock().unwrap();
        let art = arts.get_mut("off-p4@mock.invalid").unwrap();
        // Re-encode part 4 with bogus offset 500 instead of 768.
        let bad = encode_segment("CorruptOff.mkv", 4, 4, 1024, 500, &[42u8; 256]);
        art.body = Some(bad);
    }
    let (_, nzb2) = complete_job(
        &store,
        &nzb_dir,
        &worker,
        "https://hoster.example/off",
        "CorruptOff.mkv",
        1024,
        nzb_xml_for(vec![f2]),
        None,
        None,
        t0,
    );

    let ran = run_due_all(&store, &nzb_dir, &cfg, t0 + 120, &budget)
        .await
        .unwrap();
    assert_eq!(ran, 2);

    let sums = store
        .nzb_replica_summaries(&[nzb1.clone(), nzb2.clone()])
        .unwrap();
    assert_eq!(sums[&nzb1].status, "corrupt");
    assert_eq!(sums[&nzb1].nzb_state, "complete");
    assert_eq!(sums[&nzb1].accounts[0].status, "corrupt");
    assert!(
        sums[&nzb1].accounts[0]
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("CRC"),
        "{:?}",
        sums[&nzb1].accounts[0].last_error
    );

    assert_eq!(sums[&nzb2].status, "corrupt");
    assert_eq!(sums[&nzb2].nzb_state, "complete");
    assert_eq!(sums[&nzb2].accounts[0].status, "corrupt");
    assert!(
        sums[&nzb2].accounts[0]
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("ends at"),
        "{:?}",
        sums[&nzb2].accounts[0].last_error
    );

    // Fix nzb1 on server and trigger "Check now" -> recovers to `verified`!
    let _ = populate_file(&mock, "crc", "CorruptCrc.mkv", 4, 256, &[]);
    store.trigger_replica_check_now(&nzb1, t0 + 200).unwrap();
    let ran2 = run_due_all(&store, &nzb_dir, &cfg, t0 + 200, &budget)
        .await
        .unwrap();
    assert_eq!(ran2, 1);
    let sums2 = store
        .nzb_replica_summaries(std::slice::from_ref(&nzb1))
        .unwrap();
    assert_eq!(sums2[&nzb1].status, "verified");
    assert_eq!(sums2[&nzb1].nzb_state, "verified");
}

#[tokio::test]
async fn weekly_maintenance_detects_dmca_and_respects_hourly_cap() {
    let dir = tempfile::tempdir().unwrap();
    let nzb_dir = dir.path().join("nzb");
    let store = Store::open(&dir.path().join("c.db"), QueueSettings::default()).unwrap();
    let mock = MockNntp::start(MockNntpConfig {
        credentials: Some(("u".into(), "p".into())),
        ..Default::default()
    })
    .await;

    let t0 = 2_200_000_000i64;
    store
        .save_replica_account(
            ReplicaAccountInput {
                original_label: None,
                label: "Ref".into(),
                host: "127.0.0.1".into(),
                port: mock.addr.port(),
                tls: false,
                username: Some("u".into()),
                password: Some("p".into()),
                connections: 4,
            },
            t0,
            15,
        )
        .unwrap();

    let worker = register_worker(&store, t0);
    let mut jobs = Vec::new();
    for i in 0..3 {
        let f = populate_file(
            &mock,
            &format!("dmca{i}"),
            &format!("F{i}.mkv"),
            10,
            128,
            &[],
        );
        let (jid, nid) = complete_job(
            &store,
            &nzb_dir,
            &worker,
            &format!("https://hoster.example/f{i}"),
            &format!("F{i}.mkv"),
            1280,
            nzb_xml_for(vec![f]),
            None,
            None,
            t0 + i,
        );
        jobs.push((jid, nid));
    }

    let cfg = ReplicaConfig {
        maintenance_per_hour: 2,
        ..Default::default()
    };
    let budget = Arc::new(Mutex::new(MaintenanceBudget::new()));

    // Initial verification: all 3 become `verified`.
    let ran = run_due_all(&store, &nzb_dir, &cfg, t0 + 200, &budget)
        .await
        .unwrap();
    assert_eq!(ran, 3);
    for (_, nid) in &jobs {
        assert_eq!(
            store
                .nzb_replica_summaries(std::slice::from_ref(nid))
                .unwrap()[nid]
                .nzb_state,
            "verified"
        );
    }

    // Simulate DMCA takedown of all segments of NZB 0.
    for p in 1..=10 {
        mock.remove_article(&format!("dmca0-p{p}@mock.invalid"));
    }

    // Advance 7 days: hourly cap is 2, so only 2 of the 3 maintenance checks run!
    let week_later = t0 + 200 + 7 * 86_400;
    let maint1 = run_due_all(&store, &nzb_dir, &cfg, week_later, &budget)
        .await
        .unwrap();
    assert_eq!(maint1, 2, "hourly maintenance cap must limit to 2/hour");

    // Advance 1 hour: the 3rd maintenance check runs.
    let maint2 = run_due_all(&store, &nzb_dir, &cfg, week_later + 3600, &budget)
        .await
        .unwrap();
    assert_eq!(maint2, 1);

    // NZB 0 must now be `unavailable` and its job requeued to `pending`.
    let sum0 = store
        .nzb_replica_summaries(std::slice::from_ref(&jobs[0].1))
        .unwrap();
    assert_eq!(sum0[&jobs[0].1].nzb_state, "unavailable");
    assert_eq!(store.job(&jobs[0].0).unwrap().state, "pending");
    // NZB 1 and 2 remain `verified`.
    assert_eq!(
        store
            .nzb_replica_summaries(std::slice::from_ref(&jobs[1].1))
            .unwrap()[&jobs[1].1]
            .nzb_state,
        "verified"
    );
    assert_eq!(
        store
            .nzb_replica_summaries(std::slice::from_ref(&jobs[2].1))
            .unwrap()[&jobs[2].1]
            .nzb_state,
        "verified"
    );
}

#[tokio::test]
async fn worker_cross_server_verification_advances_first_check_to_30s() {
    let dir = tempfile::tempdir().unwrap();
    let nzb_dir = dir.path().join("nzb");
    let store = Store::open(&dir.path().join("c.db"), QueueSettings::default()).unwrap();
    let mock = MockNntp::start(MockNntpConfig {
        credentials: Some(("u".into(), "p".into())),
        ..Default::default()
    })
    .await;

    let t0 = 2_300_000_000i64;
    store
        .save_replica_account(
            ReplicaAccountInput {
                original_label: None,
                label: "Ref".into(),
                host: "127.0.0.1".into(),
                port: mock.addr.port(),
                tls: false,
                username: Some("u".into()),
                password: Some("p".into()),
                connections: 4,
            },
            t0,
            15,
        )
        .unwrap();

    let worker = register_worker(&store, t0);
    let f_fast = populate_file(&mock, "fast", "Fast.mkv", 2, 128, &[]);
    let (_, nzb_fast) = complete_job(
        &store,
        &nzb_dir,
        &worker,
        "https://hoster.example/fast",
        "Fast.mkv",
        256,
        nzb_xml_for(vec![f_fast]),
        None,
        Some(UploadVerification {
            checked: 2,
            not_propagated: 0,
            cross_server: true,
            elapsed_ms: 140,
        }),
        t0,
    );

    let f_slow = populate_file(&mock, "slow", "Slow.mkv", 2, 128, &[]);
    let (_, nzb_slow) = complete_job(
        &store,
        &nzb_dir,
        &worker,
        "https://hoster.example/slow",
        "Slow.mkv",
        256,
        nzb_xml_for(vec![f_slow]),
        None,
        Some(UploadVerification {
            checked: 2,
            not_propagated: 1,
            cross_server: true,
            elapsed_ms: 210,
        }),
        t0,
    );

    let sums = store
        .nzb_replica_summaries(&[nzb_fast.clone(), nzb_slow.clone()])
        .unwrap();
    // Fast NZB scheduled at t0 + 30s; slow NZB scheduled at t0 + 120s.
    assert_eq!(sums[&nzb_fast].accounts[0].next_check_at, Some(t0 + 30));
    assert_eq!(sums[&nzb_slow].accounts[0].next_check_at, Some(t0 + 120));

    let wv = sums[&nzb_fast].worker_verification.as_ref().unwrap();
    assert_eq!(wv.checked, 2);
    assert_eq!(wv.not_propagated, 0);
    assert!(wv.cross_server);
    assert_eq!(wv.elapsed_ms, 140);
}

#[tokio::test]
async fn benchmark_50k_segments_pipelined_stat_and_tiny_body_sample() {
    const SEGMENTS: u32 = 50_000;
    const PART_LEN: usize = 64;
    const CONNECTIONS: usize = 10;

    let dir = tempfile::tempdir().unwrap();
    let nzb_dir = dir.path().join("nzb");
    let store = Store::open(&dir.path().join("c.db"), QueueSettings::default()).unwrap();
    let mock = MockNntp::start(MockNntpConfig {
        credentials: Some(("bench".into(), "benchpass".into())),
        max_connections: 32,
        ..Default::default()
    })
    .await;

    let file_size = u64::from(SEGMENTS) * (PART_LEN as u64);
    let payload = vec![0x5au8; PART_LEN];
    let mut nzb_segs = Vec::with_capacity(SEGMENTS as usize);
    {
        let mut arts = mock.state.articles.lock().unwrap();
        arts.reserve(SEGMENTS as usize);
        for p in 1..=SEGMENTS {
            let msg_id = format!("b50k-{p}@mock.invalid");
            let offset = u64::from(p - 1) * (PART_LEN as u64);
            let body = encode_segment("Big.50k.mkv", p, SEGMENTS, file_size, offset, &payload);
            let bytes = body.len() as u64;
            arts.insert(
                msg_id.clone(),
                StoredArticle {
                    headers: String::new(),
                    body: Some(body),
                    part_crc32: None,
                    part_offset: Some(offset),
                    part_len: Some(PART_LEN as u64),
                },
            );
            nzb_segs.push(Segment {
                number: p,
                bytes,
                message_id: msg_id,
            });
        }
    }

    let xml = nzb_xml_for(vec![NzbFile {
        poster: "bench@mock.invalid".into(),
        date: 1_700_000_000,
        subject: "\"Big.50k.mkv\" yEnc (1/50000)".into(),
        groups: vec!["alt.binaries.test".into()],
        segments: nzb_segs,
    }]);

    let t0 = 2_400_000_000i64;
    store
        .save_replica_account(
            ReplicaAccountInput {
                original_label: None,
                label: "BenchMock".into(),
                host: "127.0.0.1".into(),
                port: mock.addr.port(),
                tls: false,
                username: Some("bench".into()),
                password: Some("benchpass".into()),
                connections: CONNECTIONS,
            },
            t0,
            15,
        )
        .unwrap();

    let worker = register_worker(&store, t0);
    let (_, nzb_id) = complete_job(
        &store,
        &nzb_dir,
        &worker,
        "https://hoster.example/big50k",
        "Big.50k.mkv",
        file_size,
        xml,
        None,
        None,
        t0,
    );

    let cfg = ReplicaConfig::default();
    let budget = Arc::new(Mutex::new(MaintenanceBudget::new()));

    let started = Instant::now();
    let ran = run_due_all(&store, &nzb_dir, &cfg, t0 + 120, &budget)
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(ran, 1);
    let sum = store
        .nzb_replica_summaries(std::slice::from_ref(&nzb_id))
        .unwrap();
    let s = &sum[&nzb_id];
    assert_eq!(s.nzb_state, "verified");
    assert_eq!(s.segments_total, i64::from(SEGMENTS));
    assert_eq!(s.segments_present, i64::from(SEGMENTS));
    // First + last + 6 random = 8 bodies (never > 16, never full download!).
    assert_eq!(s.accounts[0].bodies_sampled, 8);
    assert_eq!(s.accounts[0].bodies_ok, 8);
    let bodies_served = mock
        .state
        .bodies_served
        .load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(bodies_served, 8, "must only download tiny BODY sample");

    let stats_per_sec = f64::from(SEGMENTS) / elapsed.as_secs_f64();
    eprintln!(
        "REPLICA BENCH 50k segments ({CONNECTIONS} conns): {:.1} ms ({:.0} STAT/s), bodies_served={bodies_served}",
        elapsed.as_secs_f64() * 1000.0,
        stats_per_sec,
    );
}
