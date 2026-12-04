//! Private, pull-based Omicron replica checks. Account IDs are random and local
//! to a worker. Account configuration never appears in these messages.

use serde::{Deserialize, Serialize};

pub const FINGERPRINT_GROUPS: [&str; 3] = [
    "alt.binaries.boneless",
    "alt.binaries.misc",
    "alt.binaries.test",
];
pub const FINGERPRINT_MAX_AGE: i64 = 86_400;
pub const REPLICA_SEGMENTS_PER_CONNECTION: usize = 5_000;
pub const REPLICA_MAX_CONNECTIONS: usize = 4;
pub const REPLICA_TASK_SIZE: usize = REPLICA_SEGMENTS_PER_CONNECTION * REPLICA_MAX_CONNECTIONS;
pub const REPLICA_BODY_LIMIT: usize = 16;
pub const REPLICA_LEASE_SECS: i64 = 150;
/// Shortest wait the coordinator asks for between polls without a task.
pub const REPLICA_POLL_MIN_SECS: u32 = 20;
/// Longest wait between polls. The coordinator's "online" window must stay
/// above it.
pub const REPLICA_POLL_MAX_SECS: u32 = 300;
const MAX_PAYLOAD_BYTES: usize = MAX_NZB_BYTES;
use crate::MAX_NZB_BYTES;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpoolFingerprint {
    pub account_id: String,
    pub measured_at: i64,
    pub high: [Option<u64>; 3],
    pub known_highwinds: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicaCapacity {
    pub account_id: String,
    pub connections: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReplicaPoll {
    /// Complete snapshot of fresh fingerprints, including busy accounts.
    pub fingerprints: Vec<SpoolFingerprint>,
    /// Accounts currently able to open check connections.
    pub ready: Vec<ReplicaCapacity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicaPollResponse {
    pub assignment: Option<ReplicaAssignment>,
    /// Seconds to wait before the next poll when there is no assignment
    /// (absent from older coordinators). With an assignment the worker polls
    /// again as soon as it reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll_secs: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicaAssignment {
    pub task_id: i64,
    pub lease_token: String,
    pub account_id: String,
    pub lease_expires_at: i64,
    /// Base64url-encoded zstd JSON array of ReplicaSegment.
    pub segments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaSegment {
    /// Index within the original shard. Retries and audits use the same index.
    #[serde(rename = "i")]
    pub index: u32,
    #[serde(rename = "id")]
    pub message_id: String,
    #[serde(rename = "b", default, skip_serializing_if = "Option::is_none")]
    pub body: Option<ReplicaBody>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaBody {
    #[serde(rename = "f")]
    pub file: u32,
    #[serde(rename = "p")]
    pub part: u32,
    #[serde(rename = "t")]
    pub total: u32,
    #[serde(rename = "n")]
    pub nzb_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplicaBodyStatus {
    Ok,
    Missing,
    Corrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaSample {
    pub index: u32,
    pub status: ReplicaBodyStatus,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReplicaResult {
    pub missing: Vec<u32>,
    pub samples: Vec<ReplicaSample>,
    pub elapsed_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicaReport {
    pub task_id: i64,
    pub lease_token: String,
    /// Absent if the worker yielded to a transfer or the check was interrupted.
    pub result: Option<ReplicaResult>,
}

pub fn pack_replica(segments: &[ReplicaSegment]) -> std::io::Result<Vec<u8>> {
    let json = serde_json::to_vec(segments)?;
    zstd::bulk::compress(&json, 1)
}

pub fn unpack_replica(data: &[u8]) -> std::io::Result<Vec<ReplicaSegment>> {
    use std::io::{Error, ErrorKind, Read};
    let mut json = Vec::new();
    zstd::stream::read::Decoder::new(data)?
        .take((MAX_PAYLOAD_BYTES + 1) as u64)
        .read_to_end(&mut json)?;
    if json.len() > MAX_PAYLOAD_BYTES {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "replica payload too large",
        ));
    }
    let segments: Vec<ReplicaSegment> = serde_json::from_slice(&json)?;
    if segments.len() > REPLICA_TASK_SIZE
        || segments.iter().filter(|s| s.body.is_some()).count() > REPLICA_BODY_LIMIT
    {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "invalid replica task size",
        ));
    }
    Ok(segments)
}

pub fn encode_replica(data: &[u8]) -> String {
    data_encoding::BASE64URL_NOPAD.encode(data)
}

pub fn decode_replica(data: &str) -> std::io::Result<Vec<ReplicaSegment>> {
    let data = data_encoding::BASE64URL_NOPAD
        .decode(data.as_bytes())
        .map_err(std::io::Error::other)?;
    unpack_replica(&data)
}
