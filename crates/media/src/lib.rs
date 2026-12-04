//! Shared media identification, container header probing (streaming & file),
//! language normalization, scoring and Palantir/tinyMediaManager naming engine.
//!
//! Pure Rust with zero Tauri, SQLite or HTTP dependencies so it can be shared
//! across `reborn-transfer`, `reborn-worker`, `reborn-coordinator`,
//! `reborn-cli` and the Tauri desktop renamer.

pub mod jmte;
pub mod lang;
pub mod naming;
pub mod parse;
pub mod probe;
pub mod score;

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Compiles `pattern` once per process. Patterns built from user data must be
/// escaped by callers, so a failure here is a programming error.
pub fn cached_regex(pattern: &str) -> Regex {
    static CACHE: LazyLock<Mutex<HashMap<String, Regex>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() > 4096 {
        cache.clear();
    }
    cache
        .entry(pattern.to_string())
        .or_insert_with(|| Regex::new(pattern).expect("valid regex"))
        .clone()
}

/// How the technical media metadata was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeSource {
    /// `<basename>-mediainfo.xml` next to the file.
    Xml,
    /// `libmediainfo` dynamic library.
    Library,
    /// Built-in container reader (file or streaming).
    Native,
    /// Nothing could be read.
    #[default]
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub codec: String,
    pub channels: i64,
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleTrack {
    pub language: String,
    pub forced: bool,
}

/// Technical details of a media file gathered from container headers or
/// MediaInfo (resolution, codecs, HDR, audio/subtitle tracks, duration and
/// embedded container title).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaProbeInfo {
    pub source: ProbeSource,
    pub width: i64,
    pub height: i64,
    pub video_codec: String,
    pub hdr_format: String,
    #[serde(default)]
    pub audio: Vec<AudioTrack>,
    #[serde(default)]
    pub subtitles: Vec<SubtitleTrack>,
    /// Total duration in whole seconds, when present in container Info/mvhd or MediaInfo.
    #[serde(default)]
    pub duration_secs: Option<u64>,
    /// Embedded container title (`Segment/Info/Title` in MKV, `©nam` in MP4,
    /// `General/Movie` in MediaInfo) — captured before sanitization as a fallback
    /// for random/obfuscated filenames.
    #[serde(default)]
    pub container_title: String,
    /// Canonical container extension detected from magic bytes or container
    /// header (`"mkv"`, `"webm"`, `"mp4"`, `"mov"`, ...), used when the source
    /// filename has no media extension.
    #[serde(default)]
    pub container_ext: String,
}

fn blur(v: i64) -> i64 {
    v + v / 100
}

impl MediaProbeInfo {
    /// `MediaFileHelper.getVideoFormat` (`720p`, `1080p`, `2160p`, ...).
    pub fn video_format(&self) -> String {
        let (w, h) = (self.width, self.height);
        if w == 0 || h == 0 {
            return String::new();
        }
        let table: &[(i64, i64, &str)] = &[
            (128, 96, "96p"),
            (160, 120, "120p"),
            (176, 144, "144p"),
            (256, 144, "144p"),
            (320, 240, "240p"),
            (352, 240, "240p"),
            (426, 240, "240p"),
            (480, 272, "288p"),
            (480, 360, "360p"),
            (640, 360, "360p"),
            (640, 480, "480p"),
            (720, 480, "480p"),
            (800, 480, "480p"),
            (853, 480, "480p"),
            (776, 592, "576p"),
            (960, 544, "540p"),
            (1280, 720, "720p"),
            (960, 720, "720p"),
            (1080, 720, "720p"),
            (1920, 1080, "1080p"),
            (1440, 1080, "1080p"),
            (1620, 1080, "1080p"),
            (1920, 1440, "1440p"),
            (2160, 1440, "1440p"),
            (2560, 1440, "1440p"),
            (3840, 2160, "2160p"),
            (3840, 1600, "2160p"),
            (4096, 2160, "2160p"),
            (4096, 1716, "2160p"),
            (3996, 2160, "2160p"),
        ];
        for (tw, th, name) in table {
            if w <= blur(*tw) && h <= blur(*th) {
                return (*name).to_string();
            }
        }
        "4320p".to_string()
    }

    pub fn audio_codec_list(&self) -> Vec<String> {
        self.audio.iter().map(|a| a.codec.clone()).collect()
    }

    pub fn audio_channel_list(&self) -> Vec<String> {
        self.audio
            .iter()
            .map(|a| format!("{}ch", a.channels))
            .collect()
    }

    pub fn audio_language_list(&self) -> Vec<String> {
        self.audio
            .iter()
            .filter(|a| !a.language.trim().is_empty())
            .map(|a| a.language.clone())
            .collect()
    }

    /// True if at least one technical field (video, audio, duration or title)
    /// was populated.
    pub fn has_any_data(&self) -> bool {
        self.width > 0
            || self.height > 0
            || !self.video_codec.is_empty()
            || !self.audio.is_empty()
            || self.duration_secs.is_some()
            || !self.container_title.is_empty()
    }
}

/// How an item's media identity (TMDB/TVDB id) was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchSource {
    /// Explicitly supplied at job import (CSV).
    Csv,
    /// Explicit `[tmdbid=...]` / `{tmdb-...}` tag in file name or folder.
    TmdbTag,
    /// Explicit `[tvdbid=...]` / `{tvdb-...}` tag in file name or folder.
    TvdbTag,
    /// Explicit IMDb `tt...` id in file name or folder.
    ImdbTag,
    /// Matched from cleaned file name.
    Filename,
    /// Matched from parent folder name.
    ParentFolder,
    /// Rescued from embedded container `Title` (`Segment/Info/Title` or MP4 `©nam`).
    ContainerTitle,
    /// Manually selected or overridden by an administrator/user.
    Manual,
    /// Could not be identified.
    #[default]
    Unidentified,
}

impl MatchSource {
    pub fn as_str(self) -> &'static str {
        match self {
            MatchSource::Csv => "csv",
            MatchSource::TmdbTag => "tmdbid_tag",
            MatchSource::TvdbTag => "tvdbid_tag",
            MatchSource::ImdbTag => "imdb_tag",
            MatchSource::Filename => "filename",
            MatchSource::ParentFolder => "parent_folder",
            MatchSource::ContainerTitle => "container_title",
            MatchSource::Manual => "manual",
            MatchSource::Unidentified => "unidentified",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "csv" => MatchSource::Csv,
            "tmdbid_tag" | "tmdb_tag" => MatchSource::TmdbTag,
            "tvdbid_tag" | "tvdb_tag" => MatchSource::TvdbTag,
            "imdb_tag" => MatchSource::ImdbTag,
            "filename" => MatchSource::Filename,
            "parent_folder" => MatchSource::ParentFolder,
            "container_title" | "mkv_title" => MatchSource::ContainerTitle,
            "manual" => MatchSource::Manual,
            "unidentified" => MatchSource::Unidentified,
            _ => return None,
        })
    }
}

/// Verification status of an automatic or manual identification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchStatus {
    #[default]
    Confirmed,
    NeedsReview,
    Unidentified,
}

impl MatchStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            MatchStatus::Confirmed => "confirmed",
            MatchStatus::NeedsReview => "needs_review",
            MatchStatus::Unidentified => "unidentified",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "confirmed" => MatchStatus::Confirmed,
            "needs_review" => MatchStatus::NeedsReview,
            "unidentified" => MatchStatus::Unidentified,
            _ => return None,
        })
    }
}
