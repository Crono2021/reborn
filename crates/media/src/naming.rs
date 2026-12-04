//! Palantir's renamer patterns and tinyMediaManager 3.1.18's rules to turn
//! them into canonical filenames (`MovieRenamer` / `TvShowRenamer`), plus
//! cross-platform filename safety validation.

use super::MediaProbeInfo;
use super::jmte::{self, Model, Value};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

/// `movies.json` → `renamerFilename`.
pub const MOVIE_FILENAME: &str = "${title} (${year}) (${movie.edition})  [tmdbid=${movie.tmdbId}] ${if movie.mediaInfoVideoFormat = \"2160p\"}4k${else}${videoFormat}${end} ${movie.videoHDRFormat} ${movie.mediaInfoAudioLanguageList} ${movie.mediaInfoAudioCodecList} ${movie.mediaInfoAudioChannelList} (${videoCodec}) (${filesize})";
/// `tvShows.json` → `renamerTvShowFoldername`.
pub const TV_SHOW_FOLDER: &str = "${showTitle} (${showYear}) ${if tvShow.tvdbId = }[tmdbid=${tvShow.tmdbId}]${else}[tvdbid=${tvShow.tvdbId}]${end}";
/// `tvShows.json` → `renamerSeasonFoldername`.
pub const TV_SEASON_FOLDER: &str = "Temporada ${seasonNr} ${if episode.mediaInfoVideoFormat = \"2160p\"}4k${else}${videoFormat}${end}";
/// `tvShows.json` → `renamerFilename`.
pub const TV_FILENAME: &str = "${seasonNr2}x${episodeNr2} - ${title} ${if episode.mediaInfoVideoFormat = \"2160p\"}4k${else}${videoFormat}${end} ${episode.videoHDRFormat} ${episode.mediaInfoAudioLanguageList} ${episode.mediaInfoAudioCodecList} ${episode.mediaInfoAudioChannelList} (${videoCodec}) (${filesize})";

const MOVIE_COLON: &str = "-";
const TV_COLON: &str = "";
const SPECIAL_SEASON: bool = true;

const MOVIE_TOKENS: &[(&str, &str)] = &[
    ("title", "movie.title"),
    ("originalTitle", "movie.originalTitle"),
    ("sorttitle", "movie.sortTitle"),
    ("year", "movie.year"),
    ("releaseDate", "movie.releaseDate;date(yyyy-MM-dd)"),
    ("titleSortable", "movie.titleSortable"),
    ("rating", "movie.rating.rating"),
    ("imdb", "movie.imdbId"),
    ("certification", "movie.certification"),
    ("language", "movie.spokenLanguages"),
    ("genres", "movie.genres"),
    ("genresAsString", "movie.genresAsString"),
    ("tags", "movie.tags"),
    ("actors", "movie.actors"),
    ("producers", "movie.producers"),
    ("directors", "movie.directors"),
    ("writers", "movie.writers"),
    ("videoCodec", "movie.mediaInfoVideoCodec"),
    ("videoFormat", "movie.mediaInfoVideoFormat"),
    ("videoResolution", "movie.mediaInfoVideoResolution"),
    ("videoBitDepth", "movie.mediaInfoVideoBitDepth"),
    ("audioCodec", "movie.mediaInfoAudioCodec"),
    ("audioCodecList", "movie.mediaInfoAudioCodecList"),
    ("audioCodecsAsString", "movie.mediaInfoAudioCodecList;array"),
    ("audioChannels", "movie.mediaInfoAudioChannels"),
    ("audioChannelList", "movie.mediaInfoAudioChannelList"),
    (
        "audioChannelsAsString",
        "movie.mediaInfoAudioChannelList;array",
    ),
    ("audioLanguage", "movie.mediaInfoAudioLanguage"),
    ("audioLanguageList", "movie.mediaInfoAudioLanguageList"),
    (
        "audioLanguagesAsString",
        "movie.mediaInfoAudioLanguageList;array",
    ),
    (
        "subtitleLanguageList",
        "movie.mediaInfoSubtitleLanguageList",
    ),
    (
        "subtitleLanguagesAsString",
        "movie.mediaInfoSubtitleLanguageList;array",
    ),
    ("3Dformat", "movie.video3DFormat"),
    ("hdr", "movie.videoHDRFormat"),
    ("filesize", "movie.videoFilesize;filesize"),
    ("mediaSource", "movie.mediaSource"),
    ("edition", "movie.edition"),
    ("parent", "movie.parent"),
    ("note", "movie.note"),
];

