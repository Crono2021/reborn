//! Publishes synthetic files to a local mock NNTP server and keeps serving
//! them, so a real NZB client (SABnzbd/NZBGet in Docker) can download them.
//! Used by `scripts/sab-compat.sh`. Never talks to real services.
//!
//!   cargo run --release -p reborn-transfer --example mock_publish -- <port> <out-dir>

use reborn_core::Secret;
use reborn_nntp::NntpConfig;
use reborn_providers::net_guard::NetPolicy;
use reborn_providers::{HttpByteSource, HttpClientOptions};
use reborn_testkit::http_origin::{FileSpec, HttpOrigin};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig};
use reborn_testkit::synthetic;
use reborn_transfer::engine::FileInput;
use reborn_transfer::*;
use std::sync::Arc;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(11119);
    let out = std::path::PathBuf::from(args.get(2).cloned().unwrap_or_else(|| "sab-out".into()));
    std::fs::create_dir_all(&out).unwrap();
    let bind = std::env::var("MOCK_BIND").unwrap_or_else(|_| "127.0.0.1".into());
    let nntp = MockNntp::start_on(&format!("{bind}:{port}"), MockNntpConfig::default()).await;
    let origin = HttpOrigin::start().await;
    let files = [
        ("Holiday Video 2024.mkv", 25_000_123u64, 1u64),
        ("backup.part1.rar", 9_000_000, 2),
        ("backup.part2.rar", 3_333_333, 3),
        ("Episode 1.mkv", 4_000_001, 4),
        ("Episode 2.mkv", 4_000_002, 5),
    ];
    let mut expected = vec![];
    for (name, size, seed) in files {
        origin.add(&seed.to_string(), FileSpec::new(size, seed));
        expected.push(serde_json::json!({ "name": name, "size": size, "sha256": synthetic::sha256_hex(seed, size) }));
    }
    let nntp_cfg =
        NntpConfig::new("127.0.0.1", port, false).with_credentials("user", Secret::new("pass"));
    for (mode, tag) in [
        (NamingMode::Original, "original"),
        (NamingMode::Random, "random"),
    ] {
        let cfg = EngineConfig {
            newsgroups: vec!["alt.binaries.test".into()],
            naming: mode,
            ..Default::default()
        };
        let engine = Engine::new(
            cfg,
            nntp_cfg.clone(),
            CheckpointStore::open_in_memory().unwrap(),
            Arc::new(Limits::unlimited()),
        )
        .unwrap();
        // single file; RAR volume set; set of same-extension files
        for (job, idxs) in [
            ("single", vec![0usize]),
            ("set", vec![1, 2]),
            ("episodes", vec![3, 4]),
        ] {
            let inputs: Vec<FileInput> = idxs
                .iter()
                .enumerate()
                .map(|(i, &k)| {
                    let (name, size, seed) = files[k];
                    let src = HttpByteSource::new(
                        Secret::new(origin.url(&seed.to_string())),
                        HttpClientOptions {
                            policy: NetPolicy::LOCAL_TESTING,
                        },
                    )
                    .unwrap();
                    FileInput {
                        file_id: format!("{tag}-{job}-{k}"),
                        job_id: format!("{tag}-{job}"),
                        file_index: i,
                        file_count: idxs.len(),
                        original_name: name.into(),
                        path: vec![],
                        size,
                        source: Arc::new(src),
                    }
                })
                .collect();
            let progress: Vec<_> = inputs
                .iter()
                .map(|_| Arc::new(Progress::default()))
                .collect();
            let r = transfer_job(
                &engine,
                &format!("{tag}-{job}"),
                Some(job),
                inputs,
                &TransferControl::new(),
                &progress,
            )
            .await
            .unwrap();
            std::fs::write(
                out.join(format!("{tag}-{job}.nzb")),
                r.nzb.to_xml().unwrap(),
            )
            .unwrap();
            std::fs::write(
                out.join(format!("{tag}-{job}.manifest.json")),
                serde_json::to_vec_pretty(&r.manifest).unwrap(),
            )
            .unwrap();
        }
    }
    std::fs::write(
        out.join("expected.json"),
        serde_json::to_vec_pretty(&expected).unwrap(),
    )
    .unwrap();
    println!("READY port={port} articles={}", nntp.article_count());
    tokio::signal::ctrl_c().await.ok();
}
