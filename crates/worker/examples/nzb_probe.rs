//! Read-only NZB probe against the configured Usenet server: downloads the
//! first file of an NZB through `NzbByteSource` (parallel, pipelined) and
//! reports throughput. Never posts anything.
//!
//! ```text
//! cargo run --release -p reborn-worker --example nzb_probe -- FILE.nzb [CONNS] [PIPELINE] [MAX_MB]
//! ```

use futures::StreamExt;
use reborn_nntp::NntpConfig;
use reborn_providers::ByteSource;
use reborn_worker::nzb_source::{NzbByteSource, NzbFetch};
use reborn_worker::secrets::{LayeredStore, SecretStore, names};
use reborn_worker::{Paths, WorkerConfig};
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let path = args
        .get(1)
        .ok_or("usage: nzb_probe FILE.nzb [CONNS] [PIPELINE] [MAX_MB]")?;
    let conns: usize = args.get(2).map(|s| s.parse()).transpose()?.unwrap_or(20);
    let pipeline: usize = args.get(3).map(|s| s.parse()).transpose()?.unwrap_or(2);
    let max_mb: u64 = args.get(4).map(|s| s.parse()).transpose()?.unwrap_or(1024);

    let paths = Paths::resolve()?;
    let config = WorkerConfig::load(&paths.config_file)?;
    let profile = config.active_profile().ok_or("no active Usenet profile")?;
    let mut nntp = NntpConfig::new(&profile.host, profile.port, profile.tls);
    nntp.ca_pem = profile.ca_pem.clone();
    if let Some(user) = &profile.username {
        let pass = LayeredStore::system()
            .get(&names::usenet_password(&profile.name))?
            .ok_or("no Usenet password in the keyring")?;
        nntp = nntp.with_credentials(user, pass);
    }

    let raw = std::fs::read(path)?;
    let xml = reborn_nzb::decode_indexer_xml(raw)?;
    let (nzb, _) = reborn_nzb::Nzb::parse_indexer(xml.as_bytes())?;
    let file = nzb.files.into_iter().next().ok_or("NZB has no files")?;
    println!(
        "server {}:{} · {} segments · {conns} connections × pipeline {pipeline} · up to {max_mb} MB",
        profile.host,
        profile.port,
        file.segments.len()
    );

    let t = Instant::now();
    let (source, size, _name) = NzbByteSource::inspect(nntp, file).await?;
    println!(
        "first article OK in {:.1}s · file size {:.2} GB",
        t.elapsed().as_secs_f64(),
        size as f64 / 1e9
    );
    let source = source.with_fetch(NzbFetch {
        connections: conns,
        pipeline,
        split: None,
    });
    let mut stream = source.open(0).await?.stream;
    let limit = max_mb * 1_000_000;
    let started = Instant::now();
    let mut got = 0u64;
    let mut last = (Instant::now(), 0u64);
    while got < limit {
        match tokio::time::timeout(Duration::from_secs(90), stream.next()).await {
            Err(_) => {
                println!("STALLED: no data for 90 s at {:.1} MB", got as f64 / 1e6);
                break;
            }
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                println!("ERROR at {:.1} MB: {e}", got as f64 / 1e6);
                break;
            }
            Ok(Some(Ok(b))) => got += b.len() as u64,
        }
        if last.0.elapsed() >= Duration::from_secs(5) {
            println!(
                "  t={:>4.0}s  {:>7.1} MB  {:>6.1} MB/s",
                started.elapsed().as_secs_f64(),
                got as f64 / 1e6,
                (got - last.1) as f64 / last.0.elapsed().as_secs_f64() / 1e6
            );
            last = (Instant::now(), got);
        }
    }
    let secs = started.elapsed().as_secs_f64();
    println!(
        "TOTAL {:.1} MB in {secs:.1}s = {:.1} MB/s",
        got as f64 / 1e6,
        got as f64 / secs / 1e6
    );
    Ok(())
}
