//! `reborn` — command line for advanced users and headless servers.
//!
//! Secrets are never accepted as command-line arguments (they would end up
//! in shell history and process lists): they are read with a hidden prompt
//! or from `REBORN_*` / `REBORN_*_FILE` environment variables.

use clap::{Parser, Subcommand};
use reborn_core::{ByteRate, ByteSize, Secret};
use reborn_transfer::{NamingMode, TransferControl};
use reborn_worker::secrets::{LayeredStore, SecretStore, names};
use reborn_worker::{Paths, UsenetProfile, WorkerConfig, WorkerContext, runner};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "reborn",
    version,
    about = "Transfer authorized files from AllDebrid to Usenet by streaming"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Configure accounts (credentials go to the system keyring).
    Setup {
        #[command(subcommand)]
        what: Setup,
    },
    /// Validate AllDebrid and Usenet connections (never posts).
    Check,
    /// Transfer the files behind one or more links and write NZB + manifest.
    Transfer {
        links: Vec<String>,
        /// Publish with random identifiers instead of original names.
        #[arg(long)]
        random_names: bool,
        /// e.g. "10 MB/s", "80 Mbps" (overrides the saved setting).
        #[arg(long)]
        max_download: Option<ByteRate>,
        #[arg(long)]
        max_upload: Option<ByteRate>,
        /// Output directory for NZB and manifest files.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Automatic resumptions after network errors.
        #[arg(long, default_value_t = 5)]
        attempts: u32,
    },
    /// Download (rebuild) files from an NZB and verify them.
    Download {
        nzb: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Restore original names after downloading a random-name NZB.
    Restore { manifest: PathBuf, dir: PathBuf },
    /// Show configuration (no secrets) and current availability.
    Status,
    /// Change resource limits.
    Limits {
        #[arg(long)]
        download: Option<ByteRate>,
        #[arg(long)]
        upload: Option<ByteRate>,
        #[arg(long)]
        buffer: Option<ByteSize>,
    },
}

#[derive(Subcommand)]
enum Setup {
    /// Store and validate the AllDebrid API key (get it at alldebrid.com/apikeys).
    Alldebrid,
    /// Add or replace a Usenet server profile and make it active.
    Usenet {
        #[arg(long, default_value = "main")]
        name: String,
        #[arg(long)]
        host: String,
        #[arg(long, default_value_t = 563)]
        port: u16,
        /// Disable TLS (only allowed for localhost).
        #[arg(long)]
        no_tls: bool,
        #[arg(long)]
        user: Option<String>,
        /// Newsgroup you are authorized to post to.
        #[arg(long)]
        group: String,
        #[arg(long, default_value_t = 8)]
        connections: usize,
        #[arg(long, default_value = "700 KiB")]
        segment_size: ByteSize,
    },
}

fn prompt_secret(label: &str) -> Result<Secret, String> {
    let v = rpassword::prompt_password(format!("{label}: "))
        .map_err(|e| format!("cannot read input: {e}"))?;
    let v = v.trim().to_string();
    if v.is_empty() {
        return Err("empty value".into());
    }
    Ok(Secret::new(v))
}

fn save_secret(store: &LayeredStore, name: &str, value: &Secret) -> Result<(), String> {
    match store.set(name, value) {
        Ok(()) => Ok(()),
        Err(e) => Err(format!(
            "{e}\nNo secure keyring is available. Provide it instead via the environment variable {} \
             (or {}_FILE pointing to a file readable only by you).",
            reborn_worker::secrets::EnvSecretStore::var_name(name),
            reborn_worker::secrets::EnvSecretStore::var_name(name)
        )),
    }
}

