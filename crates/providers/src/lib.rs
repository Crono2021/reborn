//! Source providers.
//!
//! A [`SourceProvider`] turns a user link (AllDebrid link, magnet, ...) into
//! one or more [`SourceFile`]s, each of which can be opened as a byte stream
//! at an arbitrary offset via [`ByteSource`]. The transfer engine only sees
//! `ByteSource`, so new providers (Real-Debrid, Premiumize, WebDAV, local
//! files, plain HTTP) can be added without touching the engine.

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};

pub mod http;
pub mod net_guard;

pub use http::{HttpByteSource, HttpClientOptions};

/// One file behind a link.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceFile {
    /// Original file name as reported by the provider (untrusted text).
    pub name: String,
    /// Logical folder path inside the link (e.g. torrent folders), each
    /// component untrusted. Never used as a filesystem path without
    /// sanitization.
    pub path: Vec<String>,
    pub size: Option<u64>,
    /// Provider-specific stable identifier of this file, if any.
    pub source_file_id: Option<String>,
}

/// Result of resolving a link.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedLink {
    pub provider: String,
    /// Normalized form of the input link used for de-duplication.
    pub normalized_link: String,
    /// Provider-level content identifier (e.g. torrent info-hash). This is
    /// *not* a hash of any individual file and must never be compared with
    /// a file SHA-256.
    pub source_id: Option<String>,
    pub files: Vec<SourceFile>,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("account restricted: {0}")]
    AccountRestricted(String),
    #[error("rate limited (retry after {retry_after_secs:?}s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("link not supported: {0}")]
    Unsupported(String),
    #[error("link unavailable: {0}")]
    Unavailable(String),
    /// The content no longer exists at its source (for example, Usenet
    /// articles that expired or were taken down): retrying cannot help,
    /// whichever worker tries it.
    #[error("content no longer available: {0}")]
    Gone(String),
    #[error("download URL expired or rejected")]
    Expired,
    #[error("provider temporarily unavailable: {0}")]
    Temporary(String),
    #[error("source content changed since the transfer started")]
    Changed,
    #[error("blocked by network policy: {0}")]
    Blocked(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("unexpected response: {0}")]
    Unexpected(String),
}

impl SourceError {
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            SourceError::RateLimited { .. } | SourceError::Temporary(_) | SourceError::Network(_)
        )
    }
    /// The job can never succeed: the coordinator must not requeue it.
    pub fn is_permanent(&self) -> bool {
        matches!(self, SourceError::Gone(_))
    }
    /// The worker must stop and tell the user.
    pub fn is_account_problem(&self) -> bool {
        matches!(
            self,
            SourceError::Auth(_) | SourceError::AccountRestricted(_)
        )
    }
}

/// Values used to detect that the remote content changed between requests.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Validators {
    pub size: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl Validators {
    /// `false` only when both sides know a value and the values differ.
    /// (Weak validators: absence of information is not proof of change; the
    /// engine additionally compares segment CRC32s when resuming.)
    pub fn compatible_with(&self, other: &Validators) -> bool {
        fn same<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
            match (a, b) {
                (Some(x), Some(y)) => x == y,
                _ => true,
            }
        }
        same(&self.size, &other.size)
            && same(&self.etag, &other.etag)
            && same(&self.last_modified, &other.last_modified)
    }
}

pub struct OpenedStream {
    pub stream: BoxStream<'static, Result<Bytes, SourceError>>,
    /// Offset of the first byte delivered. Equals the requested offset when
    /// ranges are honoured, `0` when the server ignored the Range request.
    pub start_offset: u64,
    pub validators: Validators,
    pub range_supported: bool,
    /// File names the download server suggests (diagnostics / fallback).
    pub name_hints: NameHints,
}

/// File names suggested by the HTTP response itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameHints {
    /// From `Content-Disposition` (`filename*=` preferred over `filename=`).
    pub content_disposition: Option<String>,
    /// Last path segment of the final URL (after redirects), percent-decoded.
    pub url_path: Option<String>,
}

/// A file that can be streamed from any offset (when the origin permits).
#[async_trait]
pub trait ByteSource: Send + Sync {
    /// Opens the content at `offset`. Implementations must report the real
    /// start offset in [`OpenedStream::start_offset`] if they cannot seek.
    async fn open(&self, offset: u64) -> Result<OpenedStream, SourceError>;

    /// Opens a bounded half-open range `[start, end)`. Implementations that
    /// support bounded range reads avoid requesting or prefetching bytes past
    /// `end`; others default to [`Self::open`].
    async fn open_range(&self, start: u64, _end: u64) -> Result<OpenedStream, SourceError> {
        self.open(start).await
    }
}

/// A provider that resolves user links.
#[async_trait]
pub trait SourceProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// Cheap syntactic check, no network.
    fn supports(&self, link: &str) -> bool;
    async fn resolve(&self, link: &str) -> Result<ResolvedLink, SourceError>;
    /// Returns a streamable source for one file of a resolved link. Download
    /// URLs may be short-lived, so this is called right before transferring
    /// (and again after expiry).
    async fn open_file(
        &self,
        link: &ResolvedLink,
        file_index: usize,
    ) -> Result<Box<dyn ByteSource>, SourceError>;
}
