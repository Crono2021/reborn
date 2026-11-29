//! Search for content that already exists on Usenet.
//!
//! * [`newznab`]: Newznab-compatible indexers (`t=caps`, `t=search`, NZB
//!   download), with per-indexer rate limits, timeouts and priority.
//! * [`evaluate`]: classifies candidates. Name + size equality is **never**
//!   enough for a confirmed match; only a matching SHA-256 (from the internal
//!   catalog, or from a full streaming verification) confirms identity.
//!   Article availability (`STAT`) is not identity verification either.
//!
//! Indexers are optional: the system works without any (the internal
//! catalog of the coordinator is the primary de-duplication mechanism).

pub mod evaluate;
pub mod newznab;

pub use evaluate::{MatchLevel, evaluate_candidate};
pub use newznab::{Candidate, IndexerConfig, IndexerError, NewznabClient, search_all};
