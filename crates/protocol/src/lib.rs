//! Worker ⇄ coordinator protocol (JSON over HTTPS, pull model).
//!
//! The worker always initiates (no inbound ports needed). The coordinator
//! sends **data only** — links to transfer and recommended limits — never
//! commands, file paths or credentials. All worker endpoints authenticate
//! with `Authorization: Bearer <worker token>`; assignment-scoped calls also
//! carry the assignment's lease token (fencing).
//!
//! | endpoint                          | purpose                                   |
//! |-----------------------------------|-------------------------------------------|
//! | `POST /api/v1/worker/register`    | enrollment token → worker id + token      |
//! | `POST /api/v1/worker/status`      | report availability without a job         |
//! | `POST /api/v1/worker/claim`       | ask for a job (may return none)           |
//! | `POST /api/v1/worker/heartbeat`   | renew lease, report progress, learn cancel|
//! | `POST /api/v1/worker/complete`    | submit NZB + file hashes (idempotent)     |
//! | `POST /api/v1/worker/fail`        | report failure                            |

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_NZB_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Available,
    Transferring,
    Resting,
    Paused,
    OutsideSchedule,
    QuotaReached,
    ProviderRestricted,
    /// Derived by the coordinator when a worker stops reporting.
    Disconnected,
}

impl WorkerStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkerStatus::Available => "available",
            WorkerStatus::Transferring => "transferring",
            WorkerStatus::Resting => "resting",
            WorkerStatus::Paused => "paused",
            WorkerStatus::OutsideSchedule => "outside_schedule",
            WorkerStatus::QuotaReached => "quota_reached",
            WorkerStatus::ProviderRestricted => "provider_restricted",
            WorkerStatus::Disconnected => "disconnected",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub protocol_version: u32,
    pub enrollment_token: String,
    pub worker_name: String,
    pub platform: String,
    pub app_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterResponse {
    pub worker_id: String,
    /// Shown once; the coordinator only stores its hash.
    pub worker_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusRequest {
    pub status: WorkerStatus,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Limits the coordinator *recommends*. Workers apply `min(local, recommended)`:
/// a recommendation can never raise a user's local limit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecommendedLimits {
    pub max_download_bytes_per_sec: Option<u64>,
    pub max_upload_bytes_per_sec: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimRequest {
    pub protocol_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Assignment {
    pub job_id: String,
    pub assignment_id: String,
    /// Fencing token for this assignment only.
    pub lease_token: String,
    pub attempt: u32,
    pub link: String,
    pub assigned_at: i64,
    pub lease_expires_at: i64,
    pub heartbeat_interval_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimResponse {
    pub assignment: Option<Assignment>,
    pub recommended_limits: RecommendedLimits,
    /// When no job is available: suggested wait before asking again.
    pub retry_after_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProgressReport {
    pub bytes_total: u64,
    pub bytes_confirmed: u64,
    pub bytes_downloaded: u64,
    pub bytes_uploaded: u64,
    pub segments_total: u64,
    pub segments_confirmed: u64,
}

/// Metadata the worker learns after resolving the link (no secrets, no
/// download URLs): lets the coordinator detect already-published content.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedInfo {
    /// e.g. `btih:<hex>` for magnets. Not a file hash.
    pub source_id: Option<String>,
    pub files: Vec<ResolvedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedFile {
    pub name: String,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatRequest {
    pub assignment_id: String,
    pub lease_token: String,
    pub progress: ProgressReport,
    #[serde(default)]
    pub resolved: Option<ResolvedInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    CancelledByAdmin,
    LeaseLost,
    /// Content already available (catalog match); no need to publish.
    AlreadyAvailable,
    QueuePaused,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    pub lease_expires_at: i64,
    /// When set, the worker must stop posting immediately.
    pub stop: Option<StopReason>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompletedFile {
    pub original_name: String,
    pub publish_name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteRequest {
    pub assignment_id: String,
    pub lease_token: String,
    pub nzb_xml: String,
    pub files: Vec<CompletedFile>,
    pub source_id: Option<String>,
    pub bytes_downloaded: u64,
    pub bytes_uploaded: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailRequest {
    pub assignment_id: String,
    pub lease_token: String,
    /// Redacted, human-readable reason.
    pub error: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub error: String,
    pub code: String,
}
