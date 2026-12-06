use reborn_core::ByteSize;
use reborn_worker::schedule::{Day, Scheduler, UsageCounters};
use reborn_worker::{Paths, WorkerConfig};
use std::path::Path;
use std::process::Output;
use std::time::Duration;
use tokio::process::Command;

fn cli(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reborn"));
    cmd.kill_on_drop(true).env("REBORN_HOME", home);
    cmd
}

async fn run(mut cmd: Command) -> Output {
    tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .expect("reborn CLI timed out")
        .unwrap()
}

#[tokio::test]
async fn schedule_cli_sets_shows_resets_and_clears_policy() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());

    // Configure windows, days, timezone, quotas, upload cap and breaks.
    let mut cmd = cli(home.path());
    cmd.args([
        "schedule",
        "set",
        "--window",
        "23:00-07:00",
        "--days",
        "mon,wed,fri,mon",
        "--timezone",
        "Europe/Madrid",
        "--daily-upload",
        "200 GB",
        "--daily-download",
        "500 GB",
        "--stop-after-upload",
        "2 TB",
        "--max-active-minutes",
        "480",
        "--break-after-job",
        "10",
        "--break-after-bytes",
        "50 GB",
        "--break-after-active",
        "120",
        "--break-minutes",
        "15",
    ]);
    let out = run(cmd).await;
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("23:00-07:00"), "{stdout}");
    assert!(stdout.contains("mon, wed, fri"), "{stdout}");
    assert!(stdout.contains("Europe/Madrid"), "{stdout}");

    let cfg = WorkerConfig::load(&paths.config_file).unwrap();
    assert_eq!(cfg.schedule.allowed_windows.len(), 1);
    assert_eq!(
        cfg.schedule.allowed_days,
        vec![Day::Mon, Day::Wed, Day::Fri]
    );
    assert_eq!(cfg.schedule.timezone.as_deref(), Some("Europe/Madrid"));
    assert_eq!(
        cfg.schedule.daily_upload_limit,
        Some(ByteSize(200_000_000_000))
    );
    assert_eq!(
        cfg.schedule.daily_download_limit,
        Some(ByteSize(500_000_000_000))
    );
    assert_eq!(
        cfg.schedule.stop_after_upload,
        Some(ByteSize(2_000_000_000_000))
    );
    assert_eq!(cfg.schedule.max_active_minutes_per_day, Some(480));
    assert_eq!(cfg.schedule.break_after_job_minutes, Some(10));
    assert_eq!(
        cfg.schedule.break_after_bytes,
        Some(ByteSize(50_000_000_000))
    );
    assert_eq!(cfg.schedule.break_after_active_minutes, Some(120));
    assert_eq!(cfg.schedule.break_minutes, Some(15));

    // Seed counters showing cap reached + active break, then reset both via CLI.
    std::fs::create_dir_all(&paths.data_dir).unwrap();
    let sched = Scheduler::new(
        cfg.schedule.clone(),
        UsageCounters {
            uploaded_since_reset: 2_500_000_000_000,
            break_until: Some("2099-01-01T00:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    );
    sched.save(&paths.counters_file()).unwrap();

    let mut show = cli(home.path());
    show.arg("schedule");
    let out = run(show).await;
    assert!(out.status.success());
    let show_out = String::from_utf8_lossy(&out.stdout);
    assert!(show_out.contains("upload_cap_reached"), "{show_out}");

    let mut reset = cli(home.path());
    reset.args(["schedule", "reset-cap"]);
    let out = run(reset).await;
    assert!(out.status.success());

    let mut skip = cli(home.path());
    skip.args(["schedule", "skip-break"]);
    let out = run(skip).await;
    assert!(out.status.success());

    let reloaded = Scheduler::load(cfg.schedule.clone(), &paths.counters_file());
    assert_eq!(reloaded.counters.uploaded_since_reset, 0);
    assert_eq!(reloaded.counters.break_until, None);

    // Clearing individual limits works without touching other rules.
    let mut partial = cli(home.path());
    partial.args([
        "schedule",
        "set",
        "--daily-upload",
        "none",
        "--clear-days",
        "--break-after-job",
        "0",
    ]);
    let out = run(partial).await;
    assert!(out.status.success());
    let cfg = WorkerConfig::load(&paths.config_file).unwrap();
    assert_eq!(cfg.schedule.daily_upload_limit, None);
    assert!(cfg.schedule.allowed_days.is_empty());
    assert_eq!(cfg.schedule.break_after_job_minutes, None);
    assert_eq!(cfg.schedule.allowed_windows.len(), 1);

    // Invalid policy (unknown timezone) is rejected without overwriting config.
    let mut bad = cli(home.path());
    bad.args(["schedule", "set", "--timezone", "Mars/Base"]);
    let out = run(bad).await;
    assert!(!out.status.success());
    let cfg = WorkerConfig::load(&paths.config_file).unwrap();
    assert_eq!(cfg.schedule.timezone.as_deref(), Some("Europe/Madrid"));

    // Clear removes all rules cleanly.
    let mut clear = cli(home.path());
    clear.args(["schedule", "clear"]);
    let out = run(clear).await;
    assert!(out.status.success());
    let cfg = WorkerConfig::load(&paths.config_file).unwrap();
    assert_eq!(cfg.schedule, Default::default());
}
