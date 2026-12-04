//! Media filename and folder path parsing: titles, years, explicit IDs
//! (`[tmdbid=...]`, `{tmdb-...}`, `[tvdbid=...]`, `tt...`), editions,
//! stacking markers, Spanish/multi-language season folders, generic folder
//! filtering, episode detection and batch series resolution (absolute
//! numbering + title matching + date matching).

use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

fn re(s: &str) -> Regex {
    super::cached_regex(s)
}

/// `ParserUtils.DELIMITER` as a regex character class.
const DELIMITER: &str = r"[\[\](){} _,.\-]";

fn split_delims(s: &str) -> Vec<String> {
    s.split(|c: char| "[\\](){} _,.-".contains(c))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// Known media / container / subtitle extensions stripped from filenames before
/// parsing (so an extensionless name like `Alien.1979` does not lose `.1979`).
pub const KNOWN_MEDIA_EXTENSIONS: &[&str] = &[
    "3gp", "asf", "asx", "avc", "avi", "bdmv", "bin", "bivx", "braw", "dat", "disc", "divx", "dv",
    "dvr-ms", "evo", "fli", "flv", "h264", "h265", "ifo", "img", "iso", "m2ts", "m2v", "m4v",
    "mk3d", "mkv", "mov", "mp4", "mpeg", "mpg", "mt2s", "mts", "nrg", "nsv", "nuv", "ogm", "pva",
    "qt", "rm", "rmvb", "strm", "svq3", "ts", "ty", "viv", "vob", "vp3", "webm", "wmv", "xvid",
    "srt", "ass", "ssa", "sub", "sup", "pgs", "vtt", "idx", "smi",
];

pub fn strip_media_extension(filename: &str) -> &str {
    if let Some((stem, ext)) = filename.rsplit_once('.')
        && !stem.is_empty()
        && KNOWN_MEDIA_EXTENSIONS
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    {
        return stem;
    }
    filename
}

/// Technical & release stopwords (tmm 3.1.18 base + modern HDR/x265/AV1 +
/// common Spanish release tags).
const STOPWORDS: &[&str] = &[
    "1080",
    "1080i",
    "1080p",
    "2160",
    "2160i",
    "2160p",
    "3d",
    "4k",
    "480i",
    "480p",
    "576i",
    "576p",
    "720",
    "720i",
    "720p",
    "8bit",
    "10bit",
    "12bit",
    "aac",
    "ac3",
    "ac3ld",
    "ac3md",
    "aoe",
    "atmos",
    "av1",
    "avc",
    "bd5",
    "bdremux",
    "bdrip",
    "blueray",
    "bluray",
    "blurayrip",
    "brip",
    "brrip",
    "cam",
    "cast",
    "castellano",
    "cd1",
    "cd2",
    "cd3",
    "cd4",
    "cd5",
    "cd6",
    "cd7",
    "cd8",
    "cd9",
    "complete",
    "custom",
    "dc",
    "dd5",
    "ddp",
    "ddp2",
    "ddp5",
    "disc1",
    "disc2",
    "disc3",
    "disc4",
    "disc5",
    "disc6",
    "disc7",
    "disc8",
    "disc9",
    "divx",
    "divx5",
    "dl",
    "docu",
    "dovi",
    "dsr",
    "dsrip",
    "dts",
    "dtshd",
    "dtv",
    "dual",
    "dubbed",
    "dutch",
    "dv",
    "dvd",
    "dvd1",
    "dvd2",
    "dvd3",
    "dvd4",
    "dvd5",
    "dvd6",
    "dvd7",
    "dvd8",
    "dvd9",
    "dvdivx",
    "dvdrip",
    "dvdscr",
    "dvdscreener",
    "eac3",
    "emule",
    "eng",
    "english",
    "esp",
    "espanol",
    "etm",
    "extended",
    "flac",
    "fps",
    "fragment",
    "fs",
    "german",
    "h264",
    "h265",
    "hd",
    "hddvd",
    "hdr",
    "hdr10",
    "hdr10plus",
    "hdrip",
    "hdtv",
    "hdtvrip",
    "hevc",
    "hlg",
    "hrhd",
    "hrhdtv",
    "ind",
    "ingles",
    "internal",
    "latino",
    "ld",
    "limited",
    "ma",
    "m720p",
    "m1080p",
    "m2160p",
    "md",
    "mhd",
    "microhd",
    "microuhd",
    "multi",
    "multisubs",
    "nfo",
    "nfofix",
    "ntg",
    "ntsc",
    "ogg",
    "ogm",
    "opus",
    "pal",
    "pdtv",
    "proper",
    "pso",
    "r3",
    "r5",
    "read",
    "remux",
    "repack",
    "rerip",
    "retail",
    "roor",
    "rs",
    "rsvcd",
    "screener",
    "spa",
    "spanish",
    "subbed",
    "subesp",
    "subtitulado",
    "svcd",
    "swedish",
    "tc",
    "telecine",
    "telesync",
    "truehd",
    "ts",
    "uhd",
    "uhdremux",
    "uncut",
    "unrated",
    "vcf",
    "vhs",
    "vhsrip",
    "vose",
    "vp9",
    "web",
    "webdl",
    "webrip",
    "workprint",
    "ws",
    "www",
    "x264",
    "x265",
    "xf",
    "xvid",
    "xvidvd",
    "xxx",
];

const CLEANWORDS: &[&str] = &[r"24\.000", r"23\.976", r"23\.98", r"24\.00"];

pub fn current_year() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2)) as i32
}

fn is_4_digits(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit())
}

static STOPWORDS_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| STOPWORDS.iter().copied().collect());

#[inline]
fn is_stopword(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.is_empty() || bytes.len() > 24 || !bytes.iter().all(u8::is_ascii) {
        return false;
    }
    let mut buf = [0u8; 24];
    for (dst, &src) in buf.iter_mut().zip(bytes.iter()) {
        *dst = src.to_ascii_lowercase();
    }
    // SAFETY: all input bytes are ASCII, so lowercased bytes are valid UTF-8.
    let lower = unsafe { std::str::from_utf8_unchecked(&buf[..bytes.len()]) };
    STOPWORDS_SET.contains(lower)
}

#[inline]
fn is_delim_byte(b: u8) -> bool {
    matches!(
        b,
        b'[' | b']' | b'(' | b')' | b'{' | b'}' | b' ' | b'_' | b',' | b'.' | b'-'
    )
}

static IMDB_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(tt\d{6,})").expect("imdb regex"));
static RES_2160_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[^0-9a-z])(m?2160p|4k|uhd|microuhd)([^0-9a-z]|$)").expect("res2160")
});
static RES_1080_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[^0-9a-z])m?1080[pi]([^0-9a-z]|$)").expect("res1080"));
static RES_720_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[^0-9a-z])m?720[pi]([^0-9a-z]|$)").expect("res720"));
static RES_576_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[^0-9a-z])576[pi]([^0-9a-z]|$)").expect("res576"));
static RES_480_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[^0-9a-z])480[pi]([^0-9a-z]|$)").expect("res480"));
static ID_TAG_STRIP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\[\{\(]\s*(?:tmdb|tvdb)(?:_?id)?\s*[-=:]\s*\d{1,9}\s*[\]\}\)]")
        .expect("id tag strip")
});
static DIM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i){DELIMITER}\d{{3,4}}x\d{{3,4}}({DELIMITER}|$)"
    ))
    .expect("dim")
});
static CLEANWORDS_RE: LazyLock<Regex> = LazyLock::new(|| {
    let alt = CLEANWORDS.join("|");
    Regex::new(&format!("(?i){DELIMITER}(?:{alt})")).expect("cleanwords")
});
static BRACKET_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(.*?)\]").expect("bracket"));
static OTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^.*?(_\d{2}\.\d{2}\.\d{2}[_ ]+\d{2}-\d{2}_).*$").expect("otr"));

/// `Utils.isValidImdbId`.
pub fn is_valid_imdb_id(s: &str) -> bool {
    s.len() >= 8 && s.starts_with("tt") && s[2..].bytes().all(|b| b.is_ascii_digit())
}

