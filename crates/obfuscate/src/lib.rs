//! General-purpose metadata and streaming container obfuscation.
//!
//! Designed to work both for Usenet (NNTP/yEnc) uploads and for any other
//! destination (local files, object storage, HTTP/WebDAV, Telegram, pipes):
//!
//! * **Deterministic per-item metadata** ([`ObfuscationSeed`]): derives
//!   unlinkable random subjects, poster identities, domains, yEnc names and
//!   container UIDs from a private 256-bit job seed. Retries and resumes
//!   reproduce the exact same values without storing per-segment strings.
//! * **Streaming media header sanitization** ([`mkv::MkvSanitizer`]): strips
//!   identifying Matroska/WebM metadata (`Title`, `MuxingApp`, `WritingApp`,
//!   `DateUTC`, identifying `Tags`) and randomizes `SegmentUID` *in-place*
//!   using exact-length `EBML Void` elements and recalculated `CRC-32`.
//!   Total file size, seek offsets (`SeekHead`/`Cues`), `Tracks` (audio,
//!   video, subtitle metadata and flags), `Attachments` (ASS fonts),
//!   `Chapters` and `Cluster` payloads remain 100% untouched — so direct
//!   NNTP streaming (Stremio, Nuvio, NZBDav, AltMount) works without any
//!   re-encoding or client-side decryption.

pub mod mkv;
pub mod seed;

pub use mkv::{MkvSanitizer, SanitizeStats, sanitize_reader_to_writer};
pub use seed::{ArticleMetadata, ObfuscationSeed, SeedError};

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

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
}
