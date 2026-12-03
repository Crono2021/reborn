//! Technical details of a video file, gathered the way tinyMediaManager
//! 3.1.18 does it (`MediaFileHelper.gather*Information`) from a MediaInfo
//! snapshot.
//!
//! Where the snapshot comes from, in order:
//! 1. `<basename>-mediainfo.xml` next to the file (tmm reads it too);
//! 2. libmediainfo, loaded at run time ([`ffi`]); no Java, no tmm;
//! 3. a built-in Matroska / MP4 track reader ([`native`]) that fills the
//!    same keys MediaInfo would for the fields the renamer uses. It cannot
//!    see inside the bitstreams (DTS-HD, Atmos, HDR10+ ...), so its results
//!    are flagged as approximate in the UI.

pub mod ffi;
pub mod native;
pub mod xml;

use super::lang::parse_language_from_string;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    General,
    Video,
    Audio,
    Text,
    Other,
    Image,
    Menu,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::General,
        Kind::Video,
        Kind::Audio,
        Kind::Text,
        Kind::Other,
        Kind::Image,
        Kind::Menu,
    ];

    pub fn from_name(name: &str) -> Option<Kind> {
        Some(match name {
            "General" => Kind::General,
            "Video" => Kind::Video,
            "Audio" => Kind::Audio,
            "Text" => Kind::Text,
            "Other" => Kind::Other,
            "Image" => Kind::Image,
            "Menu" => Kind::Menu,
            _ => return None,
        })
    }
}

/// One stream: MediaInfo parameter names and values, in order.
pub type Track = Vec<(String, String)>;

/// `Map<StreamKind, List<Map<String, String>>>` as tmm keeps it.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    streams: HashMap<Kind, Vec<Track>>,
}

/// `MediaFileHelper.normalizeKey`.
pub fn normalize_key(key: &str) -> String {
    key.replace(['(', ')'], "")
        .replace(['/', '*', ':', '.'], "_")
        .to_lowercase()
}

/// Java `\p{Punct}`: ASCII punctuation.
fn strip_punct(s: &str) -> String {
    s.chars().filter(|c| !c.is_ascii_punctuation()).collect()
}

/// Java `Scanner.next()`: the first whitespace-separated token.
fn first_entry(s: &str) -> String {
    s.split_whitespace().next().unwrap_or("").to_string()
}