/// Extracts an IMDb id (`tt\d{6,}`) from `text`.
pub fn detect_imdb_id(text: &str) -> String {
    IMDB_RE
        .captures(text)
        .map(|c| c[1].to_string())
        .unwrap_or_default()
}

/// Extracts an explicit TMDB id tag from file name or parent folders:
/// `[tmdbid=27205]`, `{tmdb-27205}`, `[tmdbid-27205]`, `tmdb_id:27205`, etc.
pub fn detect_tmdb_id(text: &str) -> String {
    static TMDB_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:[\[\{\(]\s*tmdb(?:_?id)?\s*[-=:]\s*(\d{1,9})\s*[\]\}\)]|\btmdb_?id\s*[-=:]\s*(\d{1,9})\b)")
            .expect("tmdb tag regex")
    });
    TMDB_TAG_RE
        .captures(text)
        .and_then(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

/// Extracts an explicit TheTVDB id tag from file name or parent folders:
/// `[tvdbid=81189]`, `{tvdb-81189}`, `[tvdb-81189]`, `tvdb_id:81189`, etc.
pub fn detect_tvdb_id(text: &str) -> String {
    static TVDB_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:[\[\{\(]\s*tvdb(?:_?id)?\s*[-=:]\s*(\d{1,9})\s*[\]\}\)]|\btvdb_?id\s*[-=:]\s*(\d{1,9})\b)")
            .expect("tvdb tag regex")
    });
    TVDB_TAG_RE
        .captures(text)
        .and_then(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

/// Detects whether a filename stem looks like a random/obfuscated identifier
/// (e.g. Usenet 26-char ID, MD5 hex hash, generic `video`/`movie`/`00001`).
pub fn looks_like_random_name(filename: &str) -> bool {
    let stem = strip_media_extension(filename).trim();
    if stem.is_empty() {
        return true;
    }
    let lower = stem.to_lowercase();
    if matches!(
        lower.as_str(),
        "video" | "movie" | "film" | "pelicula" | "episode" | "capitulo" | "output" | "final"
    ) {
        return true;
    }
    // Strip trailing `-1` multi-file index (e.g. Reborn's `<26-char-id>-1`)
    let core = lower
        .rsplit_once('-')
        .filter(|(_, tail)| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()))
        .map(|(head, _)| head)
        .unwrap_or(&lower);
    if core.bytes().all(|b| b.is_ascii_digit()) {
        // 4-digit year-like film titles (`1917.mkv`, `2001.mkv`, `1984.mkv`) are real titles!
        if core.len() == 4
            && let Ok(y) = core.parse::<i32>()
            && (1800..=2099).contains(&y)
        {
            return false;
        }
        return true;
    }
    // Pure hex string >= 12 chars (e.g. MD5/SHA/random hex)
    if core.len() >= 12 && core.bytes().all(|b| b.is_ascii_hexdigit()) {
        return true;
    }
    // Single unbroken alphanumeric token >= 10 chars with mixed letters & digits
    // (excludes titles like `Terminator2` or `BladeRunner2049` where digits only
    // appear as a single trailing suffix).
    if core.len() >= 10 && core.bytes().all(|b| b.is_ascii_alphanumeric()) {
        let digits = core.bytes().filter(u8::is_ascii_digit).count();
        let letters = core.bytes().filter(u8::is_ascii_alphabetic).count();
        if core.len() >= 16 && digits > 0 && letters > 0 {
            return true;
        }
        if digits >= 3 && letters >= 3 {
            let stripped_tail = core.trim_end_matches(|c: char| c.is_ascii_digit());
            if stripped_tail.bytes().any(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// Extracts the release source tag from a filename (`REMUX`, `BluRay`,
/// `WEB-DL`, `WEBRip`, `HDTV`, `DVDRip`), which container headers cannot know.
pub fn detect_source_tag(filename: &str) -> String {
    let l = filename.to_lowercase();
    if l.contains("remux") {
        "REMUX".into()
    } else if l.contains("web-dl") || l.contains("webdl") || l.contains("web.dl") {
        "WEB-DL".into()
    } else if l.contains("webrip") || l.contains("web-rip") {
        "WEBRip".into()
    } else if l.contains("bluray")
        || l.contains("blu-ray")
        || l.contains("blu.ray")
        || l.contains("bdrip")
        || l.contains("brrip")
    {
        "BluRay".into()
    } else if l.contains("hdtv") {
        "HDTV".into()
    } else if l.contains("dvdrip") {
        "DVDRip".into()
    } else {
        String::new()
    }
}

/// Extracts resolution label (`2160p`, `1080p`, `720p`, `576p`, `480p`) from
/// a filename as a fallback when container headers are unavailable.
pub fn detect_filename_resolution(filename: &str) -> String {
    if RES_2160_RE.is_match(filename) {
        "2160p".into()
    } else if RES_1080_RE.is_match(filename) {
        "1080p".into()
    } else if RES_720_RE.is_match(filename) {
        "720p".into()
    } else if RES_576_RE.is_match(filename) {
        "576p".into()
    } else if RES_480_RE.is_match(filename) {
        "480p".into()
    } else {
        String::new()
    }
}

/// `ParserUtils.detectCleanTitleAndYear`: `(title, year or "")`.
pub fn detect_clean_title_and_year(filename: &str) -> (String, String) {
    detect_clean_title_and_year_at(filename, current_year())
}

pub fn detect_clean_title_and_year_at(filename: &str, this_year: i32) -> (String, String) {
    if filename.is_empty() {
        return (String::new(), String::new());
    }
    let mut fname = strip_media_extension(filename).to_string();
    // Strip explicit {tmdb-...} / [tmdbid=...] / [tvdbid=...] tags before splitting
    if (fname.contains('[') || fname.contains('{') || fname.contains('('))
        && let std::borrow::Cow::Owned(s) = ID_TAG_STRIP_RE.replace_all(&fname, " ")
    {
        fname = s;
    }
    if fname.as_bytes().iter().any(|&b| b == b'x' || b == b'X')
        && let std::borrow::Cow::Owned(s) = DIM_RE.replace(&fname, " ")
    {
        fname = s;
    }
    if (fname.contains("23.") || fname.contains("24."))
        && let std::borrow::Cow::Owned(s) = CLEANWORDS_RE.replace_all(&fname, " ")
    {
        fname = s;
    }

    // [optionals]
    let mut opt: Vec<String> = Vec::new();
    if fname.contains('[') {
        let groups: Vec<(String, String)> = BRACKET_RE
            .captures_iter(&fname)
            .map(|c| (c[0].to_string(), c[1].to_string()))
            .collect();
        for (whole, inner) in groups {
            opt.extend(split_delims(&inner));
            fname = fname.replace(&whole, "");
        }
    }

    // OTR recordings
    if fname.contains('_')
        && let Some(c) = OTR_RE.captures(&fname)
        && let Some(m) = c.get(1)
        && m.start() > 10
    {
        fname = fname[..m.start()].to_string();
    }

    let mut s = split_delims(&fname);
    if s.is_empty() {
        s = opt.clone();
    }
    let mut first_stop = s.len();
    for (i, word) in s.iter_mut().enumerate() {
        if is_stopword(word) {
            word.clear();
            if i < first_stop && i >= 2 {
                first_stop = i;
            }
        } else if is_valid_imdb_id(word) {
            word.clear();
        }
    }

    let mut year = String::new();
    let mut year_idx: Option<usize> = None;
    for i in (1..s.len()).rev() {
        if is_4_digits(&s[i]) {
            let y: i32 = s[i].parse().unwrap_or(0);
            if y > 1800 && y < this_year + 5 {
                year = std::mem::take(&mut s[i]);
                year_idx = Some(i);
                break;
            }
        }
    }
    // Truncate release noise that appears after the year token (e.g.
    // `Pelicula.2024.MicroHD.x265-GRP`), keeping all tokens before the year.
    if let Some(yi) = year_idx
        && yi < first_stop
    {
        first_stop = yi;
    }
    if year.is_empty() {
        for o in &opt {
            if is_4_digits(o) {
                let y: i32 = o.parse().unwrap_or(0);
                if y > 1800 && y < this_year + 5 {
                    year = y.to_string();
                }
            }
        }
    }

    let mut name = String::new();
    for word in s.iter().take(first_stop) {
        if word.is_empty() {
            continue;
        }
        match word.to_uppercase().as_str() {
            "I" | "II" | "III" | "IV" | "V" | "VI" | "VII" | "VIII" | "IX" | "X" => {
                name.push_str(&word.to_uppercase())
            }
            _ => name.push_str(&super::jmte::capitalize_fully(word)),
        }
        name.push(' ');
    }
    let title = if name.is_empty() {
        fname
    } else {
        name.trim().to_string()
    };
    (title, year.trim().to_string())
}

// ------------------------------------------------------------- editions --

/// `MovieEdition`, matching start-of-string or delimiter + optional apostrophe
/// in `Director's` / `Collector's`.
const EDITIONS: &[(&str, &str)] = &[
    (
        "Director's Cut",
        r"(?i)(?:^|[^a-z])director'?s[\s._\-]+(cut|edition|version)(?:$|[^a-z])",
    ),
    (
        "Extended Edition",
        r"(?i)(?:^|[^a-z])extended(?:[\s._\-]+(cut|edition|version))?(?:$|[^a-z])",
    ),
    (
        "IMAX",
        r"(?i)(?:^|[^a-z])imax(?:[\s._\-]+(cut|edition|version))?(?:$|[^a-z])",
    ),
    (
        "Special Edition",
        r"(?i)(?:^|[^a-z])(special|remastered|collector'?s|ultimate|final)[\s._\-]+(cut|edition|version)(?:$|[^a-z])",
    ),
    (
        "Theatrical Edition",
        r"(?i)(?:^|[^a-z])theatrical(?:[\s._\-]+(cut|edition|version))?(?:$|[^a-z])",
    ),
    (
        "Uncut",
        r"(?i)(?:^|[^a-z])uncut(?:[\s._\-]+(cut|edition|version))?(?:$|[^a-z])",
    ),
    (
        "Unrated",
        r"(?i)(?:^|[^a-z])unrated(?:[\s._\-]+(cut|edition|version))?(?:$|[^a-z])",
    ),
];

static EDITION_RES: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    EDITIONS
        .iter()
        .map(|&(title, pat)| (title, Regex::new(pat).expect("edition regex")))
        .collect()
});

/// `MovieEdition.getMovieEditionFromString`: edition title ("" = none).
pub fn movie_edition(s: &str) -> String {
    for (title, rx) in EDITION_RES.iter() {
        if rx.is_match(s) {
            return (*title).to_string();
        }
    }
    String::new()
}

// ------------------------------------------------------------- stacking --

static STACKING: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
        re(r"(?i)^(.*?)[ _.\-]+((?:cd|dvd|p(?:ar)?t|dis[ck])[ _.\-]*[1-9][0-9]?)(\.[^.]+)$"),
        re(r"(?i)^(.*?)[ _.\-]+((?:cd|dvd|p(?:ar)?t|dis[ck])[ _.\-]*[a-d])(\.[^.]+)$"),
        re(r"(?i)^(.*?)[_.\-]+([a-d])(\.[^.]+)$"),
        re(r"(?i)^(.*?)[ (_.\-]+([1-9][0-9]?[ .]?of[ .]?[1-9][0-9]?)[ )_\-]?(\.[^.]+)$"),
    ]
});

