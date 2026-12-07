//! Hourly checkpoint retention: prunes finished jobs and reclaims disk.

use crate::runner::WorkerContext;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// How often the background task prunes (first run is at startup).
pub const PRUNE_INTERVAL: Duration = Duration::from_secs(3600);

/// Runs one prune on the blocking pool, logging at debug what was removed.
/// In coordinated mode (using the internal default NZB cache dir), also
/// removes the cached `.nzb` and `.manifest.json` files of pruned jobs.
pub async fn prune_once(ctx: &Arc<WorkerContext>) -> Result<(), String> {
    prune_once_at(ctx, reborn_core::now_unix()).await
}

async fn prune_once_at(ctx: &Arc<WorkerContext>, now_secs: i64) -> Result<(), String> {
    let ctx = Arc::clone(ctx);
    let remove_cached_nzbs = ctx.config.coordinator.enabled && ctx.config.output_dir.is_none();
    let nzb_dir = ctx.output_dir();
    let (stats, pruned_jobs) = tokio::task::spawn_blocking(move || {
        let (stats, pruned_jobs) = ctx.store.prune_with_ids(now_secs)?;
        if remove_cached_nzbs {
            for job_id in &pruned_jobs {
                for ext in ["nzb", "manifest.json"] {
                    let path = nzb_dir.join(format!("{job_id}.{ext}"));
                    if let Err(e) = std::fs::remove_file(&path)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::debug!(path = %path.display(), error = %e, "could not remove pruned NZB artifact");
                    }
                }
            }
        }
        Ok::<_, reborn_transfer::checkpoint::StoreError>((stats, pruned_jobs))
    })
    .await
    .map_err(|e| format!("prune task panicked: {e}"))?
    .map_err(|e| e.to_string())?;
    tracing::debug!(
        jobs = stats.jobs,
        pruned_artifacts = if remove_cached_nzbs {
            pruned_jobs.len()
        } else {
            0
        },
        files = stats.files,
        segments = stats.segments,
        orphan_segments = stats.orphan_segments,
        par2_sets = stats.par2_sets,
        "checkpoint prune"
    );
    Ok(())
}

/// Spawns the background retention task: prune at startup, then hourly until
/// `stop` is cancelled. Errors are logged, never fatal.
pub fn spawn(ctx: &Arc<WorkerContext>, stop: &CancellationToken) -> tokio::task::JoinHandle<()> {
    let ctx = Arc::clone(ctx);
    let stop = stop.clone();
    tokio::spawn(async move {
        loop {
            if let Err(e) = prune_once(&ctx).await {
                tracing::warn!(error = %e, "checkpoint prune failed");
            }
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(PRUNE_INTERVAL) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Paths, WorkerConfig};
    use crate::secrets::MemorySecretStore;
    use reborn_transfer::checkpoint::{
        FileRecord, FileStatus, PRUNE_COMPLETED_AFTER_SECS, SegmentRecord,
    };

    fn seed_prunable_job(ctx: &WorkerContext, job_id: &str) {
        let now = reborn_core::now_unix();
        let rec = FileRecord {
            file_id: format!("file-{job_id}"),
            job_id: job_id.into(),
            file_index: 0,
            original_name: "a.mkv".into(),
            original_path: vec![],
            publish_name: "a.bin".into(),
            size: 1024,
            segment_size: 1024,
            total_segments: 1,
            validators: None,
            confirmed_contiguous: 0,
            sha_state: None,
            crc_state: Some(0),
            sha256: None,
            sample_hash: None,
            status: FileStatus::InProgress,
            resets: 0,
            media_info: None,
        };
        ctx.store.get_or_create_file(&rec).unwrap();
        ctx.store
            .plan_segment(
                &rec.file_id,
                &SegmentRecord {
                    idx: 0,
                    message_id: format!("m-{job_id}@x"),
                    offset: 0,
                    len: 1024,
                    crc32: 0,
                    article_bytes: None,
                    confirmed: false,
                },
            )
            .unwrap();
        ctx.store.confirm_segment(&rec.file_id, 0, 1024).unwrap();
        ctx.store.complete_file(&rec.file_id, "abc").unwrap();
        ctx.store.mark_job_delivered(job_id, now).unwrap();
    }

    #[tokio::test]
    async fn prune_removes_cached_nzbs_in_coordinated_mode_only() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let mut cfg = WorkerConfig::default();
        cfg.coordinator.enabled = true;
        cfg.output_dir = None;
        let ctx = Arc::new(
            WorkerContext::open(paths, cfg, Arc::new(MemorySecretStore::default())).unwrap(),
        );
        let nzb_dir = ctx.output_dir();
        std::fs::create_dir_all(&nzb_dir).unwrap();
        let nzb = nzb_dir.join("job-coord.nzb");
        let manifest = nzb_dir.join("job-coord.manifest.json");
        std::fs::write(&nzb, "<nzb/>").unwrap();
        std::fs::write(&manifest, "{}").unwrap();
        seed_prunable_job(&ctx, "job-coord");

        let future = reborn_core::now_unix() + PRUNE_COMPLETED_AFTER_SECS as i64 + 60;
        prune_once_at(&ctx, future).await.unwrap();
        assert!(!nzb.exists(), "coordinated NZB cache should be pruned");
        assert!(
            !manifest.exists(),
            "coordinated manifest cache should be pruned"
        );

        // Standalone mode preserves user output NZBs.
        let dir2 = tempfile::tempdir().unwrap();
        let paths2 = Paths::under(dir2.path());
        let mut cfg2 = WorkerConfig::default();
        cfg2.coordinator.enabled = false;
        let ctx2 = Arc::new(
            WorkerContext::open(paths2, cfg2, Arc::new(MemorySecretStore::default())).unwrap(),
        );
        let nzb_dir2 = ctx2.output_dir();
        std::fs::create_dir_all(&nzb_dir2).unwrap();
        let nzb2 = nzb_dir2.join("job-local.nzb");
        std::fs::write(&nzb2, "<nzb/>").unwrap();
        seed_prunable_job(&ctx2, "job-local");

        prune_once_at(&ctx2, future).await.unwrap();
        assert!(nzb2.exists(), "standalone NZB must be preserved");
    }
}
