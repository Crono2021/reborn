//! Downloading files back from Usenet using an NZB, in streaming fashion.
//!
//! Used to verify a publication end-to-end (SHA-256 of the reconstructed
//! bytes vs. the original) and as a minimal reference downloader. Segments
//! are fetched in order, decoded, CRC-checked by the yEnc decoder, checked
//! for offset continuity, hashed and optionally written to `out`. Memory
//! use is one segment at a time.

use reborn_core::ResumableSha256;
use reborn_nntp::{NntpConfig, NntpConnection, NntpError};
use reborn_nzb::NzbFile;
use tokio::io::{AsyncWrite, AsyncWriteExt};

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("usenet: {0}")]
    Nntp(#[from] NntpError),
    #[error("segment {segment} is missing on the server")]
    Missing { segment: u32 },
    #[error("segment {segment} is corrupt: {reason}")]
    Corrupt { segment: u32, reason: String },
    #[error("write failed: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedFile {
    /// Name from the yEnc header (the published name).
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// Article bytes fetched (for traffic accounting).
    pub bytes_fetched: u64,
}

pub async fn download_file(
    nntp: &NntpConfig,
    file: &NzbFile,
    mut out: Option<&mut (dyn AsyncWrite + Unpin + Send)>,
) -> Result<DownloadedFile, VerifyError> {
    let mut conn = NntpConnection::connect(nntp).await?;
    let mut segs: Vec<_> = file.segments.iter().collect();
    segs.sort_by_key(|s| s.number);
    let mut sha = ResumableSha256::new();
    let mut expected_offset = 0u64;
    // Prefer the quoted name in the NZB subject over yEnc `name=`, which may
    // be randomized per article in strong obfuscation mode.
    let mut name = file
        .subject
        .split_once('"')
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(n, _)| n.trim())
        .filter(|n| !n.is_empty())
        .unwrap_or("")
        .to_string();
    let mut declared_size = None;
    let mut fetched = 0u64;
    for s in segs {
        let body = match conn.body_with_retries(nntp, &s.message_id).await {
            Ok(b) => b,
            Err(NntpError::NotFound) => return Err(VerifyError::Missing { segment: s.number }),
            Err(e) => return Err(e.into()),
        };
        fetched += body.len() as u64;
        let part = reborn_yenc::decode_part(&body).map_err(|e| VerifyError::Corrupt {
            segment: s.number,
            reason: e.to_string(),
        })?;
        if part.offset != expected_offset {
            return Err(VerifyError::Corrupt {
                segment: s.number,
                reason: format!("offset {} but expected {expected_offset}", part.offset),
            });
        }
        if *declared_size.get_or_insert(part.file_size) != part.file_size {
            return Err(VerifyError::Corrupt {
                segment: s.number,
                reason: "inconsistent file size".into(),
            });
        }
        if name.is_empty() {
            name = part.name.clone();
        }
        sha.update(&part.data);
        if let Some(w) = out.as_mut() {
            w.write_all(&part.data).await?;
        }
        expected_offset += part.data.len() as u64;
    }
    if let Some(w) = out.as_mut() {
        w.flush().await?;
    }
    if declared_size.unwrap_or(0) != expected_offset {
        return Err(VerifyError::Corrupt {
            segment: 0,
            reason: "file is incomplete".into(),
        });
    }
    conn.quit().await;
    Ok(DownloadedFile {
        name,
        size: expected_offset,
        sha256: sha.finalize_hex(),
        bytes_fetched: fetched,
    })
}

/// Cheap availability check (STAT every segment). This proves articles
/// exist, **not** that their content is correct: never use it as an
/// identity/integrity verification.
pub async fn check_availability(
    nntp: &NntpConfig,
    file: &NzbFile,
) -> Result<(u64, u64), NntpError> {
    let mut conn = NntpConnection::connect(nntp).await?;
    let mut present = 0;
    for s in &file.segments {
        if conn.stat(&s.message_id).await? {
            present += 1;
        }
    }
    conn.quit().await;
    Ok((present, file.segments.len() as u64))
}