pub fn stacking_marker(filename: &str) -> String {
    for p in STACKING.iter() {
        if let Some(c) = p.captures(filename) {
            return c[2].to_string();
        }
    }
    String::new()
}

pub fn clean_stacking_markers(filename: &str) -> String {
    for p in STACKING.iter() {
        if let Some(c) = p.captures(filename) {
            return format!("{}{}", &c[1], &c[3]);
        }
    }
    filename.to_string()
}

pub fn stacking_number(filename: &str) -> u32 {
    let stack = stacking_marker(filename);
    if stack.is_empty() {
        return 0;
    }
    match stack.to_lowercase().as_str() {
        "a" => return 1,
        "b" => return 2,
        "c" => return 3,
        "d" => return 4,
        _ => {}
    }
    let stack = match stack.find("of") {
        Some(p) => stack[..p].to_string(),
        None => stack,
    };
    stack
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}

// ----------------------------------------------------------- file types --

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoRole {
    Main,
    Sample,
    Trailer,
    Extra,
}

static EXTRA1_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(.*[\[\]()_.\-]+)?extras?[\[\]()_.\-]+.*$").expect("ex1"));
static EXTRA2_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i).*-(behindthescenes|deleted|featurette|interview|scene|short|other)$")
        .expect("ex2")
});
static TRAILER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i).*[\[\]()_.\-]+trailer[\[\]()_.\-]?$").expect("trailer"));
static SAMPLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i).*[\[\]()_.\-]+sample[\[\]()_.\-]?$").expect("sample"));

pub fn video_role(basename: &str, folder: &str) -> VideoRole {
    let folder_l = folder.to_lowercase();
    let extras_folders = [
        "behind the scenes",
        "behindthescenes",
        "deleted scenes",
        "deletedscenes",
        "featurettes",
        "interviews",
        "entrevistas",
        "making of",
        "making-of",
        "scenes",
        "shorts",
        "cortos",
        "other",
        "otros",
        "extras",
        "extra",
        "bonus",
    ];
    if EXTRA1_RE.is_match(basename)
        || EXTRA2_RE.is_match(basename)
        || extras_folders.contains(&folder_l.as_str())
    {
        return VideoRole::Extra;
    }
    if TRAILER_RE.is_match(basename)
        || basename.eq_ignore_ascii_case("movie-trailer")
        || folder_l == "trailer"
        || folder_l == "trailers"
    {
        return VideoRole::Trailer;
    }
    if SAMPLE_RE.is_match(basename)
        || basename.eq_ignore_ascii_case("sample")
        || folder_l == "sample"
        || folder_l == "samples"
        || folder_l == "muestras"
    {
        return VideoRole::Sample;
    }
    VideoRole::Main
}

// ------------------------------------------ parent & season folders (ES/EN) --

/// Generic folder names that carry no media title and must be skipped when
/// walking up parent directories.
const GENERIC_FOLDERS: &[&str] = &[
    "series",
    "serie",
    "tv",
    "tv shows",
    "tvshows",
    "shows",
    "television",
    "peliculas",
    "pelicula",
    "pelis",
    "movies",
    "movie",
    "films",
    "film",
    "cine",
    "anime",
    "animacion",
    "infantil",
    "documentales",
    "documentaries",
    "descargas",
    "downloads",
    "download",
    "videos",
    "video",
    "media",
    "multimedia",
    "completed",
    "complete",
    "incomplete",
    "temp",
    "tmp",
    "nueva carpeta",
    "new folder",
    "varios",
    "otros",
    "misc",
    "4k",
    "3d",
    "uhd",
    "hd",
    "sd",
    "2160p",
    "1080p",
    "720p",
    "plex",
    "jellyfin",
    "emby",
    "kodi",
    "nas",
    "public",
    "share",
    "shared",
    "home",
    "users",
    "mnt",
    "data",
    "torrents",
    "torrent",
    "usenet",
    "library",
    "biblioteca",
    "castellano",
    "espanol",
    "latino",
    "vose",
    "dual",
    "multi",
    "tv series",
    "series tv",
    "series de tv",
    "series de television",
    "serie tv",
    "series hd",
    "series 4k",
    "series 1080p",
    "peliculas hd",
    "peliculas 4k",
    "peliculas 3d",
    "peliculas 1080p",
    "peliculas 720p",
    "pelis hd",
    "pelis 4k",
    "pelis 3d",
    "pelis 1080p",
    "pelis 720p",
    "pelis sd",
    "movies hd",
    "movies 4k",
    "movies 3d",
    "films hd",
    "cine 3d",
    "estrenos",
    "novedades",
    "pendientes",
    "temporadas",
    "seasons",
    "capitulos",
    "episodios",
    "episodes",
    "hdr",
    "remux",
    "bluray",
    "blu ray",
    "web dl",
    "webrip",
    "x265",
    "x264",
    "hevc",
    "subtitulos",
    "subs",
    "subtitles",
    "completas",
    "completa",
    "serie completa",
    "series completas",
    "complete series",
    "kids",
    "ninos",
    "dibujos",
    "cartoons",
    "animation",
    "docs",
    "docus",
    "mis series",
    "mis peliculas",
    "my movies",
    "my shows",
    "disco",
    "disk",
    "volume",
    "storage",
];