/// `MetadataUtil.parseInt`: digits only (other characters dropped).
fn parse_int(s: &str) -> i64 {
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

impl Snapshot {
    pub fn push(&mut self, kind: Kind, track: Track) {
        self.streams.entry(kind).or_default().push(track);
    }

    pub fn count(&self, kind: Kind) -> usize {
        self.streams.get(&kind).map_or(0, Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.streams.values().all(Vec::is_empty)
    }

    /// `MediaFileHelper.getMediaInfo`: first non-blank value of `keys`,
    /// compared by normalized key.
    pub fn get(&self, kind: Kind, n: usize, keys: &[&str]) -> String {
        let Some(track) = self.streams.get(&kind).and_then(|s| s.get(n)) else {
            return String::new();
        };
        let normalized: HashMap<String, &str> = track
            .iter()
            .map(|(k, v)| (normalize_key(k), v.as_str()))
            .collect();
        for key in keys {
            if let Some(v) = normalized.get(&normalize_key(key))
                && !v.trim().is_empty()
            {
                return v.to_string();
            }
        }
        String::new()
    }

    /// `MediaFileHelper.getMediaInfoContains`: `search` if any of `keys`
    /// (exact names) contains it, ignoring case.
    fn contains(&self, kind: Kind, n: usize, search: &str, keys: &[&str]) -> String {
        let Some(track) = self.streams.get(&kind).and_then(|s| s.get(n)) else {
            return String::new();
        };
        let needle = search.to_lowercase();
        for key in keys {
            // LinkedHashMap.put keeps the last value of a repeated key
            if let Some((_, v)) = track.iter().rev().find(|(k, _)| k == key)
                && !v.trim().is_empty()
                && v.to_lowercase().contains(&needle)
            {
                return search.to_string();
            }
        }
        String::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MiSource {
    /// `-mediainfo.xml` next to the file.
    Xml,
    /// libmediainfo.
    Library,
    /// Built-in container reader (approximate).
    Native,
    /// Nothing could be read.
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AudioStream {
    pub codec: String,
    pub channels: i64,
    pub language: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SubtitleStream {
    pub language: String,
    pub forced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MediaDetails {
    pub source: MiSource,
    pub width: i64,
    pub height: i64,
    pub video_codec: String,
    pub hdr_format: String,
    pub audio: Vec<AudioStream>,
    pub subtitles: Vec<SubtitleStream>,
}

impl Default for MediaDetails {
    fn default() -> Self {
        Self {
            source: MiSource::None,
            width: 0,
            height: 0,
            video_codec: String::new(),
            hdr_format: String::new(),
            audio: Vec::new(),
            subtitles: Vec::new(),
        }
    }
}

fn blur(v: i64) -> i64 {
    v + v / 100
}

impl MediaDetails {
    /// `MediaFileHelper.getVideoFormat`.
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

    /// `MediaFile.getAudioCodecList`.
    pub fn audio_codec_list(&self) -> Vec<String> {
        self.audio.iter().map(|a| a.codec.clone()).collect()
    }

    /// `MediaFile.getAudioChannelsList`.
    pub fn audio_channel_list(&self) -> Vec<String> {
        self.audio
            .iter()
            .map(|a| format!("{}ch", a.channels))
            .collect()
    }

    /// `MediaFile.getAudioLanguagesList` (blank languages skipped).
    pub fn audio_language_list(&self) -> Vec<String> {
        self.audio
            .iter()
            .filter(|a| !a.language.trim().is_empty())
            .map(|a| a.language.clone())
            .collect()
    }
}

/// `MediaFileHelper.parseChannelsAsInt`.
pub fn parse_channels(channels: &str) -> i64 {
    let mut highest = 0;
    for part in channels.split('/') {
        if part.to_lowercase().contains("object") {
            continue;
        }
        let p: String = part.chars().filter(|c| !c.is_ascii_alphabetic()).collect();
        let mut ch: i64 = 0;
        for s in p.split(|c: char| !c.is_ascii_digit()) {
            if !s.is_empty() {
                match s.parse::<i32>() {
                    Ok(v) => ch += i64::from(v),
                    Err(_) => return 0,
                }
            }
        }
        highest = highest.max(ch);
    }
    highest
}

/// `MediaFileHelper.gatherVideoInformation` / `gatherAudioInformation` /
/// `gatherSubtitleInformation` for the fields the renamer uses.
/// `basename` is the file name without extension (audio language fallback).
pub fn gather(
    snapshot: &Snapshot,
    basename: &str,
    is_disc_file: bool,
    source: MiSource,
) -> MediaDetails {
    let mut d = MediaDetails {
        source,
        ..Default::default()
    };

    // ---- video
    let mut height = parse_int(&snapshot.get(Kind::Video, 0, &["Height"]));
    let mut width = parse_int(&snapshot.get(Kind::Video, 0, &["Width"]));
    let mvc = snapshot.get(Kind::Video, 0, &["MultiView_Count"]);
    if mvc == "2" && width > 0 && height > 0 {
        let aspect = width as f32 / height as f32;
        if aspect > 3.0 {
            width /= 2;
        } else if aspect < 1.5 {
            height /= 2;
        }
    }
    d.width = width;
    d.height = height;

    let codec_id = snapshot.get(Kind::Video, 0, &["CodecID"]);
    let mut video_codec = snapshot.get(Kind::Video, 0, &["CodecID/Hint", "Format"]);
    if video_codec.to_lowercase().contains("microsoft") {
        video_codec = snapshot.get(Kind::Video, 0, &["Format"]);
    }
    if codec_id.eq_ignore_ascii_case("XVID") {
        video_codec = "XVID".to_string();
    }
    if video_codec.to_lowercase().contains("mpeg") {
        let version: String = snapshot
            .get(Kind::Video, 0, &["Format_Version"])
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        if let Ok(v) = version.parse::<i32>() {
            video_codec = format!("MPEG-{v}");
        }
    }
    let mut vc = first_entry(&video_codec);
    // MediaFile.setVideoCodec
    if vc.eq_ignore_ascii_case("avc") || vc.eq_ignore_ascii_case("x264") {
        vc = "h264".to_string();
    }
    if vc.eq_ignore_ascii_case("hevc") || vc.eq_ignore_ascii_case("x265") {
        vc = "h265".to_string();
    }
    d.video_codec = vc;
    d.hdr_format = snapshot.get(
        Kind::Video,
        0,
        &[
            "HDR_Format_Commercial",
            "HDR_Format_Compatibility",
            "HDR_Format",
        ],
    );

    // ---- audio
    let mut audio_count = parse_int(&snapshot.get(Kind::General, 0, &["AudioCount"])) as usize;
    if audio_count == 0 {
        audio_count = snapshot.count(Kind::Audio);
    }
    let ac_search = [
        "Format",
        "Format_Profile",
        "Format_Commercial",
        "Format_Commercial_IfAny",
        "CodecID",
        "Codec",
    ];
    for i in 0..audio_count.min(snapshot.count(Kind::Audio)) {
        let mut codec = snapshot.contains(Kind::Audio, i, "TrueHD", &ac_search);
        if codec.is_empty() {
            codec = snapshot.contains(Kind::Audio, i, "Atmos", &ac_search);
        }
        if codec.is_empty() {
            codec = snapshot.contains(Kind::Audio, i, "DTS", &ac_search);
        }
        if codec.is_empty() {
            codec = strip_punct(&snapshot.get(Kind::Audio, i, &["Format"]));
        }

        let add = snapshot.get(Kind::Audio, i, &["Format_AdditionalFeatures"]);
        if !add.is_empty() {
            if codec.eq_ignore_ascii_case("dts") {
                if add.starts_with("XLL") {
                    codec = if add.ends_with('X') {
                        "DTS-X"
                    } else {
                        "DTSHD-MA"
                    }
                    .to_string();
                }
                if add == "ES" {
                    codec = "DTS-ES".to_string();
                }
                if add == "XBR" {
                    codec = "DTSHD-HRA".to_string();
                }
            }
            if codec.eq_ignore_ascii_case("TrueHD") && add.eq_ignore_ascii_case("16-ch") {
                codec = "Atmos".to_string();
            }
        }

        let profile = snapshot.get(Kind::Audio, i, &["Format_Profile", "Format_profile"]);
        if !profile.is_empty() {
            if codec.eq_ignore_ascii_case("dts") {
                if profile.contains("ES") {
                    codec = "DTS-ES".to_string();
                }
                if profile.contains("HRA") {
                    codec = "DTSHD-HRA".to_string();
                }
                if profile.contains("MA") {
                    codec = "DTSHD-MA".to_string();
                }
                if profile.contains('X') {
                    codec = "DTS-X".to_string();
                }
            }
            if codec.eq_ignore_ascii_case("TrueHD") && profile.contains("Atmos") {
                codec = "Atmos".to_string();
            }
            if codec.eq_ignore_ascii_case("MPEG Audio") {
                let cid = snapshot.get(Kind::Audio, i, &["CodecID"]);
                if cid == "55"
                    || cid.eq_ignore_ascii_case("A_MPEG/L3")
                    || profile.eq_ignore_ascii_case("Layer 3")
                {
                    codec = "MP3".to_string();
                } else if cid.eq_ignore_ascii_case("A_MPEG/L2")
                    || profile.eq_ignore_ascii_case("Layer 2")
                {
                    codec = "MP2".to_string();
                }
            }
        }

        if codec.eq_ignore_ascii_case("ac3")
            || codec.eq_ignore_ascii_case("dts")
            || codec.eq_ignore_ascii_case("TrueHD")
        {
            let comm = snapshot
                .get(
                    Kind::Audio,
                    i,
                    &["Format_Commercial", "Format_Commercial_IfAny"],
                )
                .to_lowercase();
            if !comm.is_empty() {
                if comm.contains("master audio") {
                    codec = "DTSHD-MA".to_string();
                }
                if comm.contains("high resolution audio") {
                    codec = "DTSHD-HRA".to_string();
                }
                if comm.contains("extended")
                    || comm.contains("es matrix")
                    || comm.contains("es discrete")
                {
                    codec = "DTS-ES".to_string();
                }
                if comm.contains("atmos") {
                    codec = "Atmos".to_string();
                }
                if comm.contains("ex audio") {
                    codec = "AC3EX".to_string();
                }
            }
        }

        let mut ch = parse_channels(&snapshot.get(Kind::Audio, i, &["Channel(s)"]));
        let ch2 = parse_channels(&snapshot.get(Kind::Audio, i, &["Channel(s)_Original"]));
        if ch2 > ch {
            ch = ch2;
        }

        let lang = snapshot.get(Kind::Audio, i, &["Language", "Language/String"]);
        let language = if lang.is_empty() {
            if is_disc_file {
                String::new()
            } else {
                parse_language_from_string(&basename.to_lowercase())
            }
        } else {
            parse_language_from_string(&lang)
        };
        d.audio.push(AudioStream {
            codec,
            channels: ch,
            language,
        });
    }

    // ---- embedded subtitles
    let text_count = parse_int(&snapshot.get(Kind::General, 0, &["TextCount"])) as usize;
    let stream_count = parse_int(&snapshot.get(Kind::Text, 0, &["StreamCount"])) as usize;
    let subs = if text_count > 0 {
        text_count
    } else {
        stream_count
    };
    for i in 0..subs.min(snapshot.count(Kind::Text)) {
        let lang = snapshot.get(Kind::Text, i, &["Language", "Language/String"]);
        let forced = snapshot.get(Kind::Text, i, &["Forced"]);
        d.subtitles.push(SubtitleStream {
            language: parse_language_from_string(&lang),
            forced: forced.eq_ignore_ascii_case("true") || forced.eq_ignore_ascii_case("yes"),
        });
    }
    d
}

/// `MediaFileHelper.gatherSubtitleInformation(MediaFile)` for an external
/// subtitle file: language and forced flag from its base name.
pub fn external_subtitle(basename: &str) -> SubtitleStream {
    let mut short = basename.to_lowercase();
    let mut forced = false;
    if short.contains("forced") {
        forced = true;
        short = super::cached_regex(r"[!-/:-@\[-`{-~]*forced")
            .replace_all(&short, "")
            .into_owned();
    }
    SubtitleStream {
        language: parse_language_from_string(&short),
        forced,
    }
}

/// Reads the technical details of `path` (see the module docs for the
/// order of sources).
pub fn analyze(path: &Path) -> MediaDetails {
    let basename = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let is_disc = is_disc_file(&file_name);

    let xml_path = path.with_file_name(format!("{basename}-mediainfo.xml"));
    if let Some(snapshot) = xml::read(&xml_path, &file_name) {
        return gather(&snapshot, &basename, is_disc, MiSource::Xml);
    }
    if let Some(snapshot) = ffi::snapshot(path) {
        return gather(&snapshot, &basename, is_disc, MiSource::Library);
    }
    if let Some(snapshot) = native::snapshot(path) {
        return gather(&snapshot, &basename, is_disc, MiSource::Native);
    }
    MediaDetails {
        source: MiSource::None,
        ..Default::default()
    }
}

/// `MediaFile.isDiscFile` for the names the renamer may see.
pub fn is_disc_file(file_name: &str) -> bool {
    let l = file_name.to_lowercase();
    l == "video_ts.ifo"
        || l == "index.bdmv"
        || l == "hv000i01.ifo"
        || (l.starts_with("vts_") && (l.ends_with(".ifo") || l.ends_with(".vob")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(pairs: &[(&str, &str)]) -> Track {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn channels() {
        assert_eq!(parse_channels("6"), 6);
        assert_eq!(parse_channels("5.1ch"), 6);
        assert_eq!(parse_channels("8 / 6"), 8);
        assert_eq!(parse_channels("11 objects / 6 channels"), 6);
        assert_eq!(parse_channels("Object Based / 8"), 8);
        assert_eq!(parse_channels(""), 0);
    }

    #[test]
    fn formats() {
        let d = |w, h| {
            MediaDetails {
                width: w,
                height: h,
                ..Default::default()
            }
            .video_format()
        };
        assert_eq!(d(1920, 1080), "1080p");
        assert_eq!(d(1920, 800), "1080p");
        assert_eq!(d(3840, 2160), "2160p");
        assert_eq!(d(3840, 1604), "2160p");
        assert_eq!(d(1280, 536), "720p");
        assert_eq!(d(720, 576), "576p");
        assert_eq!(d(7680, 4320), "4320p");
        assert_eq!(d(0, 0), "");
    }

    #[test]
    fn audio_rules() {
        let mut s = Snapshot::default();
        s.push(
            Kind::Video,
            track(&[
                ("Width", "3840"),
                ("Height", "2160"),
                ("Format", "HEVC"),
                ("HDR_Format", "SMPTE ST 2086"),
                ("HDR_Format_Compatibility", "HDR10"),
            ]),
        );
        s.push(
            Kind::Audio,
            track(&[
                ("Format", "E-AC-3"),
                (
                    "Format_Commercial_IfAny",
                    "Dolby Digital Plus with Dolby Atmos",
                ),
                ("Channel(s)", "6"),
                ("Language", "es"),
            ]),
        );
        s.push(
            Kind::Audio,
            track(&[
                ("Format", "DTS"),
                ("Format_AdditionalFeatures", "XLL"),
                ("Channel(s)", "8"),
                ("Language", "en"),
            ]),
        );
        s.push(
            Kind::Audio,
            track(&[
                ("Format", "MLP FBA"),
                ("Format_Commercial_IfAny", "Dolby TrueHD with Dolby Atmos"),
                ("Format_AdditionalFeatures", "16-ch"),
                ("Channel(s)", "8"),
                ("Language", "en"),
            ]),
        );
        s.push(
            Kind::Audio,
            track(&[("Format", "AC-3"), ("Channel(s)", "2")]),
        );
        s.push(
            Kind::Audio,
            track(&[
                ("Format", "MPEG Audio"),
                ("Format_Profile", "Layer 3"),
                ("Channel(s)", "2"),
                ("Language", "ja"),
            ]),
        );
        s.push(Kind::Text, track(&[("Language", "es"), ("Forced", "Yes")]));
        s.push(Kind::General, track(&[("TextCount", "1")]));
        let d = gather(&s, "Movie.2020.castellano", false, MiSource::Library);
        assert_eq!(d.video_format(), "2160p");
        assert_eq!(d.video_codec, "h265");
        assert_eq!(d.hdr_format, "HDR10");
        // "Atmos" is searched before "DTS" in the E-AC-3 track
        assert_eq!(
            d.audio_codec_list(),
            vec!["Atmos", "DTSHD-MA", "Atmos", "AC3", "MP3"]
        );
        assert_eq!(
            d.audio_channel_list(),
            vec!["6ch", "8ch", "8ch", "2ch", "2ch"]
        );
        assert_eq!(
            d.audio_language_list(),
            vec!["spa", "eng", "eng", "spa", "jpn"]
        );
        assert_eq!(
            d.subtitles,
            vec![SubtitleStream {
                language: "spa".into(),
                forced: true
            }]
        );
    }

    #[test]
    fn video_codecs() {
        for (pairs, want) in [
            (vec![("Format", "AVC")], "h264"),
            (
                vec![("Format", "MPEG-4 Visual"), ("CodecID", "XVID")],
                "XVID",
            ),
            (
                vec![("Format", "MPEG Video"), ("Format_Version", "Version 2")],
                "MPEG-2",
            ),
            (
                vec![("Format", "VC-1"), ("CodecID/Hint", "Microsoft")],
                "VC-1",
            ),
            (vec![("Format", "AV1")], "AV1"),
        ] {
            let mut s = Snapshot::default();
            s.push(Kind::Video, track(&pairs));
            assert_eq!(gather(&s, "x", false, MiSource::Library).video_codec, want);
        }
    }

    #[test]
    fn external_subtitles() {
        assert_eq!(
            external_subtitle("Movie.2020.spa.forced"),
            SubtitleStream {
                language: "spa".into(),
                forced: true
            }
        );
        assert_eq!(
            external_subtitle("Movie.2020.english"),
            SubtitleStream {
                language: "eng".into(),
                forced: false
            }
        );
        assert_eq!(
            external_subtitle("Movie.2020"),
            SubtitleStream {
                language: "".into(),
                forced: false
            }
        );
    }
}
