//! Palantir's renamer patterns and tinyMediaManager 3.1.18's rules to turn
//! them into names (`MovieRenamer` / `TvShowRenamer`).
//!
//! The patterns are copied verbatim from Palantir's `data/movies.json` and
//! `data/tvShows.json`; the settings that change the output are the ones
//! those files set (colon replacement `-` for movies and empty for TV shows,
//! no space substitution, no ASCII replacement, specials in `Specials`).

use super::jmte::{self, Model, Value};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

/// `movies.json` → `renamerFilename`.
pub const MOVIE_FILENAME: &str = "${title} (${year}) (${movie.edition})  [tmdbid=${movie.tmdbId}] ${if movie.mediaInfoVideoFormat = \"2160p\"}4k${else}${videoFormat}${end} ${movie.videoHDRFormat} ${movie.mediaInfoAudioLanguageList} ${movie.mediaInfoAudioCodecList} ${movie.mediaInfoAudioChannelList} (${videoCodec}) (${filesize})";
// `movies.json` → `renamerPathname` is empty: movie folders are not renamed.
/// `tvShows.json` → `renamerTvShowFoldername`.
pub const TV_SHOW_FOLDER: &str = "${showTitle} (${showYear}) ${if tvShow.tvdbId = }[tmdbid=${tvShow.tmdbId}]${else}[tvdbid=${tvShow.tvdbId}]${end}";
/// `tvShows.json` → `renamerSeasonFoldername`.
pub const TV_SEASON_FOLDER: &str = "Temporada ${seasonNr} ${if episode.mediaInfoVideoFormat = \"2160p\"}4k${else}${videoFormat}${end}";
/// `tvShows.json` → `renamerFilename`.
pub const TV_FILENAME: &str = "${seasonNr2}x${episodeNr2} - ${title} ${if episode.mediaInfoVideoFormat = \"2160p\"}4k${else}${videoFormat}${end} ${episode.videoHDRFormat} ${episode.mediaInfoAudioLanguageList} ${episode.mediaInfoAudioCodecList} ${episode.mediaInfoAudioChannelList} (${videoCodec}) (${filesize})";

/// `movies.json` → `renamerColonReplacement`.
const MOVIE_COLON: &str = "-";
/// `tvShows.json` → `renamerColonReplacement`.
const TV_COLON: &str = "";
/// `tvShows.json` → `specialSeason`.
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
                // leak once: the table is static
                Box::leak(v.to_string().into_boxed_str()) as &'static str,
            )
        })
        .collect()
}

static MOVIE_PATTERNS: LazyLock<Vec<(Regex, Regex, &'static str)>> =
    LazyLock::new(|| compile_token_patterns(MOVIE_TOKENS));
static TV_PATTERNS: LazyLock<Vec<(Regex, Regex, &'static str)>> =
    LazyLock::new(|| compile_token_patterns(TV_TOKENS));

/// `morphTemplate`: short tokens (`${title}`) to model expressions
/// (`${movie.title}`), and single backslashes escaped.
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
    // escape single backslashes (not the ones escaping braces)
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

/// The renamers' `replaceInvalidCharacters` with a colon replacement.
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

/// The values a renamer template can use, keyed by model expression
/// (`movie.title`, `episode.season`, ...). Strings are cleaned like tmm's
/// `MovieRenamerModelAdaptor` / `TvShowRenamerModelAdaptor`.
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

/// Java's `String.trim()`: strips chars <= U+0020.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

/// `MovieRenamer.createDestination(template, movie, forFilename)` with
/// Palantir's movie settings.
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

/// `TvShowRenamer.cleanupDestination` with Palantir's TV settings (no space
/// substitution, no ASCII replacement).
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

/// `TvShowRenamer.createDestination(template, show)`: TV show folder.
pub fn tv_show_folder(template: &str, show: &Values) -> String {
    if template.trim().is_empty() {
        return String::new();
    }
    tv_cleanup(&jmte::render(&morph_tv(template), show))
}

/// `TvShowRenamer.getSeasonFoldername`.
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

/// `TvShowRenamer.isRecommended`.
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

/// `TvShowRenamer.createDestination(template, episodes)`: the episode file
/// name (without stacking marker and extension). `episodes` holds the
/// values of every episode in the file, sorted, each merged with the show
/// and season values.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn morph_palantir_movie_pattern() {
        let m = morph_movie(MOVIE_FILENAME);
        assert_eq!(
            m,
            "${movie.title} (${movie.year}) (${movie.edition})  [tmdbid=${movie.tmdbId}] ${if movie.mediaInfoVideoFormat = \"2160p\"}4k${else}${movie.mediaInfoVideoFormat}${end} ${movie.videoHDRFormat} ${movie.mediaInfoAudioLanguageList} ${movie.mediaInfoAudioCodecList} ${movie.mediaInfoAudioChannelList} (${movie.mediaInfoVideoCodec}) (${movie.videoFilesize;filesize})"
        );
        let t = morph_tv(TV_SHOW_FOLDER);
        assert_eq!(
            t,
            "${tvShow.title} (${tvShow.year}) ${if tvShow.tvdbId = }[tmdbid=${tvShow.tmdbId}]${else}[tvdbid=${tvShow.tvdbId}]${end}"
        );
        let t = morph_tv(TV_FILENAME);
        assert!(t.starts_with(
            "${episode.season;number(%02d)}x${episode.episode;number(%02d)} - ${episode.title} "
        ));
    }

    #[test]
    fn invalid_characters() {
        assert_eq!(
            replace_invalid_characters("Star Wars: Episode I", "-"),
            "Star Wars - Episode I"
        );
        assert_eq!(replace_invalid_characters("A:B", "-"), "A-B");
        assert_eq!(
            replace_invalid_characters("Star Wars: Episode I", ""),
            "Star Wars Episode I"
        );
        assert_eq!(
            replace_invalid_characters("What? \"Why\" <x>|*", "-"),
            "What Why x"
        );
    }

    #[test]
    fn recommended_palantir_patterns() {
        assert!(is_recommended(TV_SEASON_FOLDER, TV_FILENAME));
        assert!(!is_recommended("", "${title}"));
    }
}