fn fold_ascii_words(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.to_lowercase().chars() {
        let mapped = match ch {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

static GENERIC_FOLDERS_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| GENERIC_FOLDERS.iter().copied().collect());
static GENERIC_FOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([a-z]|volume ?\d+|vol ?\d+|disco? ?\d+|disk ?\d+|dvd ?\d+|cd ?\d+|\d+|(?:pelis|peliculas|movies|films|cine|series|anime|documentales) (?:19\d\d|20\d\d|\d0s|3d|4k|uhd|hd|sd|2160p|1080p|720p|576p|480p|remux|microhd|bdremux|bluray|hdr))$")
        .expect("generic folder")
});
static COLLECTION_FOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[^a-z0-9])(colecci[oó]n(?:es)?|collections?|sagas?|trilog[ií]as?|tetralog[ií]a|packs?|box[\s._\-]*sets?|integral|filmograf[ií]a|filmography|anthology|antolog[ií]a)([^a-z0-9]|$)")
        .expect("collection folder")
});
static SF_SPECIAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(especiales|especial|specials?|extras?[\s._\-]*especiales|ovas?|oavs?|oads?|(?:season|temporada|temp\.?|saison|staffel|stagione|series)[\s._\-]*0+|[st]0+)\s*$")
        .expect("sf special")
});
static SF_WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("ws"));
static SF_PACK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:temporadas?|seasons?|saisons?|staffeln?|stagioni|temps?\.?|t)[\s._\-]*\d{1,2}\s*(?:-|a|al|to|y|and|&|~)\s*\d{1,2}(?:$|[^a-z0-9])")
        .expect("sf pack")
});
static SF_WORD_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:temporada|season|series|saison|staffel|stagione|seizoen|sezon[ae]?|kausi|temp\.?|book|libro)[\s._\-]*0*(\d{1,3})\s*[ªº]?(?:$|[^a-z0-9])")
        .expect("sf word num")
});
static SF_NUM_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{1,2})\s*(?:[ªº°]|a|o|st|nd|rd|th|e|ere?|eme)?[\s._\-]*(?:temporada|season|saison|staffel|stagione)(?:$|[^a-z0-9])")
        .expect("sf num word")
});
static SF_ORD_PRE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])([a-zñáéíóú]+)[\s._\-]+(?:temporada|season)(?:$|[^a-z0-9])")
        .expect("sf ord pre")
});
static SF_ORD_POST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(?:temporada|season)[\s._\-]+([a-zñáéíóú]+)(?:$|[^a-z0-9])")
        .expect("sf ord post")
});
static SF_PURE_ST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*[st][\s._\-]?0*(\d{1,2})\s*$").expect("sf pure st"));
static SF_EMBED_ST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\[(])[st]0*(\d{1,2})(?:$|[\s._\-\])\[])").expect("sf embed st")
});
static SERIES_NOISE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\s._\-\[(]*(?:la[\s._\-]+)?(?:serie[s]?[\s._\-]+complet[ao]s?|complet[ao]s?|the[\s._\-]+complete[\s._\-]+series|complete[\s._\-]+series|todas[\s._\-]+las[\s._\-]+temporadas|all[\s._\-]+seasons|temporadas[\s._\-]+completas)[\s._\-\])]*(?:$|[\s._\-\[(])")
        .expect("series noise")
});

pub fn is_generic_folder(folder: &str) -> bool {
    let flat = fold_ascii_words(folder);
    if flat.is_empty() || GENERIC_FOLDERS_SET.contains(flat.as_str()) {
        return true;
    }
    GENERIC_FOLDER_RE.is_match(&flat)
}

pub fn is_collection_folder(folder: &str) -> bool {
    if !detect_tmdb_id(folder).is_empty() || !detect_tvdb_id(folder).is_empty() {
        return false;
    }
    COLLECTION_FOLDER_RE.is_match(folder)
}

fn ordinal_word(w: &str) -> Option<i32> {
    Some(match fold_ascii_words(w).as_str() {
        "primera" | "first" | "one" | "uno" => 1,
        "segunda" | "second" | "two" | "dos" => 2,
        "tercera" | "third" | "three" | "tres" => 3,
        "cuarta" | "fourth" | "four" | "cuatro" => 4,
        "quinta" | "fifth" | "five" | "cinco" => 5,
        "sexta" | "sixth" | "six" | "seis" => 6,
        "septima" | "seventh" | "seven" | "siete" => 7,
        "octava" | "eighth" | "eight" | "ocho" => 8,
        "novena" | "ninth" | "nine" | "nueve" => 9,
        "decima" | "tenth" | "ten" | "diez" => 10,
        _ => return None,
    })
}

/// Result of inspecting a single folder name for season markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderSeason {
    /// Specific season (`0` = Specials/Especiales/OVA).
    Number(i32),
    /// Multi-season pack folder (`Temporadas 1-3`, `Seasons 1-5`).
    Pack,
}

/// Inspects a folder name for Spanish/English/multi-language season indicators:
/// `Temporada 2`, `Temp. 2`, `T2`, `2ª Temporada`, `Segunda temporada`,
/// `Season Two`, `S02`, `Dark - Temporada 2`, `Especiales`/`Specials`/`OVA`.
///
/// Returns `(Option<FolderSeason>, remainder_without_season_marker)`.
pub fn season_from_folder(folder: &str) -> (Option<FolderSeason>, String) {
    if SF_SPECIAL_RE.is_match(folder) {
        return (Some(FolderSeason::Number(0)), String::new());
    }
    let clean_rest = |m: regex::Match<'_>| -> String {
        let combined = format!("{} {}", &folder[..m.start()], &folder[m.end()..]);
        SF_WS_RE
            .replace_all(&combined, " ")
            .trim_matches(|c: char| " ._-[](){}".contains(c))
            .to_string()
    };
    if let Some(m) = SF_PACK_RE.find(folder) {
        return (Some(FolderSeason::Pack), clean_rest(m));
    }
    if let Some(c) = SF_WORD_NUM_RE.captures(folder)
        && let Ok(n) = c[1].parse::<i32>()
    {
        return (Some(FolderSeason::Number(n)), clean_rest(c.get(0).unwrap()));
    }
    if let Some(c) = SF_NUM_WORD_RE.captures(folder)
        && let Ok(n) = c[1].parse::<i32>()
    {
        return (Some(FolderSeason::Number(n)), clean_rest(c.get(0).unwrap()));
    }
    if let Some(c) = SF_ORD_PRE_RE.captures(folder)
        && let Some(n) = ordinal_word(&c[1])
    {
        return (Some(FolderSeason::Number(n)), clean_rest(c.get(0).unwrap()));
    }
    if let Some(c) = SF_ORD_POST_RE.captures(folder)
        && let Some(n) = ordinal_word(&c[1])
    {
        return (Some(FolderSeason::Number(n)), clean_rest(c.get(0).unwrap()));
    }
    if let Some(c) = SF_PURE_ST_RE.captures(folder)
        && let Ok(n) = c[1].parse::<i32>()
    {
        return (Some(FolderSeason::Number(n)), String::new());
    }
    if let Some(c) = SF_EMBED_ST_RE.captures(folder)
        && let Ok(n) = c[1].parse::<i32>()
    {
        return (Some(FolderSeason::Number(n)), clean_rest(c.get(0).unwrap()));
    }
    (None, folder.to_string())
}

