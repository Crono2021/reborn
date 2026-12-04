//! Shared building blocks used by every other crate.
//!
//! * [`secret`]: a wrapper that never prints its contents, plus log redaction.
//! * [`units`]: byte/bit rates and sizes (`KB/s`, `MB/s`, `Mbps`, ...).
//! * [`ids`]: cryptographically secure random identifiers and Message-IDs.

pub mod hash;
pub mod ids;
pub mod secret;
pub mod tls;
pub mod units;

pub use hash::{
    ResumableSha256, SAMPLE_WINDOW, SampleHasher, SampleRanges, Sha256State, sample_ranges,
};

/// Current Unix time in seconds (UTC).
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
pub use secret::{Secret, redact};
pub use units::{ByteRate, ByteSize};
