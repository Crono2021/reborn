//! General-purpose metadata and streaming container obfuscation.
//!
//! Designed to work both for Usenet (NNTP/yEnc) uploads and for any other
//! destination (local files, object storage, HTTP/WebDAV, Telegram, pipes):
//!
//! * **Deterministic per-item metadata** ([`ObfuscationSeed`]): derives
//!   unlinkable random subjects, poster identities, domains, yEnc names and
//!   container UIDs from a private 256-bit job seed. Retries and resumes
//!   reproduce the exact same values without storing per-segment strings.
//! * **Streaming media header sanitization** ([`MediaSanitizer`],
//!   [`mkv::MkvSanitizer`], [`mp4::Mp4Sanitizer`]): strips identifying
//!   Matroska/WebM metadata (`Title`, `MuxingApp`, `WritingApp`, `DateUTC`,
//!   identifying `Tags`, random `SegmentUID`) and ISO BMFF MP4/MOV metadata
//!   (`meta`, `udta/meta`, `©xxx`, `XMP_`, etc.) *in-place* using exact-length
//!   `EBML Void` or ISO BMFF `free` boxes. Total file size, seek offsets
//!   (`SeekHead`/`Cues`, `stco`/`co64`), tracks (audio, video, subtitle
//!   metadata and flags), attachments (ASS fonts), chapters and media payloads
//!   (`Cluster`/`mdat`) remain 100% untouched — so direct NNTP streaming
//!   (Stremio, Nuvio, NZBDav, AltMount) works without any re-encoding or
//!   client-side decryption.

pub mod mkv;
pub mod mp4;
pub mod seed;

pub use mkv::{MkvSanitizer, SanitizeStats};
pub use mp4::{Mp4SanitizeStats, Mp4Sanitizer};
pub use seed::{ArticleMetadata, ObfuscationSeed, SeedError};

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read, Write};
use std::str::FromStr;

enum MediaInner {
    Detect { media_uid: [u8; 16], buf: Vec<u8> },
    Mkv(MkvSanitizer),
    Mp4(Mp4Sanitizer),
    Passthrough,
}

/// Unified streaming, exact-length container sanitizer that auto-detects
/// Matroska/WebM (`1A 45 DF A3`) and ISO BMFF MP4/M4V/M4A/MOV (`....ftyp`)
/// in the first 8 bytes and passes all other streams through untouched.
pub struct MediaSanitizer {
    inner: MediaInner,
}

impl MediaSanitizer {
    pub fn new(media_uid: [u8; 16]) -> Self {
        Self {
            inner: MediaInner::Detect {
                media_uid,
                buf: Vec::with_capacity(8),
            },
        }
    }

    pub fn stats(&self) -> SanitizeStats {
        match &self.inner {
            MediaInner::Mkv(m) => m.stats(),
            MediaInner::Mp4(m) => {
                let s = m.stats();
                SanitizeStats {
                    detected_mp4: s.detected_mp4,
                    mp4_boxes_cleared: s.boxes_cleared,
                    mp4_bytes_cleared: s.bytes_cleared,
                    ..Default::default()
                }
            }
            MediaInner::Detect { .. } | MediaInner::Passthrough => SanitizeStats::default(),
        }
    }

    /// Zero-copy fast path for callers holding a chunk of `len` bytes.
    pub fn try_advance_passthrough(&mut self, len: usize) -> bool {
        if len == 0 {
            return true;
        }
        match &mut self.inner {
            MediaInner::Detect { .. } => false,
            MediaInner::Mkv(m) => m.try_advance_passthrough(len),
            MediaInner::Mp4(m) => m.try_advance_passthrough(len),
            MediaInner::Passthrough => true,
        }
    }

    /// Processes `input` and appends sanitized bytes to `out`.
    pub fn push(&mut self, mut input: &[u8], out: &mut Vec<u8>) {
        if input.is_empty() {
            return;
        }
        if let MediaInner::Detect { media_uid, buf } = &mut self.inner {
            let need = 8usize.saturating_sub(buf.len()).min(input.len());
            buf.extend_from_slice(&input[..need]);
            input = &input[need..];

            if buf.len() >= 4 && buf[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
                let uid = *media_uid;
                let prefix = std::mem::take(buf);
                let mut mkv = MkvSanitizer::new(uid);
                mkv.push(&prefix, out);
                self.inner = MediaInner::Mkv(mkv);
            } else if buf.len() < 8 {
                return;
            } else if &buf[4..8] == b"ftyp" {
                let prefix = std::mem::take(buf);
                let mut mp4 = Mp4Sanitizer::new();
                mp4.push(&prefix, out);
                self.inner = MediaInner::Mp4(mp4);
            } else {
                out.extend_from_slice(buf);
                self.inner = MediaInner::Passthrough;
            }
        }
        if input.is_empty() {
            return;
        }
        match &mut self.inner {
            MediaInner::Detect { .. } => {}
            MediaInner::Mkv(m) => m.push(input, out),
            MediaInner::Mp4(m) => m.push(input, out),
            MediaInner::Passthrough => out.extend_from_slice(input),
        }
    }

    /// Flushes any trailing buffered header bytes at EOF.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        match &mut self.inner {
            MediaInner::Detect { buf, .. } => {
                out.extend_from_slice(buf);
                buf.clear();
                self.inner = MediaInner::Passthrough;
            }
            MediaInner::Mkv(m) => m.finish(out),
            MediaInner::Mp4(m) => m.finish(out),
            MediaInner::Passthrough => {}
        }
    }
}