async fn run(cli: Cli) -> Result<(), String> {
    let paths = Paths::resolve().map_err(|e| e.to_string())?;
    let mut config = WorkerConfig::load(&paths.config_file).map_err(|e| e.to_string())?;
    let secrets = Arc::new(LayeredStore::system());
    let e2s = |e: reborn_worker::WorkerError| e.to_string();

    match cli.cmd {
        Cmd::Setup {
            what: Setup::Alldebrid,
        } => {
            println!(
                "Create an API key at https://alldebrid.com/apikeys and paste it below (input is hidden)."
            );
            let key = prompt_secret("AllDebrid API key")?;
            secrets
                .session
                .set(names::ALLDEBRID_API_KEY, &key)
                .map_err(|e| e.to_string())?;
            let ctx =
                WorkerContext::open(paths.clone(), config.clone(), secrets.clone()).map_err(e2s)?;
            let acc = runner::check_alldebrid(&ctx).await.map_err(e2s)?;
            save_secret(&secrets, names::ALLDEBRID_API_KEY, &key)?;
            println!(
                "✓ AllDebrid account '{}' (premium: {}) saved in the {}.",
                acc.username,
                acc.is_premium,
                secrets.describe()
            );
        }
        Cmd::Setup {
            what:
                Setup::Usenet {
                    name,
                    host,
                    port,
                    no_tls,
                    user,
                    group,
                    connections,
                    segment_size,
                },
        } => {
            let profile = UsenetProfile {
                name: name.clone(),
                host,
                port,
                tls: !no_tls,
                username: user.clone(),
                max_connections: connections,
                newsgroups: vec![group],
                segment_size,
                ca_pem: None,
                poster: "reborn <poster@reborn.invalid>".into(),
                message_id_domain: "reborn.invalid".into(),
            };
            config.usenet_profiles.retain(|p| p.name != name);
            config.usenet_profiles.push(profile);
            config.active_usenet_profile = Some(name.clone());
            config.validate().map_err(|e| e.to_string())?;
            let pass = if user.is_some() {
                Some(prompt_secret("Usenet password")?)
            } else {
                None
            };
            if let Some(p) = &pass {
                secrets
                    .session
                    .set(&names::usenet_password(&name), p)
                    .map_err(|e| e.to_string())?;
            }
            let ctx =
                WorkerContext::open(paths.clone(), config.clone(), secrets.clone()).map_err(e2s)?;
            let chk = runner::check_usenet(&ctx).await.map_err(e2s)?;
            println!(
                "✓ Connected{}.",
                if chk.authenticated {
                    " and authenticated"
                } else {
                    ""
                }
            );
            match chk.posting_allowed {
                Some(true) => println!("✓ The server reports that posting is allowed."),
                Some(false) => {
                    println!("✗ The server reports that posting is NOT allowed for this account.")
                }
                None => println!(
                    "? The server does not say whether posting is allowed; only a real post would tell."
                ),
            }
            if let Some(p) = &pass {
                save_secret(&secrets, &names::usenet_password(&name), p)?;
            }
            config.save(&paths.config_file).map_err(|e| e.to_string())?;
            println!("Profile '{name}' saved.");
        }
        Cmd::Check => {
            let ctx = WorkerContext::open(paths, config, secrets).map_err(e2s)?;
            match runner::check_alldebrid(&ctx).await {
                Ok(a) => println!("AllDebrid: ✓ {} (premium: {})", a.username, a.is_premium),
                Err(e) => println!("AllDebrid: ✗ {e}"),
            }
            match runner::check_usenet(&ctx).await {
                Ok(c) => println!(
                    "Usenet:    ✓ authenticated={} posting={:?}",
                    c.authenticated, c.posting_allowed
                ),
                Err(e) => println!("Usenet:    ✗ {e}"),
            }
        }
        Cmd::Status => {
            println!("Config file: {}", paths.config_file.display());
            println!("Data dir:    {}", paths.data_dir.display());
            println!("Secrets:     {}", secrets.describe());
            println!("{}", serde_json::to_string_pretty(&config).unwrap());
            let ctx = WorkerContext::open(paths, config, secrets).map_err(e2s)?;
            println!(
                "Availability: {}",
                serde_json::to_string(&ctx.availability().await).unwrap()
            );
        }
        Cmd::Limits {
            download,
            upload,
            buffer,
        } => {
            if let Some(d) = download {
                config.limits.download = d;
            }
            if let Some(u) = upload {
                config.limits.upload = u;
            }
            if let Some(b) = buffer {
                config.limits.buffer_budget = b;
            }
            config.save(&paths.config_file).map_err(|e| e.to_string())?;
            println!(
                "download: {}  upload: {}  buffers: {}",
                config.limits.download, config.limits.upload, config.limits.buffer_budget
            );
        }
        Cmd::Transfer {
            links,
            random_names,
            max_download,
            max_upload,
            out,
            attempts,
        } => {
            if links.is_empty() {
                return Err("give at least one link".into());
            }
            if random_names {
                config.naming = NamingMode::Random;
            }
            if let Some(d) = max_download {
                config.limits.download = d;
            }
            if let Some(u) = max_upload {
                config.limits.upload = u;
            }
            if out.is_some() {
                config.output_dir = out;
            }
            let ctx = Arc::new(WorkerContext::open(paths, config, secrets).map_err(e2s)?);
            let control = TransferControl::new();
            {
                let c = control.clone();
                tokio::spawn(async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        eprintln!(
                            "\nStopping… progress is saved; run the same command again to resume."
                        );
                        c.cancel();
                    }
                });
            }
            for link in links {
                let progress = Arc::new(std::sync::Mutex::new(Vec::new()));
                let reporter = spawn_reporter(Arc::clone(&progress));
                let r = ctx
                    .run_link(&link, &control, Some(progress), attempts)
                    .await;
                reporter.abort();
                eprintln!();
                match r {
                    Ok(r) => {
                        println!("✓ NZB:      {}", r.nzb_path.display());
                        println!(
                            "  Manifest: {} (private: keeps original names and SHA-256)",
                            r.manifest_path.display()
                        );
                        for f in &r.outcome.files {
                            println!(
                                "  {}  {}  sha256={}",
                                f.record.original_name,
                                ByteSize(f.record.size),
                                f.record.sha256.as_deref().unwrap_or("?")
                            );
                        }
                    }
                    Err(e) if e.is_account_problem() => {
                        return Err(format!(
                            "{e}\nThe worker stopped. Check your account and run `reborn check`."
                        ));
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        Cmd::Download { nzb, out } => {
            let ctx = WorkerContext::open(paths, config, secrets).map_err(e2s)?;
            let nntp = ctx.nntp_config(ctx.profile().map_err(e2s)?).map_err(e2s)?;
            let bytes = std::fs::read(&nzb).map_err(|e| e.to_string())?;
            let parsed = reborn_nzb::Nzb::parse(&bytes).map_err(|e| e.to_string())?;
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            for (i, f) in parsed.files.iter().enumerate() {
                let tmp = out.join(format!(".reborn-download-{i}.part"));
                let mut file = tokio::fs::File::create(&tmp)
                    .await
                    .map_err(|e| e.to_string())?;
                let d = reborn_transfer::verify::download_file(&nntp, f, Some(&mut file))
                    .await
                    .map_err(|e| e.to_string())?;
                let name = reborn_transfer::naming::sanitize_file_name(&d.name);
                let name = if name.is_empty() {
                    format!("file-{i}")
                } else {
                    name
                };
                let target = out.join(&name);
                if target.exists() {
                    return Err(format!("{} already exists", target.display()));
                }
                std::fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
                println!(
                    "✓ {}  {}  sha256={}",
                    target.display(),
                    ByteSize(d.size),
                    d.sha256
                );
            }
        }
        Cmd::Restore { manifest, dir } => {
            let m: reborn_transfer::naming::Manifest =
                serde_json::from_slice(&std::fs::read(&manifest).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let r = reborn_transfer::restore::restore_names(&dir, &m)
                .await
                .map_err(|e| e.to_string())?;
            for (name, status) in r.results {
                println!("{name}: {status:?}");
            }
        }
    }
    Ok(())
}

fn spawn_reporter(
    progress: Arc<std::sync::Mutex<Vec<Arc<reborn_transfer::Progress>>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut last = (0u64, 0u64);
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let v = progress.lock().unwrap().clone();
            let (mut total, mut done, mut down, mut up) = (0, 0, 0, 0);
            for p in &v {
                total += p.total_bytes.load(Ordering::Relaxed);
                done += p.bytes_confirmed.load(Ordering::Relaxed);
                down += p.bytes_downloaded.load(Ordering::Relaxed);
                up += p.bytes_uploaded.load(Ordering::Relaxed);
            }
            let pct = if total > 0 {
                done as f64 * 100.0 / total as f64
            } else {
                0.0
            };
            eprint!(
                "\r{pct:5.1}%  {} / {}  ↓ {}  ↑ {}      ",
                ByteSize(done),
                ByteSize(total),
                ByteRate((down - last.0) / 2),
                ByteRate((up - last.1) / 2)
            );
            last = (down, up);
        }
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("REBORN_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {}", reborn_core::redact(&e));
            ExitCode::FAILURE
        }
    }
}
