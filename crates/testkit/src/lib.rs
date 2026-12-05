//! Test doubles. Nothing here talks to real services or needs credentials.
//!
//! * [`synthetic`]: deterministic, random-access pseudo-random file content
//!   (any size, generated on the fly, never stored).
//! * [`nntp_server`]: in-process NNTP server with auth, POST/STAT/BODY,
//!   optional TLS (self-signed CA generated per test) and fault injection.
//! * [`http_origin`]: HTTP server streaming synthetic files with optional
//!   Range support, ETag, mid-stream disconnects and throttling.
//! * [`metadata_mock`]: TMDB v3 and TheTVDB v4 mock for the media renamer.
//! * [`coordinator_mock`]: worker protocol of the coordinator (enrollment,
//!   leases, completion) for the worker and CLI tests.
//! * [`shaper`]: TCP proxy adding latency and per-connection / per-line
//!   bandwidth caps, for benchmarks that need a realistic network path.

pub mod alldebrid_mock;
pub mod coordinator_mock;
pub mod http_origin;
pub mod metadata_mock;
pub mod nntp_server;
pub mod shaper;
pub mod synthetic;