/// Information extracted from up to `max_depth` parent folders above a file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParentContext {
    /// Meaningful parent folder names (nearest first, generic/collection skipped).
    pub folders: Vec<String>,
    /// Season number inferred from a parent folder (`Some(0)` = Specials).
    pub season: Option<i32>,
    /// First explicit TMDB/TVDB/IMDb tag found across the folders.
    pub tmdb_id: String,
    pub tvdb_id: String,
    pub imdb_id: String,
}

/// Strips "Serie Completa" / "Complete Series" noise from a series folder name.
fn strip_series_folder_noise(folder: &str) -> String {
    SERIES_NOISE_RE.replace_all(folder, " ").trim().to_string()
}

/// Walks parent folder components (nearest-first slice, up to 4 levels) and
/// extracts meaningful title folders, season number, and any embedded IDs.
pub fn analyze_parent_folders(parents_nearest_first: &[&str], for_tv: bool) -> ParentContext {
    let mut ctx = ParentContext::default();
    for &raw in parents_nearest_first.iter().take(4) {
        if ctx.tmdb_id.is_empty() {
            ctx.tmdb_id = detect_tmdb_id(raw);
        }
        if ctx.tvdb_id.is_empty() {
            ctx.tvdb_id = detect_tvdb_id(raw);
        }
        if ctx.imdb_id.is_empty() {
            ctx.imdb_id = detect_imdb_id(raw);
        }
        let mut cleaned = if for_tv {
            strip_series_folder_noise(raw)
        } else {
            raw.to_string()
        };
        cleaned = cleaned
            .trim_matches(|c: char| " ._-".contains(c))
            .to_string();
        if is_generic_folder(&cleaned) {
            continue;
        }
        if for_tv {
            let (fs, rest) = season_from_folder(&cleaned);
            if let Some(fs) = fs {
                if let FolderSeason::Number(n) = fs
                    && ctx.season.is_none()
                    && ctx.folders.is_empty()
                {
                    ctx.season = Some(n);
                }
                let alpha_count = rest.chars().filter(|c| c.is_alphabetic()).count();
                if rest.is_empty() || is_generic_folder(&rest) || alpha_count < 3 {
                    continue;
                }
                cleaned = rest;
            }
        }
        if is_collection_folder(&cleaned) {
            continue;
        }
        ctx.folders.push(cleaned);
        if ctx.folders.len() >= 2 {
            break;
        }
    }
    ctx
}

// ------------------------------------------------------------- TV shows --

static SEASON_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[^a-z])(staffel|season|series|temporada|temp\.?|saison|stagione)[\s_.\-]*(\d{1,4})",
    )
});
static EPISODE_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[epx_\-]+(\d{1,4})"));
static EPISODE_PATTERN2: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:episode|episodio|cap[ií]tulo|cap\.?|ep\.?)[. _\-]*(\d{1,4})"));
static ROMAN_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(part|pt)[._\s]+([MDCLXVI]+)"));
static SEASON_MULTI_EP: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:^|[^a-z])[st](\d{1,4})[ ]?((?:([epx_.\-]+\d{1,4})+))"));
static SEASON_MULTI_EP2: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(\d{1,4})(x[epx]*\d{1,4}(?:[epx]+\d{1,4})*)"));
static DATE1: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{4})[.\-]([0-9]{2})[.\-]([0-9]{2})"));
static DATE2: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{2})[.\-]([0-9]{2})[.\-]([0-9]{4})"));
static FOLDER_PART: LazyLock<Regex> = LazyLock::new(|| re(r"(.*[/\\])"));

static DISC_VOB_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(video_ts|vts_\d\d_\d)\.(vob|bup|ifo)$").expect("disc vob"));
static DISC_BDMV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(index\.bdmv|movieobject\.bdmv|\d{5}\.m2ts)$").expect("disc bdmv")
});
static CODEC_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9a-z])(?:h\.?26[45]|x\.?26[45]|mpeg-?4p?\d*|avc|hevc|ac-?3|ddp?\.?[257]\.?[01])(?:$|[^0-9a-z])")
        .expect("codec num")
});
static LOOKS_EP_X_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[^0-9a-z])\d{1,2}x\d{2,3}([^0-9a-z]|$)").expect("looks ep x")
});
static LOOKS_EP_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[^a-z])(episode|episodio|cap[ií]tulo|cap\.?|ep\.?)[. _\-]*\d")
        .expect("looks ep word")
});
static EP_VARIANT_RES: LazyLock<[Regex; 12]> = LazyLock::new(|| {
    [
        Regex::new(r"[SsTt]([0-9]+)[\]\[ _.\-]*[Ee]([0-9]+)").expect("v0"),
        Regex::new(r"[ _.\-]()[Ee][Pp]?_?([0-9]+)").expect("v1"),
        Regex::new(r"([0-9]{4})[.\-]([0-9]{2})[.\-]([0-9]{2})").expect("v2"),
        Regex::new(r"([0-9]{2})[.\-]([0-9]{2})[.\-]([0-9]{4})").expect("v3"),
        Regex::new(r"[\\/._ \[(\-]([0-9]+)x([0-9]+)").expect("v4"),
        Regex::new(r"[/ _.\-]p(?:ar)?t[ _.\-]()([ivx]+)").expect("v5"),
        Regex::new(r"[epx_\-]+(\d{1,3})").expect("v6"),
        Regex::new(r"(?:episode|episodio|cap[ií]tulo|cap\.?)[. _\-]*(\d{1,3})").expect("v7"),
        Regex::new(r"(part|pt)[._\s]+([MDCLXVI]+)").expect("v8"),
        Regex::new(r"(staffel|season|series|temporada|temp\.?)[\\s_.\-]*(\d{1,4})").expect("v9"),
        Regex::new(r"[st](\d{1,4})[ ]?((?:([epx_.\-]+\d{1,3})+))").expect("v10"),
        Regex::new(r"(\d{1,4})(x[epx]*\d{1,3}(?:[epx]+\d{1,3})*)").expect("v11"),
    ]
});