const TV_TOKENS: &[(&str, &str)] = &[
    ("showTitle", "tvShow.title"),
    ("showOriginalTitle", "tvShow.originalTitle"),
    ("showTitleSortable", "tvShow.titleSortable"),
    ("showYear", "tvShow.year"),
    ("parent", "tvShow.parent"),
    ("showNote", "tvShow.note"),
    ("seasonName", "season.title"),
    ("episodeNr", "episode.episode"),
    ("episodeNr2", "episode.episode;number(%02d)"),
    ("episodeNrDvd", "episode.dvdEpisode"),
    ("episodeNrDvd2", "episode.dvdEpisode;number(%02d)"),
    ("seasonNr", "episode.season;number(%d)"),
    ("seasonNr2", "episode.season;number(%02d)"),
    ("seasonNrDvd", "episode.dvdSeason;number(%d)"),
    ("seasonNrDvd2", "episode.dvdSeason;number(%02d)"),
    ("title", "episode.title"),
    ("originalTitle", "episode.originalTitle"),
    ("titleSortable", "episode.titleSortable"),
    ("year", "episode.year"),
    ("airedDate", "episode.firstAired;date(yyyy-MM-dd)"),
    ("videoCodec", "episode.mediaInfoVideoCodec"),
    ("videoFormat", "episode.mediaInfoVideoFormat"),
    ("videoResolution", "episode.mediaInfoVideoResolution"),
    ("videoBitDepth", "episode.mediaInfoVideoBitDepth"),
    ("audioCodec", "episode.mediaInfoAudioCodec"),
    ("audioCodecList", "episode.mediaInfoAudioCodecList"),
    (
        "audioCodecsAsString",
        "episode.mediaInfoAudioCodecList;array",
    ),
    ("audioChannels", "episode.mediaInfoAudioChannels"),
    ("audioChannelList", "episode.mediaInfoAudioChannelList"),
    (
        "audioChannelsAsString",
        "episode.mediaInfoAudioChannelList;array",
    ),
    ("audioLanguage", "episode.mediaInfoAudioLanguage"),
    ("audioLanguageList", "episode.mediaInfoAudioLanguageList"),
    (
        "audioLanguagesAsString",
        "episode.mediaInfoAudioLanguageList;array",
    ),
    (
        "subtitleLanguageList",
        "episode.mediaInfoSubtitleLanguageList",
    ),
    (
        "subtitleLanguagesAsString",
        "episode.mediaInfoSubtitleLanguageList;array",
    ),
    ("3Dformat", "episode.video3DFormat"),
    ("hdr", "episode.videoHDRFormat"),
    ("filesize", "episode.videoFilesize;filesize"),
    ("mediaSource", "episode.mediaSource"),
    ("note", "episode.note"),
];

fn compile_token_patterns(tokens: &[(&str, &str)]) -> Vec<(Regex, Regex, &'static str)> {
    tokens
        .iter()
        .map(|(k, v)| {
            let k = regex::escape(k);
            (
                Regex::new(&format!(r"(?i)\$\{{{k}([^a-zA-Z0-9])")).expect("token regex"),
                Regex::new(&format!(r"(?i)\$\{{(.*?),{k}([^a-zA-Z0-9])")).expect("token regex"),
                Box::leak(v.to_string().into_boxed_str()) as &'static str,
            )
        })
        .collect()
}

