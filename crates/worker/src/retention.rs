//! Hourly checkpoint retention: prunes finished jobs and reclaims disk.

use crate::runner::WorkerContext;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// How often the background task prunes (first run is at startup).
pub const PRUNE_INTERVAL: Duration = Duration::from_secs(3600);

/// Runs one prune on the blocking pool, logging at debug what was removed.
pub async fn prune_once(ctx: &WorkerContext) -> Result<(), String> {
    let store = ctx.store.clone();
    tokio::task::spawn_blocking(move || store.prune(reborn_core::now_unix()))
        .map_err(|e| format!("prune task panicked: {e}"))?
        .map(|stats| {
            tracing::debug!(
                jobs = stats.jobs,
                files = stats.files,
                segments = stats.segments,
                orphan_segments = stats.orphan_segments,
                par2_sets = stats.par2_sets,
                "checkpoint prune"
            );
        })
        .map_err(|e| e.to_string())?;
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
            if tokio::select! {
                _ = stop.cancelled() => true,
                _ = tokio::time::sleep(PRUNE_INTERVAL) => false,
            } {
                return;
            }
        }
    })
}