/// Streams `reader` through [`MediaSanitizer`] (auto-detecting MKV/WebM and
/// MP4/MOV) into `writer` using a bounded 256 KiB buffer, writing directly
/// without an intermediate copy during passthrough regions.
pub fn sanitize_reader_to_writer<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    media_uid: [u8; 16],
) -> io::Result<(u64, SanitizeStats)> {
    let mut sanitizer = MediaSanitizer::new(media_uid);
    let mut in_buf = vec![0u8; 256 * 1024];
    let mut out_buf = Vec::new();
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut in_buf)?;
        if n == 0 {
            break;
        }
        if sanitizer.try_advance_passthrough(n) {
            writer.write_all(&in_buf[..n])?;
            total += n as u64;
            continue;
        }
        out_buf.clear();
        sanitizer.push(&in_buf[..n], &mut out_buf);
        if !out_buf.is_empty() {
            writer.write_all(&out_buf)?;
            total += out_buf.len() as u64;
        }
    }
    out_buf.clear();
    sanitizer.finish(&mut out_buf);
    if !out_buf.is_empty() {
        writer.write_all(&out_buf)?;
        total += out_buf.len() as u64;
    }
    Ok((total, sanitizer.stats()))
}

/// How strongly uploads are obfuscated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObfuscationProfile {
    /// Per-job random names and poster identity (D29/D32); conventional
    /// NNTP subjects and unmodified file bytes.
    Standard,
    /// Per-article random NNTP `Subject:`, `From:`, Message-ID domain and
    /// yEnc `name=`, plus optional in-place streaming MKV header sanitization.
    /// File payloads remain directly streamable over NNTP.
    #[default]
    Strong,
}

impl fmt::Display for ObfuscationProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => f.write_str("standard"),
            Self::Strong => f.write_str("strong"),
        }
    }
}

impl FromStr for ObfuscationProfile {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "standard" => Ok(Self::Standard),
            "strong" => Ok(Self::Strong),
            other => Err(format!(
                "unknown obfuscation profile '{other}' (expected 'standard' or 'strong')"
            )),
        }
    }
}

fn default_true() -> bool {
    true
}

/// Complete obfuscation policy for a transfer or standalone sanitization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObfuscationConfig {
    #[serde(default)]
    pub profile: ObfuscationProfile,
    /// Strip identifying container metadata (MKV `Info`/`Tags`) in-place
    /// without altering tracks, audio, subtitles, attachments or seek offsets.
    #[serde(default = "default_true")]
    pub sanitize_media: bool,
}

impl Default for ObfuscationConfig {
    fn default() -> Self {
        Self::strong()
    }
}

impl ObfuscationConfig {
    pub const fn strong() -> Self {
        Self {
            profile: ObfuscationProfile::Strong,
            sanitize_media: true,
        }
    }

    pub const fn standard() -> Self {
        Self {
            profile: ObfuscationProfile::Standard,
            sanitize_media: false,
        }
    }

    pub const fn is_per_article(&self) -> bool {
        matches!(self.profile, ObfuscationProfile::Strong)
    }

    pub const fn should_sanitize_media(&self) -> bool {
        self.sanitize_media
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_roundtrip() {
        assert_eq!(
            "strong".parse::<ObfuscationProfile>().unwrap(),
            ObfuscationProfile::Strong
        );
        assert_eq!(
            "STANDARD".parse::<ObfuscationProfile>().unwrap(),
            ObfuscationProfile::Standard
        );
        assert!("bogus".parse::<ObfuscationProfile>().is_err());
        assert_eq!(ObfuscationProfile::Strong.to_string(), "strong");
        assert_eq!(ObfuscationProfile::Standard.to_string(), "standard");
    }

    #[test]
    fn default_config_is_strong_with_media_sanitization() {
        let cfg = ObfuscationConfig::default();
        assert!(cfg.is_per_article());
        assert!(cfg.should_sanitize_media());
        let json = serde_json::to_string(&cfg).unwrap();
        let back: ObfuscationConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn empty_json_defaults_cleanly() {
        let cfg: ObfuscationConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg, ObfuscationConfig::strong());
    }

    #[test]
    fn media_sanitizer_autodetects_mp4_and_passthrough() {
        let mut mp4 = Vec::new();
        let ftyp = b"\x00\x00\x00\x14ftypisom\x00\x00\x02\x00isom";
        let meta = b"\x00\x00\x00\x18meta\x00\x00\x00\x00SECRET_TITLE";
        let moov_len = (8 + meta.len()) as u32;
        mp4.extend_from_slice(ftyp);
        mp4.extend_from_slice(&moov_len.to_be_bytes());
        mp4.extend_from_slice(b"moov");
        mp4.extend_from_slice(meta);

        let mut out = Vec::new();
        let (written, stats) = sanitize_reader_to_writer(&mp4[..], &mut out, [0x44; 16]).unwrap();
        assert_eq!(written as usize, mp4.len());
        assert_eq!(out.len(), mp4.len());
        assert!(stats.detected_mp4);
        assert!(!stats.detected_mkv);
        assert_eq!(stats.mp4_boxes_cleared, 1);
        assert!(!String::from_utf8_lossy(&out).contains("SECRET_TITLE"));

        // Very short non-media input (< 8 bytes) flushes verbatim on finish().
        let short = b"hi!";
        let mut out_short = Vec::new();
        let (w_short, st_short) =
            sanitize_reader_to_writer(&short[..], &mut out_short, [0x55; 16]).unwrap();
        assert_eq!(w_short, 3);
        assert_eq!(out_short, short);
        assert!(!st_short.detected_mkv && !st_short.detected_mp4);
    }
}