static MOVIE_PATTERNS: LazyLock<Vec<(Regex, Regex, &'static str)>> =
    LazyLock::new(|| compile_token_patterns(MOVIE_TOKENS));
static TV_PATTERNS: LazyLock<Vec<(Regex, Regex, &'static str)>> =
    LazyLock::new(|| compile_token_patterns(TV_TOKENS));

fn morph(template: &str, patterns: &[(Regex, Regex, &'static str)]) -> String {
    let mut t = template.to_string();
    for (plain, _, value) in patterns {
        t = plain
            .replace_all(&t, |c: &regex::Captures| format!("${{{value}{}", &c[1]))
            .into_owned();
    }
    for (_, cond, value) in patterns {
        t = cond
            .replace_all(&t, |c: &regex::Captures| {
                format!("${{{},{value}{}", &c[1], &c[2])
            })
            .into_owned();
    }
    let chars: Vec<char> = t.chars().collect();
    let mut out = String::with_capacity(t.len());
    for (i, c) in chars.iter().enumerate() {
        out.push(*c);
        if *c == '\\' && !matches!(chars.get(i + 1), Some('{') | Some('}')) {
            out.push('\\');
        }
    }
    out
}

pub fn morph_movie(template: &str) -> String {
    morph(template, &MOVIE_PATTERNS)
}

pub fn morph_tv(template: &str) -> String {
    morph(template, &TV_PATTERNS)
}

pub fn replace_invalid_characters(source: &str, colon: &str) -> String {
    let result = if colon == "-" {
        source.replace(": ", " - ").replace(':', "-")
    } else {
        source.replace(':', colon)
    };
    result
        .chars()
        .filter(|c| !matches!(c, '"' | ':' | '<' | '>' | '|' | '?' | '*'))
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct Values {
    map: HashMap<String, Value>,
    colon: &'static str,
}

impl Values {
    pub fn movie() -> Self {
        Self {
            map: HashMap::new(),
            colon: MOVIE_COLON,
        }
    }
    pub fn tv() -> Self {
        Self {
            map: HashMap::new(),
            colon: TV_COLON,
        }
    }
    pub fn set(&mut self, key: &str, v: Value) -> &mut Self {
        self.map.insert(key.to_string(), v);
        self
    }
    pub fn merged(&self, other: &Values) -> Values {
        let mut v = self.clone();
        for (k, val) in &other.map {
            v.map.insert(k.clone(), val.clone());
        }
        v
    }
}

impl Model for Values {
    fn value(&self, expression: &str, token_text: &str) -> Value {
        match self.map.get(expression) {
            Some(Value::Str(s)) => {
                let mut s = replace_invalid_characters(s, self.colon);
                if !token_text.contains("parent") {
                    s = s.replace(['/', '\\'], " ");
                }
                Value::Str(s)
            }
            Some(v) => v.clone(),
            None => Value::Null,
        }
    }
}

fn regex(re: &str) -> Regex {
    super::cached_regex(re)
}

static EMPTY_PARENS: LazyLock<Regex> = LazyLock::new(|| regex(r"\( ?\)"));
static EMPTY_BRACKETS: LazyLock<Regex> = LazyLock::new(|| regex(r"\[ ?\]"));
static EMPTY_BRACES: LazyLock<Regex> = LazyLock::new(|| regex(r"\{ ?\}"));
static MULTI_SPACE: LazyLock<Regex> = LazyLock::new(|| regex(" +"));

fn remove_empty_brackets(s: &str) -> String {
    let s = EMPTY_PARENS.replace_all(s, "");
    let s = EMPTY_BRACKETS.replace_all(&s, "");
    EMPTY_BRACES.replace_all(&s, "").into_owned()
}

fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

pub fn movie_destination(template: &str, values: &Values, for_filename: bool) -> String {
    let mut d = jmte::render(&morph_movie(template), values);
    d = remove_empty_brackets(&d);
    if cfg!(windows) {
        if !for_filename {
            d = regex(r"\s+\\").replace_all(&d, "\\").into_owned();
            d = regex(r"\\\s+").replace_all(&d, "\\").into_owned();
            d = regex(r"[ .\-_]+\\").replace_all(&d, "\\").into_owned();
        }
        d = regex(r"\\{2,}").replace_all(&d, "\\").into_owned();
        d = regex(r"^\\").replace(&d, "").into_owned();
    } else {
        if !for_filename {
            d = regex(r"\s+/").replace_all(&d, "/").into_owned();
            d = regex(r"/\s+").replace_all(&d, "/").into_owned();
            d = regex(r"[ .\-_]+/").replace_all(&d, "/").into_owned();
        }
        d = regex("/{2,}").replace_all(&d, "/").into_owned();
        d = regex("^/").replace(&d, "").into_owned();
    }
    if for_filename {
        d = d.replace(['/', '\\'], " ");
    }
    d = java_trim(&MULTI_SPACE.replace_all(&d, " ")).to_string();
    d = regex(r"^[ .\-]+").replace(&d, "").into_owned();
    d = regex(r"[ .\-_]+$").replace(&d, "").into_owned();
    d = d.replace(": ", " - ").replace(':', "-");
    java_trim(&d).to_string()
}

fn tv_cleanup(destination: &str) -> String {
    let mut d = remove_empty_brackets(destination);
    if cfg!(windows) {
        d = regex(r"\\{2,}").replace_all(&d, "\\").into_owned();
        d = regex(r"^\\").replace(&d, "").into_owned();
        d = regex(r"\s+\\").replace_all(&d, "\\").into_owned();
        d = regex(r"\\\s+").replace_all(&d, "\\").into_owned();
        d = regex(r"[ .\-_]+\\").replace_all(&d, "\\").into_owned();
    } else {
        d = regex("/{2,}").replace_all(&d, "/").into_owned();
        d = regex("^/").replace(&d, "").into_owned();
        d = regex(r"\s+/").replace_all(&d, "/").into_owned();
        d = regex(r"/\s+").replace_all(&d, "/").into_owned();
        d = regex(r"[ .\-_]+/").replace_all(&d, "/").into_owned();
    }
    d = java_trim(&d).to_string();
    d = java_trim(&MULTI_SPACE.replace_all(&d, " ")).to_string();
    d = regex(r"^[ .\-_]+").replace(&d, "").into_owned();
    d = regex(r"[ .\-_]+$").replace(&d, "").into_owned();
    d = d.replace(": ", " - ").replace(':', "-");
    java_trim(&d).to_string()
}

pub fn tv_show_folder(template: &str, show: &Values) -> String {
    if template.trim().is_empty() {
        return String::new();
    }
    tv_cleanup(&jmte::render(&morph_tv(template), show))
}

pub fn tv_season_folder(
    template: &str,
    file_template: &str,
    season: i64,
    episode: &Values,
) -> String {
    let name = if season == 0 && SPECIAL_SEASON {
        "Specials".to_string()
    } else if template.trim().is_empty() {
        String::new()
    } else {
        tv_cleanup(&jmte::render(&morph_tv(template), episode))
    };
    if name.trim().is_empty() && !is_recommended(template, file_template) {
        return format!("Season {season}");
    }
    name
}

const SEASON_NUMBERS: [&str; 4] = ["seasonNr", "seasonNr2", "seasonNrDvd", "seasonNrDvd2"];
const EPISODE_NUMBERS: [&str; 4] = ["episodeNr", "episodeNr2", "episodeNrDvd", "episodeNrDvd2"];
const EPISODE_TITLES: [&str; 2] = ["title", "titleSortable"];

static EP_DELIMITER: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)([ \t\n\x0B\f\r]?(folge|episode|[epx]+)[ \t\n\x0B\f\r]?)\$\{.*?\}")
});
static SE_DELIMITER: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)((staffel|season|s)[ \t\n\x0B\f\r]?)\$\{.*?\}"));

fn contains_token(template: &str, token: &str) -> bool {
    regex(&format!(r"\$\{{{}[\}};]", regex::escape(token))).is_match(template)
}

fn token_from_template(template: &str, tokens: &[&str]) -> Option<String> {
    tokens
        .iter()
        .find(|t| contains_token(template, t))
        .map(|t| t.to_string())
}

fn count(pattern: &str, values: &[&str]) -> usize {
    values.iter().filter(|v| contains_token(pattern, v)).count()
}

fn pattern_pos(pattern: &str, values: &[&str]) -> i64 {
    let mut pos = -1;
    for v in values {
        if contains_token(pattern, v) {
            pos = pattern.find(v).map(|p| p as i64).unwrap_or(-1);
        }
    }
    pos
}

pub fn is_recommended(season_pattern: &str, file_pattern: &str) -> bool {
    let ep_cnt = count(file_pattern, &EPISODE_NUMBERS);
    let title_cnt = count(file_pattern, &EPISODE_TITLES);
    let se_cnt = count(file_pattern, &SEASON_NUMBERS);
    let se_folder_cnt = count(season_pattern, &SEASON_NUMBERS);
    if ep_cnt != 1
        || title_cnt != 1
        || se_cnt > 1
        || se_folder_cnt > 1
        || se_cnt + se_folder_cnt == 0
    {
        return false;
    }
    let ep_pos = pattern_pos(file_pattern, &EPISODE_NUMBERS);
    let se_pos = pattern_pos(file_pattern, &SEASON_NUMBERS);
    let title_pos = pattern_pos(file_pattern, &EPISODE_TITLES);
    if se_pos > ep_pos {
        return false;
    }
    !(title_cnt == 1 && se_cnt == 1 && title_pos < ep_pos && title_pos > se_pos)
}

pub fn tv_episode_filename(template: &str, episodes: &[Values]) -> String {
    if template.trim().is_empty() || episodes.is_empty() {
        return String::new();
    }
    let render = |t: &str, v: &Values| jmte::render(&morph_tv(t), v);
    let destination = if episodes.len() == 1 {
        render(template, &episodes[0])
    } else {
        let mut dest = template.to_string();
        let mut loop_numbers = String::new();
        if let Some(season_token) = token_from_template(&dest, &SEASON_NUMBERS) {
            let part = match SE_DELIMITER.find(&dest) {
                Some(m) => m.as_str().to_string(),
                None => regex(&format!(r"\$\{{{}.*?\}}", regex::escape(&season_token)))
                    .find(&dest)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default(),
            };
            loop_numbers.push_str(&part);
        }
        if let Some(episode_token) = token_from_template(&dest, &EPISODE_NUMBERS) {
            let part = match EP_DELIMITER.find(&dest) {
                Some(m) => m.as_str().to_string(),
                None => regex(&format!(r"\$\{{{}.*?\}}", regex::escape(&episode_token)))
                    .find(&dest)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default(),
            };
            loop_numbers.push_str(&part);
        }
        let loop_numbers = java_trim(&loop_numbers).to_string();
        let mut parts = String::new();
        for ep in episodes {
            parts.push(' ');
            parts.push_str(&render(&loop_numbers, ep));
        }
        if !loop_numbers.is_empty() {
            dest = dest.replace(&loop_numbers, &parts);
        }

        let mut loop_titles = String::new();
        if let Some(title_token) = token_from_template(template, &EPISODE_TITLES)
            && let Some(m) =
                regex(&format!(r"(?i)\$\{{{}.*?\}}", regex::escape(&title_token))).find(template)
        {
            loop_titles.push_str(m.as_str());
        }
        let loop_titles = java_trim(&loop_titles).to_string();
        let mut parts = String::new();
        for ep in episodes {
            let part = render(&loop_titles, ep);
            if !parts.trim().is_empty() {
                parts.push_str(" -");
            }
            parts.push(' ');
            parts.push_str(&part);
        }
        if !loop_titles.trim().is_empty() {
            dest = dest.replace(&loop_titles, &parts);
        }
        render(&dest, &episodes[0])
    };
    tv_cleanup(&destination)
}

/// Convenience builder for a Palantir-style movie filename (including `.ext` if
/// non-empty) from coordinator/worker metadata + probed technical details.
#[allow(clippy::too_many_arguments)]
pub fn format_palantir_movie(
    title: &str,
    year: Option<i32>,
    edition: &str,
    tmdb_id: i64,
    probe: Option<&MediaProbeInfo>,
    fallback_format: &str,
    fallback_langs: &[String],
    file_size: u64,
    ext: &str,
) -> String {
    let mut v = Values::movie();
    v.set("movie.title", Value::Str(title.to_string()))
        .set("movie.year", Value::Int(i64::from(year.unwrap_or(0))))
        .set("movie.edition", Value::Str(edition.to_string()))
        .set("movie.tmdbId", Value::Int(tmdb_id))
        .set("movie.videoFilesize", Value::Int(file_size as i64));

    let vfmt = probe
        .map(MediaProbeInfo::video_format)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_format.to_string());
    v.set("movie.mediaInfoVideoFormat", Value::Str(vfmt));

    if let Some(p) = probe {
        v.set(
            "movie.mediaInfoVideoCodec",
            Value::Str(p.video_codec.clone()),
        )
        .set("movie.videoHDRFormat", Value::Str(p.hdr_format.clone()))
        .set(
            "movie.mediaInfoAudioCodecList",
            Value::List(p.audio_codec_list()),
        )
        .set(
            "movie.mediaInfoAudioChannelList",
            Value::List(p.audio_channel_list()),
        );
        let langs = p.audio_language_list();
        v.set(
            "movie.mediaInfoAudioLanguageList",
            Value::List(if langs.is_empty() {
                fallback_langs.to_vec()
            } else {
                langs
            }),
        );
    } else if !fallback_langs.is_empty() {
        v.set(
            "movie.mediaInfoAudioLanguageList",
            Value::List(fallback_langs.to_vec()),
        );
    }

    let base = movie_destination(MOVIE_FILENAME, &v, true);
    let ext = ext.trim_start_matches('.');
    if base.is_empty() || ext.is_empty() {
        base
    } else {
        format!("{base}.{ext}")
    }
}