/// Single-pass O(N) delimiter-bounded stopword remover (semantically identical
/// to replacing `(?i){DELIMITER}{stop}({DELIMITER}|$)` with `" "` for every
/// stopword, but without N regex scans or mutex locks).
pub fn remove_tv_stopwords(filename: &str) -> String {
    let first = if filename.as_bytes().iter().any(|&b| b == b'x' || b == b'X') {
        DIM_RE.replace(filename, " ")
    } else {
        std::borrow::Cow::Borrowed(filename)
    };
    let s = first.as_ref();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut after_space = false;

    while i < bytes.len() {
        if after_space {
            // We just replaced a stopword (and its surrounding delimiters) with `" "`,
            // which itself acts as a leading delimiter for any immediately following stopword.
            if !is_delim_byte(bytes[i]) {
                let mut end = i;
                while end < bytes.len() && !is_delim_byte(bytes[end]) {
                    end += 1;
                }
                if is_stopword(&s[i..end]) {
                    i = if end < bytes.len() { end + 1 } else { end };
                    // Keep `after_space = true`: `" "` already emitted.
                    continue;
                }
            }
            after_space = false;
        }
        if is_delim_byte(bytes[i]) {
            let tok_start = i + 1;
            let mut tok_end = tok_start;
            while tok_end < bytes.len() && !is_delim_byte(bytes[tok_end]) {
                tok_end += 1;
            }
            if tok_end > tok_start && is_stopword(&s[tok_start..tok_end]) {
                out.push(' ');
                i = if tok_end < bytes.len() {
                    tok_end + 1
                } else {
                    tok_end
                };
                after_space = true;
                continue;
            }
            out.push(bytes[i] as char);
            i += 1;
        } else {
            let start = i;
            while i < bytes.len() && !is_delim_byte(bytes[i]) {
                i += 1;
            }
            out.push_str(&s[start..i]);
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EpisodeMatch {
    pub season: i32,
    pub episodes: Vec<i32>,
    pub name: String,
    /// `yyyy-MM-dd` for date-based episodes.
    pub date: Option<String>,
    pub stacking_marker_found: bool,
}

static BRACKET_YEAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[(\[]\d{4}[)\]]").expect("bracket year"));

fn file_name_of(path: &str) -> &str {
    // Ignore `/` inside balanced parentheses like `(MPEG-4p10/AVC/H.264)` so
    // non-path codec descriptors are never mistaken for directory separators,
    // while keeping unbalanced folder names like `Show (US/S01E01.mkv` safe.
    let bytes = path.as_bytes();
    let mut last_sep: Option<usize> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'/' || b == b'\\' {
            let before = &bytes[..i];
            let after = &bytes[i + 1..];
            let open_p = before.iter().rposition(|&c| c == b'(');
            let close_p_before = before.iter().rposition(|&c| c == b')');
            let in_parens = b == b'/'
                && open_p.is_some_and(|op| {
                    close_p_before.is_none_or(|cp| cp < op)
                        && after.contains(&b')')
                        && !after.contains(&b'\\')
                });
            if !in_parens {
                last_sep = Some(i);
            }
        }
    }
    match last_sep {
        Some(pos) => &path[pos + 1..],
        None => path,
    }
}

/// Removes a case-insensitive leading `showname` and any `" {showname} "`
/// occurrences from `basename` without compiling a regex per file.
fn strip_showname_ci(basename: &str, showname: &str) -> String {
    if showname.is_empty() {
        return basename.to_string();
    }
    if showname.is_ascii() && basename.is_ascii() {
        let mut s = basename.to_string();
        if s.len() >= showname.len() && s[..showname.len()].eq_ignore_ascii_case(showname) {
            s.drain(..showname.len());
        }
        let needle = format!(" {} ", showname.to_ascii_lowercase());
        loop {
            let low = s.to_ascii_lowercase();
            let Some(pos) = low.find(&needle) else {
                break;
            };
            s.drain(pos..pos + needle.len());
        }
        return s;
    }
    let q = regex::escape(showname);
    let mut out = re(&format!("(?i)^{q}"))
        .replace_all(basename, "")
        .into_owned();
    out = re(&format!("(?i) {q} ")).replace_all(&out, "").into_owned();
    out
}

/// `TvShowEpisodeAndSeasonParser.detectEpisodeFromFilenameAlternative` enhanced
/// with Spanish/multi-language season folder support (`Temporada 2/05.mkv`,
/// `Especiales/01.mkv`, `T2/Cap 5.mkv`).
pub fn detect_episode(relative: &str, show_name: &str) -> EpisodeMatch {
    let mut result = detect(file_name_of(relative), show_name);
    if !result.episodes.is_empty() && result.season == -1 {
        // First check parent folders explicitly (`Temporada 2`, `T2`, `Especiales`)
        let parents: Vec<&str> = relative.split(['/', '\\']).collect();
        if parents.len() > 1 {
            let rev: Vec<&str> = parents[..parents.len() - 1].iter().rev().copied().collect();
            let pctx = analyze_parent_folders(&rev, true);
            if let Some(s) = pctx.season {
                result.season = s;
                return result;
            }
        }
        result.season = detect(relative, show_name).season;
    } else if result.season == -1 && result.episodes.is_empty() {
        result = detect(relative, show_name);
        if result.season == -1 {
            let parents: Vec<&str> = relative.split(['/', '\\']).collect();
            if parents.len() > 1 {
                let rev: Vec<&str> = parents[..parents.len() - 1].iter().rev().copied().collect();
                if let Some(s) = analyze_parent_folders(&rev, true).season {
                    result.season = s;
                }
            }
        }
    }
    result
}

fn decode_roman(roman: &str) -> i32 {
    let v = |c: char| match c {
        'M' => 1000,
        'D' => 500,
        'C' => 100,
        'L' => 50,
        'X' => 10,
        'V' => 5,
        'I' => 1,
        _ => 0,
    };
    let u: Vec<char> = roman.to_uppercase().chars().collect();
    let mut r = 0;
    for i in 0..u.len().saturating_sub(1) {
        if v(u[i]) < v(u[i + 1]) {
            r -= v(u[i]);
        } else {
            r += v(u[i]);
        }
    }
    r + u.last().map(|c| v(*c)).unwrap_or(0)
}

pub fn detect(name_in: &str, showname: &str) -> EpisodeMatch {
    let mut result = EpisodeMatch {
        season: -1,
        ..Default::default()
    };
    let mut name = name_in.to_string();
    let filename = file_name_of(name_in).to_string();
    let fl = filename.to_lowercase();
    if DISC_VOB_RE.is_match(&fl) || DISC_BDMV_RE.is_match(&fl) {
        name = name_in[..name_in.len() - filename.len()].to_string();
    }
    let mut basename = remove_tv_stopwords(&name);
    let mut foldername = String::new();
    let fname_slice = file_name_of(&basename).to_string();
    if fname_slice.len() < basename.len() {
        foldername = basename[..basename.len() - fname_slice.len()].to_string();
        basename = fname_slice;
    }
    if basename.is_empty() && foldername.is_empty() {
        return result;
    }
    if !showname.is_empty() {
        basename = strip_showname_ci(&basename, showname);
    }
    basename = strip_media_extension(&basename).to_string();
    if let std::borrow::Cow::Owned(s) = BRACKET_YEAR_RE.replace(&basename, "") {
        basename = s;
    }
    basename.push(' ');

    result.stacking_marker_found = !stacking_marker(&filename).is_empty();
    result.name = basename.trim().to_string();

    let full = format!("{foldername}{basename}");
    if let Some(c) = SEASON_PATTERN.captures(&full) {
        result.season = c[2].parse().unwrap_or(result.season);
    }

    let mut last_found = -1;
    for c in SEASON_MULTI_EP.captures_iter(&full) {
        let s: i32 = c[1].parse().unwrap_or(-1);
        for m in EPISODE_PATTERN.captures_iter(&c[2]) {
            let ep: i32 = m[1].parse().unwrap_or(-1);
            if ep >= 0 && !result.episodes.contains(&ep) && (last_found < 0 || last_found + 1 == ep)
            {
                last_found = ep;
                result.episodes.push(ep);
            }
        }
        if s >= 0 {
            result.season = s;
        }
    }

    for c in SEASON_MULTI_EP2.captures_iter(&full) {
        let mut s = -1;
        if result.season == -1 {
            s = c[1].parse().unwrap_or(-1);
        }
        for m in EPISODE_PATTERN.captures_iter(&c[2]) {
            let ep: i32 = m[1].parse().unwrap_or(-1);
            if ep >= 0 && !result.episodes.contains(&ep) {
                result.episodes.push(ep);
            }
        }
        if s >= 0 {
            result.season = s;
        }
    }

    if result.episodes.is_empty() {
        for m in EPISODE_PATTERN2.captures_iter(&basename) {
            let ep: i32 = m[1].parse().unwrap_or(-1);
            if (100..=2599).contains(&ep)
                && ((result.season > 0 && ep / 100 == result.season && ep % 100 > 0)
                    || (result.season == -1
                        && (1..=25).contains(&(ep / 100))
                        && (1..=60).contains(&(ep % 100))))
            {
                // Spanish packed notation: `[Cap.106]` -> S01E06, `[Cap.212]` -> S02E12.
                result.season = ep / 100;
                let e = ep % 100;
                if !result.episodes.contains(&e) {
                    result.episodes.push(e);
                }
            } else if ep >= 0 && !result.episodes.contains(&ep) {
                result.episodes.push(ep);
            }
        }
    }
    if !result.episodes.is_empty() {
        return post_clean(result);
    }

    for m in ROMAN_PATTERN.captures_iter(&basename) {
        let ep = decode_roman(&m[2]);
        if ep > 0 && !result.episodes.contains(&ep) {
            result.episodes.push(ep);
        }
    }

    if result.season == -1
        && let Some(c) = DATE1.captures(&basename)
    {
        result.season = c[1].parse().unwrap_or(-1);
        result.date = Some(format!("{}-{}-{}", &c[1], &c[2], &c[3]));
        return post_clean(result);
    }
    if result.season == -1
        && let Some(c) = DATE2.captures(&basename)
    {
        result.season = c[3].parse().unwrap_or(-1);
        result.date = Some(format!("{}-{}-{}", &c[3], &c[2], &c[1]));
        return post_clean(result);
    }

    // Strip codec numbers (H.264, H.265, MPEG-4p10, AC3 5.1) before bare-number fallback.
    let num_base = CODEC_NUM_RE.replace_all(&basename, " ");
    let mut numbers: Vec<&str> = Vec::new();
    let bbytes = num_base.as_bytes();
    let mut idx = 0usize;
    while idx < bbytes.len() {
        if bbytes[idx].is_ascii_digit() {
            let start = idx;
            while idx < bbytes.len() && bbytes[idx].is_ascii_digit() {
                idx += 1;
            }
            numbers.push(&num_base[start..idx]);
        } else {
            idx += 1;
        }
    }

    for num in &numbers {
        if num.len() == 3 {
            let s: i32 = num[..1].parse().unwrap_or(0);
            let ep: i32 = num[1..].parse().unwrap_or(0);
            if ep > 0 && !result.episodes.contains(&ep) {
                result.episodes.push(ep);
            }
            result.season = s;
        }
    }
    if !result.episodes.is_empty() {
        return post_clean(result);
    }
    for num in &numbers {
        if num.len() == 2 {
            let ep: i32 = num.parse().unwrap_or(0);
            if ep > 0 && !result.episodes.contains(&ep) {
                result.episodes.push(ep);
            }
            return post_clean(result);
        }
    }
    for num in &numbers {
        if num.len() == 1 {
            let ep: i32 = num.parse().unwrap_or(0);
            if ep > 0 && !result.episodes.contains(&ep) {
                result.episodes.push(ep);
            }
            return post_clean(result);
        }
    }
    post_clean(result)
}

fn post_clean(mut r: EpisodeMatch) -> EpisodeMatch {
    r.episodes.sort_unstable();
    r
}

/// True when the relative path or filename carries an explicit TV episode or
/// season folder marker (`S01E02`, `T01E02`, `1x02`, `Temporada 1`, `Season 1`,
/// `Episode 2`, `Cap 5`, `Especiales`).
pub fn looks_like_episode(relative: &str) -> bool {
    let name = remove_tv_stopwords(relative);
    let file = file_name_of(&name);
    if SEASON_MULTI_EP.is_match(file)
        || LOOKS_EP_X_RE.is_match(file)
        || LOOKS_EP_WORD_RE.is_match(file)
        || SEASON_PATTERN.is_match(&name)
    {
        return true;
    }
    if relative.contains(['/', '\\']) {
        let parts: Vec<&str> = relative.split(['/', '\\']).collect();
        for &dir in &parts[..parts.len() - 1] {
            if season_from_folder(dir).0.is_some() {
                return true;
            }
        }
    }
    false
}

pub fn clean_episode_title(title: &str, show_name: &str) -> String {
    let base = remove_tv_stopwords(title);
    let mut basename = strip_media_extension(file_name_of(&base)).to_string();
    if basename.contains(['/', '\\']) {
        basename = FOLDER_PART.replace_all(&basename, "").into_owned();
    }
    basename.push(' ');
    if !show_name.is_empty() {
        basename = strip_showname_ci(&basename, show_name);
    }
    if let std::borrow::Cow::Owned(s) = BRACKET_YEAR_RE.replace(&basename, "") {
        basename = s;
    }
    remove_episode_variants(&basename)
}

fn remove_episode_variants(title: &str) -> String {
    let backup = title.to_string();
    let mut t = title.to_string();
    for rx in EP_VARIANT_RES.iter() {
        if let std::borrow::Cow::Owned(next) = rx.replace_all(&t, "") {
            t = next;
        }
    }
    let ret = split_delims(&t).join(" ");
    if ret.trim().is_empty() {
        split_delims(&backup).join(" ")
    } else {
        ret
    }
}

// ------------------------------------ series batch episode resolution ----

/// One episode entry from a provider catalog (TMDB or TheTVDB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEpisode {
    pub season: i32,
    pub episode: i32,
    pub title: String,
    pub aired_date: String,
}

/// Resolves an episode whose `(season, episodes)` is missing or uses
/// continuous/absolute numbering (`Cap 120` in a multi-season show/anime)
/// against the show's full `catalog`.
///
/// Resolution order:
/// 1. If `season >= 0` and every `ep` exists in `catalog` for that season, keep as-is.
/// 2. If `season <= 1` and there is a single episode `abs_ep` that does not exist
///    in `season` (or `season == -1`), map `abs_ep` via cumulative episode counts
///    across regular seasons (`season > 0`, sorted ascending).
/// 3. If `aired_date` is known, match unique `catalog` episode with that date.
/// 4. If `cleaned_filename_title` has `>= 4` alphabetic chars, match the unique
///    `catalog` episode with Dice similarity `>= 0.85` (preferring `hint_season`
///    when provided).
pub fn resolve_episode_against_catalog(
    season: i32,
    episodes: &[i32],
    aired_date: Option<&str>,
    cleaned_filename_title: &str,
    catalog: &[CatalogEpisode],
) -> Option<(i32, Vec<i32>)> {
    if catalog.is_empty() {
        return None;
    }
    let catalog_set: HashSet<(i32, i32)> = catalog.iter().map(|e| (e.season, e.episode)).collect();

    // 1. Already valid in catalog (or season unknown and valid in season 1)
    if !episodes.is_empty() {
        let effective_season = if season >= 0 { season } else { 1 };
        if episodes
            .iter()
            .all(|&ep| catalog_set.contains(&(effective_season, ep)))
        {
            return Some((effective_season, episodes.to_vec()));
        }
    }

    // 2. Absolute / continuous numbering across seasons > 0 (e.g. anime "Cap 25")
    if (season == -1 || season == 1)
        && episodes.len() == 1
        && episodes[0] > 0
        && !catalog_set.contains(&(season.max(1), episodes[0]))
    {
        let mut by_season: HashMap<i32, Vec<i32>> = HashMap::new();
        for e in catalog {
            if e.season > 0 && e.episode > 0 {
                by_season.entry(e.season).or_default().push(e.episode);
            }
        }
        let mut seasons: Vec<i32> = by_season.keys().copied().collect();
        seasons.sort_unstable();
        let mut remaining = episodes[0];
        for s in seasons {
            let mut eps = by_season.remove(&s).unwrap_or_default();
            eps.sort_unstable();
            eps.dedup();
            if (remaining as usize) <= eps.len() {
                return Some((s, vec![eps[(remaining - 1) as usize]]));
            }
            remaining -= eps.len() as i32;
        }
    }

    // 3. Date-based match (works for daily shows & specials)
    if let Some(d) = aired_date
        && !d.is_empty()
    {
        let hits: Vec<&CatalogEpisode> = catalog.iter().filter(|e| e.aired_date == d).collect();
        if hits.len() == 1 {
            return Some((hits[0].season, vec![hits[0].episode]));
        }
    }

    // 4. Episode title match (strict threshold >= 0.85, order-independent unique winner)
    let clean = fold_ascii_words(cleaned_filename_title);
    if clean.chars().filter(|c| c.is_alphabetic()).count() >= 4 {
        let mut best: Option<(f32, &CatalogEpisode)> = None;
        let mut second_best: f32 = 0.0;
        for e in catalog {
            if season >= 0 && e.season != season {
                continue;
            }
            let cand = fold_ascii_words(&e.title);
            if cand.chars().count() < 4 {
                continue;
            }
            let sim = super::score::compare_strings(&clean, &cand);
            if sim < 0.85 {
                continue;
            }
            match best {
                Some((bs, _)) if sim > bs => {
                    second_best = bs;
                    best = Some((sim, e));
                }
                Some(_) => {
                    if sim > second_best {
                        second_best = sim;
                    }
                }
                None => {
                    best = Some((sim, e));
                }
            }
        }
        if let Some((bs, ep)) = best
            && (bs - second_best) >= 0.01
        {
            return Some((ep.season, vec![ep.episode]));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(s: &str) -> (String, String) {
        detect_clean_title_and_year_at(s, 2026)
    }

    #[test]
    fn titles_years_modern_and_extensionless() {
        assert_eq!(
            ty("The.Matrix.1999.1080p.BluRay.x264-GRP.mkv"),
            ("The Matrix".into(), "1999".into())
        );
        assert_eq!(
            ty("Dune Part Two (2024) [1080p].mkv"),
            ("Dune Part Two".into(), "2024".into())
        );
        assert_eq!(
            ty("blade.runner.2049.2017.2160p.uhd.mkv"),
            ("Blade Runner 2049".into(), "2017".into())
        );
        assert_eq!(ty("Rocky.II.1979.mkv"), ("Rocky II".into(), "1979".into()));
        assert_eq!(ty("1917.2019.mkv"), ("1917".into(), "2019".into()));
        assert_eq!(ty("Alien [1979].avi"), ("Alien".into(), "1979".into()));
        // Extensionless with dot before year must NOT eat ".1979" as extension!
        assert_eq!(ty("Alien.1979"), ("Alien".into(), "1979".into()));
        // Modern Spanish releases: year cuts trailing MicroHD/x265/GRP noise
        assert_eq!(
            ty("Origen.2010.MicroHD.x265.EAC3.Castellano-GRP.mkv"),
            ("Origen".into(), "2010".into())
        );
        assert_eq!(
            ty("Terminator 2 (1991) {tmdb-280} 4k HDR10 Dual.mkv"),
            ("Terminator 2".into(), "1991".into())
        );
        assert_eq!(ty("Movie.tt0133093.720p.mkv"), ("Movie".into(), "".into()));
        assert_eq!(ty("Film.2099.mkv"), ("Film 2099".into(), "".into()));
        assert_eq!(ty("HD.Movie.2001.mkv"), ("Movie".into(), "2001".into()));
        // Spanish reflexive pronoun "se" must NOT be stripped as a stopword
        assert_eq!(
            ty("Lo que el viento se llevo [www.example.com].mkv"),
            ("Lo Que El Viento Se Llevo".into(), "".into())
        );
        assert_eq!(
            ty("La que se avecina 8x12 [m1080p][ES].mkv").0,
            "La Que Se Avecina 8x12"
        );
        assert_eq!(
            detect_filename_resolution("Movie [m1080p BDrip].mkv"),
            "1080p"
        );
        assert_eq!(detect_filename_resolution("Movie [m720p].mkv"), "720p");
        // Spanish packed [Cap.106] -> S01E06, 12x00 specials, and slash inside codec parens
        let cap = detect_episode("Serie - Temporada 1 [HDTV][Cap.106][Castellano].avi", "");
        assert_eq!((cap.season, cap.episodes), (1, vec![6]));
        let zero = detect_episode("Programa - 12x00 - Especial [1080p].mkv", "");
        assert_eq!((zero.season, zero.episodes), (12, vec![0]));
        let codec_slash =
            detect_episode("El Dragon - S02E33 - El regreso (MPEG-4p10/AVC/H.264)", "");
        assert_eq!((codec_slash.season, codec_slash.episodes), (2, vec![33]));
    }

    #[test]
    fn explicit_ids_and_random_detection() {
        assert_eq!(detect_tmdb_id("Origen (2010) [tmdbid=27205].mkv"), "27205");
        assert_eq!(detect_tmdb_id("Dark (2017) {tmdb-70523}"), "70523");
        assert_eq!(detect_tvdb_id("Breaking Bad [tvdbid=81189]"), "81189");
        assert_eq!(detect_imdb_id("foo.tt0133093.mkv"), "tt0133093");

        assert!(looks_like_random_name("a8f9c2e1b4d70931f2a4.mkv"));
        assert!(looks_like_random_name("a8f9k2m1p9q7"));
        assert!(looks_like_random_name("01j9x7k2m4p8q3w5r6t9y2v1z0-1.mkv"));
        assert!(looks_like_random_name("00001"));
        assert!(!looks_like_random_name("1917.mkv"));
        assert!(!looks_like_random_name("BladeRunner2049.mkv"));
        assert!(!looks_like_random_name("The.Matrix.1999.mkv"));
        assert!(!looks_like_random_name("Dark S01E01.mkv"));
        // Non-Latin folder names must never be treated as generic
        assert!(!is_generic_folder("Тьма"));
        assert!(!is_generic_folder("進撃の巨人"));
        // Unbalanced paren in parent folder must not swallow directory separator
        assert_eq!(file_name_of("Show (US/S01E02.mkv"), "S01E02.mkv");
    }

    #[test]
    fn editions_including_apostrophe_and_start() {
        assert_eq!(movie_edition("Extended Edition.mkv"), "Extended Edition");
        assert_eq!(
            movie_edition("Blade Runner Collector's Edition (1982).mkv"),
            "Special Edition"
        );
        assert_eq!(
            movie_edition("Aliens.1986.Directors.Cut.1080p.mkv"),
            "Director's Cut"
        );
    }

    #[test]
    fn spanish_season_folders_and_parent_context() {
        assert_eq!(
            season_from_folder("Temporada 2"),
            (Some(FolderSeason::Number(2)), String::new())
        );
        assert_eq!(
            season_from_folder("2ª Temporada"),
            (Some(FolderSeason::Number(2)), String::new())
        );
        assert_eq!(
            season_from_folder("Segunda temporada"),
            (Some(FolderSeason::Number(2)), String::new())
        );
        assert_eq!(
            season_from_folder("Dark - Temporada 3"),
            (Some(FolderSeason::Number(3)), "Dark".into())
        );
        assert_eq!(
            season_from_folder("Especiales"),
            (Some(FolderSeason::Number(0)), String::new())
        );
        assert_eq!(
            season_from_folder("T2"),
            (Some(FolderSeason::Number(2)), String::new())
        );
        let p = analyze_parent_folders(
            &[
                "Temporada 2",
                "Dark (2017) {tmdb-70523}",
                "Series 4K",
                "Descargas",
            ],
            true,
        );
        assert_eq!(p.season, Some(2));
        assert_eq!(p.tmdb_id, "70523");
        assert_eq!(p.folders, vec!["Dark (2017) {tmdb-70523}"]);

        assert!(looks_like_episode("Dark/Temporada 2/05.mkv"));
        let ep = detect_episode("Dark/Temporada 2/05.mkv", "Dark");
        assert_eq!(ep.season, 2);
        assert_eq!(ep.episodes, vec![5]);
    }

    #[test]
    fn batch_episode_resolution_absolute_and_title() {
        let catalog = vec![
            CatalogEpisode {
                season: 1,
                episode: 1,
                title: "Secretos".into(),
                aired_date: "2017-12-01".into(),
            },
            CatalogEpisode {
                season: 1,
                episode: 2,
                title: "Mentiras".into(),
                aired_date: "2017-12-01".into(),
            },
            CatalogEpisode {
                season: 2,
                episode: 1,
                title: "Principios y finales".into(),
                aired_date: "2019-06-21".into(),
            },
            CatalogEpisode {
                season: 2,
                episode: 2,
                title: "Materia oscura".into(),
                aired_date: "2019-06-21".into(),
            },
        ];
        // Continuous/absolute episode 3 -> S02E01
        assert_eq!(
            resolve_episode_against_catalog(-1, &[3], None, "", &catalog),
            Some((2, vec![1]))
        );
        // Unnumbered file matched by episode title
        assert_eq!(
            resolve_episode_against_catalog(2, &[], None, "Materia oscura", &catalog),
            Some((2, vec![2]))
        );
    }

    #[test]
    fn skips_library_decade_and_3d_folders() {
        for f in [
            "Pelis - 1960",
            "Pelis - 1980",
            "Pelis - 2020",
            "Pelis - 3D",
            "3D",
            "Peliculas 3D",
            "Cine 80s",
        ] {
            assert!(is_generic_folder(f), "expected generic folder: {f}");
            let ctx = analyze_parent_folders(&[f], false);
            assert!(ctx.folders.is_empty(), "folder should be skipped: {f}");
        }
        // Real titles containing numbers/years must NOT be treated as generic.
        assert!(!is_generic_folder("Blade Runner 2049 (2017)"));
        assert!(!is_generic_folder("1997 - Rescate en Nueva York (1981)"));
    }
}
