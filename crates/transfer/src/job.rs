//! A job = all files behind one link → one NZB (+ private manifest).

use crate::control::{Progress, TransferControl};
use crate::engine::{Engine, FileInput, FileOutcome, TransferError};
use crate::naming::{MANIFEST_FORMAT, Manifest, ManifestFile, NamingMode};
use reborn_nzb::{Nzb, NzbState};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct JobOutcome {
    pub nzb: Nzb,
    pub nzb_state: NzbState,
    /// Maps published names to original names and SHA-256. Private.
    pub manifest: Manifest,
    pub files: Vec<FileOutcome>,
    /// Machine-readable warnings (e.g. [`crate::naming::COLLISION_WARNING`]).
    pub warnings: Vec<String>,
}

/// Transfers the files of a job sequentially. `progress[i]` tracks file `i`.
/// The NZB is only marked complete when every segment of every file has
/// been confirmed by the server.
pub async fn transfer_job(
    engine: &Engine,
    job_id: &str,
    title: Option<&str>,
    files: Vec<FileInput>,
    control: &TransferControl,
    progress: &[Arc<Progress>],
) -> Result<JobOutcome, TransferError> {
    if files.is_empty() {
        return Err(TransferError::Config("job has no files".into()));
    }
    if progress.len() != files.len() {
        return Err(TransferError::Internal(
            "progress slots must match files".into(),
        ));
    }
    let names: Vec<&str> = files.iter().map(|f| f.original_name.as_str()).collect();
    let mut warnings = vec![];
    if crate::naming::collision_risk(engine.cfg.naming, &names) {
        warnings.push(crate::naming::COLLISION_WARNING.to_string());
    }
    let mut outcomes = Vec::with_capacity(files.len());
    for (i, f) in files.into_iter().enumerate() {
        if control.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        outcomes.push(
            engine
                .transfer_file(f, control, Arc::clone(&progress[i]))
                .await?,
        );
    }
    let mut meta = vec![];
    if engine.cfg.naming == NamingMode::Original
        && let Some(t) = title
    {
        meta.push(("title".to_string(), crate::naming::sanitize_file_name(t)));
    }
    let nzb = Nzb {
        meta,
        files: outcomes.iter().map(|o| o.nzb_file.clone()).collect(),
    };
    nzb.validate()
        .map_err(|e| TransferError::Internal(e.to_string()))?;
    let manifest = Manifest {
        format: MANIFEST_FORMAT.into(),
        job_id: job_id.to_string(),
        created_at: reborn_core::now_unix(),
        files: outcomes
            .iter()
            .map(|o| ManifestFile {
                publish_name: o.record.publish_name.clone(),
                original_name: o.record.original_name.clone(),
                path: o.record.original_path.clone(),
                size: o.record.size,
                sha256: o.record.sha256.clone().unwrap_or_default(),
            })
            .collect(),
    };
    Ok(JobOutcome {
        nzb,
        nzb_state: NzbState::Complete,
        manifest,
        files: outcomes,
        warnings,
    })
}