/// Convenience builder for a Palantir-style TV episode filename (including `.ext`
/// if non-empty).
#[allow(clippy::too_many_arguments)]
pub fn format_palantir_episode(
    show_title: &str,
    show_year: Option<i32>,
    tmdb_id: i64,
    season: i64,
    episode: i64,
    episode_title: &str,
    probe: Option<&MediaProbeInfo>,
    fallback_format: &str,
    fallback_langs: &[String],
    file_size: u64,
    ext: &str,
) -> String {
    let mut show = Values::tv();
    show.set("tvShow.title", Value::Str(show_title.to_string()))
        .set("tvShow.year", Value::Int(i64::from(show_year.unwrap_or(0))))
        .set("tvShow.tmdbId", Value::Int(tmdb_id));
    let mut ep = Values::tv();
    ep.set("episode.season", Value::Int(season))
        .set("episode.episode", Value::Int(episode))
        .set("episode.title", Value::Str(episode_title.to_string()))
        .set("episode.videoFilesize", Value::Int(file_size as i64));

    let vfmt = probe
        .map(MediaProbeInfo::video_format)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_format.to_string());
    ep.set("episode.mediaInfoVideoFormat", Value::Str(vfmt));

    if let Some(p) = probe {
        ep.set(
            "episode.mediaInfoVideoCodec",
            Value::Str(p.video_codec.clone()),
        )
        .set("episode.videoHDRFormat", Value::Str(p.hdr_format.clone()))
        .set(
            "episode.mediaInfoAudioCodecList",
            Value::List(p.audio_codec_list()),
        )
        .set(
            "episode.mediaInfoAudioChannelList",
            Value::List(p.audio_channel_list()),
        );
        let langs = p.audio_language_list();
        ep.set(
            "episode.mediaInfoAudioLanguageList",
            Value::List(if langs.is_empty() {
                fallback_langs.to_vec()
            } else {
                langs
            }),
        );
    } else if !fallback_langs.is_empty() {
        ep.set(
            "episode.mediaInfoAudioLanguageList",
            Value::List(fallback_langs.to_vec()),
        );
    }

    let merged = show.merged(&ep);
    let base = tv_episode_filename(TV_FILENAME, &[merged]);
    let ext = ext.trim_start_matches('.');
    if base.is_empty() || ext.is_empty() {
        base
    } else {
        format!("{base}.{ext}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioTrack, ProbeSource};

    #[test]
    fn formats_palantir_movie_and_episode() {
        let probe = MediaProbeInfo {
            source: ProbeSource::Native,
            width: 3840,
            height: 1600,
            video_codec: "h265".into(),
            hdr_format: "HDR10".into(),
            audio: vec![
                AudioTrack {
                    codec: "EAC3".into(),
                    channels: 6,
                    language: "spa".into(),
                },
                AudioTrack {
                    codec: "DTSHD-MA".into(),
                    channels: 8,
                    language: "eng".into(),
                },
            ],
            subtitles: vec![],
            duration_secs: Some(9300),
            container_title: String::new(),
            container_ext: "mkv".into(),
        };
        let name = format_palantir_movie(
            "Dune: Parte dos",
            Some(2024),
            "",
            693134,
            Some(&probe),
            "",
            &[],
            18_420_000_000,
            "mkv",
        );
        assert_eq!(
            name,
            "Dune - Parte dos (2024) [tmdbid=693134] 4k HDR10 [spa, eng] [EAC3, DTSHD-MA] [6ch, 8ch] (h265) (18,42 G).mkv"
        );
        let ep = format_palantir_episode(
            "Dark",
            Some(2017),
            70523,
            2,
            4,
            "Los viajeros",
            Some(&probe),
            "",
            &[],
            3_120_000_000,
            "mkv",
        );
        assert_eq!(
            ep,
            "02x04 - Los viajeros 4k HDR10 [spa, eng] [EAC3, DTSHD-MA] [6ch, 8ch] (h265) (3,12 G).mkv"
        );
    }

    #[test]
    fn palantir_decimal_gb_and_omitted_audio_langs() {
        // Multi-audio with decimal SI GB rounding (10^9) matching Palantir/tmm.
        let multi = MediaProbeInfo {
            source: ProbeSource::Native,
            width: 1920,
            height: 1080,
            video_codec: "h264".into(),
            hdr_format: String::new(),
            audio: vec![
                AudioTrack {
                    codec: "TrueHD".into(),
                    channels: 1,
                    language: "ita".into(),
                },
                AudioTrack {
                    codec: "AC3".into(),
                    channels: 2,
                    language: "spa".into(),
                },
            ],
            subtitles: vec![],
            duration_secs: None,
            container_title: String::new(),
            container_ext: "mkv".into(),
        };
        assert_eq!(
            format_palantir_movie(
                "Matrimonio a la italiana",
                Some(1964),
                "",
                49687,
                Some(&multi),
                "",
                &[],
                12_109_902_131,
                "mkv",
            ),
            "Matrimonio a la italiana (1964) [tmdbid=49687] 1080p [ita, spa] [TrueHD, AC3] [1ch, 2ch] (h264) (12,11 G).mkv"
        );

        // Missing audio language metadata omits empty [] brackets cleanly.
        let no_lang = MediaProbeInfo {
            source: ProbeSource::Native,
            width: 1920,
            height: 1080,
            video_codec: "h264".into(),
            hdr_format: String::new(),
            audio: vec![AudioTrack {
                codec: "AC3".into(),
                channels: 6,
                language: String::new(),
            }],
            subtitles: vec![],
            duration_secs: None,
            container_title: String::new(),
            container_ext: "mkv".into(),
        };
        assert_eq!(
            format_palantir_movie(
                "Viaje al centro de la Tierra",
                Some(2008),
                "",
                88751,
                Some(&no_lang),
                "",
                &[],
                4_320_479_957,
                "mkv",
            ),
            "Viaje al centro de la Tierra (2008) [tmdbid=88751] 1080p [AC3] [6ch] (h264) (4,32 G).mkv"
        );
    }
}
