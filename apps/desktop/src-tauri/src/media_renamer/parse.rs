//! File name parsing from tinyMediaManager 3.1.18: `ParserUtils`
//! (title/year), `MovieEdition`, `Utils` stacking markers, media file
//! types and `TvShowEpisodeAndSeasonParser`.

use regex::Regex;
use std::sync::LazyLock;

fn re(s: &str) -> Regex {
    super::cached_regex(s)
}

/// `ParserUtils.DELIMITER` as a regex character class.
const DELIMITER: &str = r"[\[\](){} _,.\-]";

/// `StringUtils.split(s, "[\\[\\](){} _,.-]")`: the characters of that
/// string are the separators; empty tokens are dropped.
fn split_delims(s: &str) -> Vec<String> {
    s.split(|c: char| "[\\](){} _,.-".contains(c))
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

const STOPWORDS: &[&str] = &[
    "1080",
    "1080i",
    "1080p",
    "2160p",
    "2160i",
    "3d",
    "480i",
    "480p",
    "576i",
    "576p",
    "720",
    "720i",
    "720p",
    "ac3",
    "ac3ld",
    "ac3md",
    "aoe",
    "atmos",
    "bd5",
    "bdrip",
    "bdrip",
    "blueray",
    "bluray",
    "brrip",
    "cam",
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
    "dsr",
    "dsrip",
    "dts",
    "dtv",
    "dubbed",
    "dutch",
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
    "emule",
    "etm",
    "extended",
    "fragment",
    "fs",
    "fps",
    "german",
    "h264",
    "hd",
    "hddvd",
    "hdrip",
    "hdtv",
    "hdtvrip",
    "hevc",
    "hrhd",
    "hrhdtv",
    "ind",
    "internal",
    "ld",
    "limited",
    "ma",
    "md",
    "multi",
    "multisubs",
    "nfo",
    "nfofix",
    "ntg",
    "ntsc",
    "ogg",
    "ogm",
    "pal",
    "pdtv",
    "proper",
    "pso",
    "r3",
    "r5",
    "read",
    "repack",
    "rerip",
    "remux",
    "retail",
    "roor",
    "rs",
    "rsvcd",
    "screener",
    "se",
    "subbed",
    "svcd",
    "swedish",
    "tc",
    "telecine",
    "telesync",
    "ts",
    "truehd",
    "uhd",
    "uncut",
    "unrated",
    "vcf",
    "vhs",
    "vhsrip",
    "webdl",
    "webrip",
    "workprint",
    "ws",
    "www",
    "x264",
    "xf",
    "xvid",
    "xvidvd",
    "xxx",
    "8bit",
    "10bit",
    "12bit",
];
const CLEANWORDS: &[&str] = &[r"24\.000", r"23\.976", r"23\.98", r"24\.00"];

/// Palantir's `badWord` lists are empty.
const BAD_WORDS: &[&str] = &[];

pub fn current_year() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // civil-from-days (Howard Hinnant)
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

/// `Utils.isValidImdbId`.
pub fn is_valid_imdb_id(s: &str) -> bool {
    s.len() >= 8 && s.starts_with("tt") && s[2..].bytes().all(|b| b.is_ascii_digit())
}

/// `ParserUtils.detectCleanTitleAndYear`: (title, year or "").
pub fn detect_clean_title_and_year(filename: &str) -> (String, String) {
    detect_clean_title_and_year_at(filename, current_year())
}

pub fn detect_clean_title_and_year_at(filename: &str, this_year: i32) -> (String, String) {
    if filename.is_empty() {
        return (String::new(), String::new());
    }
    let mut fname = re(r"\.[A-Za-z0-9_]{2,4}$")
        .replace(filename, "")
        .into_owned();
    fname = re(&format!(
        r"(?i){DELIMITER}\d{{3,4}}x\d{{3,4}}({DELIMITER}|$)"
    ))
    .replace(&fname, " ")
    .into_owned();
    for cw in CLEANWORDS {
        fname = re(&format!("(?i){DELIMITER}{cw}"))
            .replace(&fname, " ")
            .into_owned();
    }

    // [optionals]
    let mut opt: Vec<String> = Vec::new();
    let groups: Vec<(String, String)> = re(r"\[(.*?)\]")
        .captures_iter(&fname)
        .map(|c| (c[0].to_string(), c[1].to_string()))
        .collect();
    for (whole, inner) in groups {
        opt.extend(split_delims(&inner));
        fname = fname.replace(&whole, "");
    }

    // OTR recordings
    if let Some(c) = re(r"^.*?(_\d{2}\.\d{2}\.\d{2}[_ ]+\d{2}-\d{2}_).*$").captures(&fname)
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
        for stop in STOPWORDS {
            if word.eq_ignore_ascii_case(stop) {
                word.clear();
                if i < first_stop && i >= 2 {
                    first_stop = i;
                }
            }
        }
        if is_valid_imdb_id(word) {
            word.clear();
        }
    }

    let mut year = String::new();
    for i in (1..s.len()).rev() {
        if is_4_digits(&s[i]) {
            let y: i32 = s[i].parse().unwrap_or(0);
            if y > 1800 && y < this_year + 5 {
                year = std::mem::take(&mut s[i]);
                break;
            }
        }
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
        let lower = word.to_lowercase();
        if BAD_WORDS
            .iter()
            .any(|b| re(&format!("^(?:{b})$")).is_match(&lower))
        {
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

/// `ParserUtils.detectImdbId`.
pub fn detect_imdb_id(text: &str) -> String {
    re(r"(tt\d{6,})")
        .captures(text)
        .map(|c| c[1].to_string())
        .unwrap_or_default()
}

// ------------------------------------------------------------- editions --

/// `MovieEdition`, in the order `MovieEdition.values()` sorts them (by
/// title): (title, pattern).
const EDITIONS: &[(&str, &str)] = &[
    ("Director's Cut", r"(?i).Director.?s.(Cut|Edition|Version)"),
    ("Extended Edition", r"(?i).Extended.(Cut|Edition|Version)?"),
    ("IMAX", r"(?i)^(IMAX|.*?.IMAX).(Cut|Edition|Version)?"),
    (
        "Special Edition",
        r"(?i).(Special|Remastered|Collectors|Ultimate|Final).(Cut|Edition|Version)",
    ),
    (
        "Theatrical Edition",
        r"(?i).Theatrical.(Cut|Edition|Version)?",
    ),
    ("Uncut", r"(?i).Uncut.(Cut|Edition|Version)?"),
    ("Unrated", r"(?i).Unrated.(Cut|Edition|Version)?"),
];

/// `MovieEdition.getMovieEditionFromString`: the edition title ("" = none).
pub fn movie_edition(s: &str) -> String {
    for (title, pattern) in EDITIONS {
        if re(pattern).is_match(s) {
            return title.to_string();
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
/// `Utils.getStackingMarker` (file name with extension).
pub fn stacking_marker(filename: &str) -> String {
    for p in STACKING.iter() {
        if let Some(c) = p.captures(filename) {
            return c[2].to_string();
        }
    }
    String::new()
}

/// `Utils.cleanStackingMarkers`.
pub fn clean_stacking_markers(filename: &str) -> String {
    for p in STACKING.iter() {
        if let Some(c) = p.captures(filename) {
            return format!("{}{}", &c[1], &c[3]);
        }
    }
    filename.to_string()
}

/// `Utils.getStackingNumber`.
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

/// What `MediaFileHelper.parseMediaFileType` would call a video file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoRole {
    Main,
    Sample,
    Trailer,
    Extra,
}

pub fn video_role(basename: &str, folder: &str) -> VideoRole {
    let folder_l = folder.to_lowercase();
    let extras_folders = [
        "behind the scenes",
        "behindthescenes",
        "deleted scenes",
        "deletedscenes",
        "featurettes",
        "interviews",
        "scenes",
        "shorts",
        "other",
        "extras",
        "extra",
    ];
    if re(r"(?i)^(.*[\[\]()_.\-]+)?extras?[\[\]()_.\-]+.*$").is_match(basename)
        || re(r"(?i).*-(behindthescenes|deleted|featurette|interview|scene|short|other)$")
            .is_match(basename)
        || extras_folders.contains(&folder_l.as_str())
    {
        return VideoRole::Extra;
    }
    if re(r"(?i).*[\[\]()_.\-]+trailer[\[\]()_.\-]?$").is_match(basename)
        || basename.eq_ignore_ascii_case("movie-trailer")
        || folder_l == "trailer"
        || folder_l == "trailers"
    {
        return VideoRole::Trailer;
    }
    if re(r"(?i).*[\[\]()_.\-]+sample[\[\]()_.\-]?$").is_match(basename)
        || basename.eq_ignore_ascii_case("sample")
        || folder_l == "sample"
    {
        return VideoRole::Sample;
    }
    VideoRole::Main
}

// ------------------------------------------------------------- TV shows --

static SEASON_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(staffel|season|series)[\s_.\-]*(\d{1,4})"));
static EPISODE_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[epx_\-]+(\d{1,4})"));
static EPISODE_PATTERN2: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:episode|ep)[. _\-]*(\d{1,4})"));
static ROMAN_PATTERN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(part|pt)[._\s]+([MDCLXVI]+)"));
static SEASON_MULTI_EP: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)s(\d{1,4})[ ]?((?:([epx_.\-]+\d{1,4})+))"));
/// `(\d{1,4})(?=x)((?:([epx]+\d{1,4})+))` without the look-ahead.
static SEASON_MULTI_EP2: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(\d{1,4})(x[epx]*\d{1,4}(?:[epx]+\d{1,4})*)"));
static DATE1: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{4})[.\-]([0-9]{2})[.\-]([0-9]{2})"));
static DATE2: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{2})[.\-]([0-9]{2})[.\-]([0-9]{4})"));
static FOLDER_PART: LazyLock<Regex> = LazyLock::new(|| re(r"(.*[/\\])"));

/// `ParserUtils.removeStopwordsAndBadwordsFromTvEpisodeName`.
pub fn remove_tv_stopwords(filename: &str) -> String {
    let mut f = re(&format!(
        r"(?i){DELIMITER}\d{{3,4}}x\d{{3,4}}({DELIMITER}|$)"
    ))
    .replace(filename, " ")
    .into_owned();
    for s in STOPWORDS {
        let p = re(&format!(
            "(?i){DELIMITER}{}({DELIMITER}|$)",
            regex::escape(s)
        ));
        // Java's replaceAll does not re-scan the replaced text; neither does
        // replace_all, but a delimiter consumed by one match cannot start the
        // next one in either engine.
        f = p.replace_all(&f, " ").into_owned();
    }
    f
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EpisodeMatch {
    pub season: i32,
    pub episodes: Vec<i32>,
    pub name: String,
    /// `yyyy-MM-dd` for date based episodes.
    pub date: Option<String>,
    pub stacking_marker_found: bool,
}

fn file_name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// `TvShowEpisodeAndSeasonParser.detectEpisodeFromFilenameAlternative`.
/// `relative` is the path from the TV show folder.
pub fn detect_episode(relative: &str, show_name: &str) -> EpisodeMatch {
    let mut result = detect(file_name_of(relative), show_name);
    if !result.episodes.is_empty() && result.season == -1 {
        result.season = detect(relative, show_name).season;
    } else if result.season == -1 && result.episodes.is_empty() {
        result = detect(relative, show_name);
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

/// `TvShowEpisodeAndSeasonParser.detect`.
pub fn detect(name_in: &str, showname: &str) -> EpisodeMatch {
    let mut result = EpisodeMatch {
        season: -1,
        ..Default::default()
    };
    let mut name = name_in.to_string();
    let filename = file_name_of(name_in).to_string();
    let fl = filename.to_lowercase();
    if re(r"^(video_ts|vts_\d\d_\d)\.(vob|bup|ifo)$").is_match(&fl)
        || re(r"^(index\.bdmv|movieobject\.bdmv|\d{5}\.m2ts)$").is_match(&fl)
    {
        name = name_in[..name_in.len() - filename.len()].to_string();
    }
    let mut basename = remove_tv_stopwords(&name);
    let mut foldername = String::new();
    if let Some(c) = FOLDER_PART.captures(&basename) {
        foldername = c[1].to_string();
        basename = FOLDER_PART.replace_all(&basename, "").into_owned();
    }
    if basename.is_empty() && foldername.is_empty() {
        return result;
    }
    if !showname.is_empty() {
        let q = regex::escape(showname);
        basename = re(&format!("(?i)^{q}"))
            .replace_all(&basename, "")
            .into_owned();
        basename = re(&format!("(?i) {q} "))
            .replace_all(&basename, "")
            .into_owned();
    }
    basename = re(r"\.[A-Za-z0-9_]{1,4}$")
        .replace(&basename, "")
        .into_owned();
    basename = re(r"[(\[]\d{4}[)\]]").replace(&basename, "").into_owned();
    basename.push(' ');

    result.stacking_marker_found = !stacking_marker(&filename).is_empty();
    result.name = basename.trim().to_string();

    let full = format!("{foldername}{basename}");
    if let Some(c) = SEASON_PATTERN.captures(&full) {
        result.season = c[2].parse().unwrap_or(result.season);
    }

    let mut last_found = 0;
    for c in SEASON_MULTI_EP.captures_iter(&full) {
        let s: i32 = c[1].parse().unwrap_or(-1);
        for m in EPISODE_PATTERN.captures_iter(&c[2]) {
            let ep: i32 = m[1].parse().unwrap_or(0);
            if ep > 0 && !result.episodes.contains(&ep) && (last_found == 0 || last_found + 1 == ep)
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
            let ep: i32 = m[1].parse().unwrap_or(0);
            if ep > 0 && !result.episodes.contains(&ep) {
                result.episodes.push(ep);
            }
        }
        if s >= 0 {
            result.season = s;
        }
    }

    if result.episodes.is_empty() {
        for m in EPISODE_PATTERN2.captures_iter(&basename) {
            let ep: i32 = m[1].parse().unwrap_or(0);
            if ep > 0 && !result.episodes.contains(&ep) {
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

    // multiple numbers: get consecutive ones
    let delimited = basename.replace('|', "_");
    let delimited = re(r"(\d+)").replace_all(&delimited, "$1|");
    let delimited: String = delimited
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '|')
        .collect();
    let numbers: Vec<&str> = java_split(&delimited, '|');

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

/// Java's `String.split(regex)`: trailing empty strings are removed.
fn java_split(s: &str, sep: char) -> Vec<&str> {
    let mut parts: Vec<&str> = s.split(sep).collect();
    while parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    parts
}

fn post_clean(mut r: EpisodeMatch) -> EpisodeMatch {
    r.episodes.sort_unstable();
    r
}

/// True when the name carries an explicit season/episode marker
/// (`S01E02`, `1x02`, `Season 1`, `Episode 2`). Used to tell TV episodes
/// from movies when the user did not say which they are (tmm knows it from
/// the data source type instead).
pub fn looks_like_episode(relative: &str) -> bool {
    let name = remove_tv_stopwords(relative);
    let file = file_name_of(&name);
    SEASON_MULTI_EP.is_match(file)
        || re(r"(?i)(^|[^0-9a-z])\d{1,2}x\d{2,3}([^0-9a-z]|$)").is_match(file)
        || EPISODE_PATTERN2.is_match(file)
            && re(r"(?i)(^|[^a-z])(episode|ep)[. _\-]*\d").is_match(file)
        || SEASON_PATTERN.is_match(&name)
}

/// `TvShowEpisodeAndSeasonParser.cleanEpisodeTitle`.
pub fn clean_episode_title(title: &str, show_name: &str) -> String {
    let base = remove_tv_stopwords(title);
    let mut basename = file_name_of(&base)
        .rsplit_once('.')
        .map(|(b, _)| b.to_string())
        .unwrap_or_else(|| file_name_of(&base).to_string());
    basename = FOLDER_PART.replace_all(&basename, "").into_owned();
    basename.push(' ');
    if !show_name.is_empty() {
        let q = regex::escape(show_name);
        basename = re(&format!("(?i)^{q}"))
            .replace_all(&basename, "")
            .into_owned();
        basename = re(&format!("(?i) {q} "))
            .replace_all(&basename, "")
            .into_owned();
    }
    basename = re(r"\.[A-Za-z0-9_]{1,4}$")
        .replace(&basename, "")
        .into_owned();
    basename = re(r"[(\[]\d{4}[)\]]").replace(&basename, "").into_owned();
    remove_episode_variants(&basename)
}

fn remove_episode_variants(title: &str) -> String {
    let backup = title.to_string();
    let mut t = title.to_string();
    for p in [
        r"[Ss]([0-9]+)[\]\[ _.\-]*[Ee]([0-9]+)",
        r"[ _.\-]()[Ee][Pp]?_?([0-9]+)",
        r"([0-9]{4})[.\-]([0-9]{2})[.\-]([0-9]{2})",
        r"([0-9]{2})[.\-]([0-9]{2})[.\-]([0-9]{4})",
        r"[\\/._ \[(\-]([0-9]+)x([0-9]+)",
        r"[/ _.\-]p(?:ar)?t[ _.\-]()([ivx]+)",
        r"[epx_\-]+(\d{1,3})",
        r"episode[. _\-]*(\d{1,3})",
        r"(part|pt)[._\s]+([MDCLXVI]+)",
        r"(staffel|season|series)[\s_.\-]*(\d{1,4})",
        r"s(\d{1,4})[ ]?((?:([epx_.\-]+\d{1,3})+))",
        r"(\d{1,4})(x[epx]*\d{1,3}(?:[epx]+\d{1,3})*)",
    ] {
        t = re(p).replace_all(&t, "").into_owned();
    }
    let ret = split_delims(&t).join(" ");
    if ret.trim().is_empty() {
        split_delims(&backup).join(" ")
    } else {
        ret
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ty(s: &str) -> (String, String) {
        detect_clean_title_and_year_at(s, 2026)
    }

    #[test]
    fn titles_and_years() {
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
        assert_eq!(ty("Movie.tt0133093.720p.mkv"), ("Movie".into(), "".into()));
        assert_eq!(ty("Film.2099.mkv"), ("Film 2099".into(), "".into()));
        // stop words before the third token do not cut the title
        assert_eq!(ty("HD.Movie.2001.mkv"), ("Movie".into(), "2001".into()));
    }

    #[test]
    fn editions() {
        assert_eq!(
            movie_edition("Blade.Runner.1982.Directors.Cut.1080p"),
            "Director's Cut"
        );
        assert_eq!(
            movie_edition("Aliens.1986.Special.Edition"),
            "Special Edition"
        );
        assert_eq!(
            movie_edition("Movie.2010.Extended.1080p"),
            "Extended Edition"
        );
        assert_eq!(movie_edition("Movie.2010.1080p"), "");
    }

    #[test]
    fn stacking() {
        assert_eq!(stacking_marker("Movie.2000.CD1.avi"), "CD1");
        assert_eq!(stacking_number("Movie.2000.CD2.avi"), 2);
        assert_eq!(stacking_marker("Movie part 2.mkv"), "part 2");
        assert_eq!(stacking_number("movie-b.avi"), 2);
        assert_eq!(stacking_marker("movie 1of2.avi"), "1of2");
        assert_eq!(stacking_number("movie 1of2.avi"), 1);
        assert_eq!(
            clean_stacking_markers("Movie.2000.CD1.avi"),
            "Movie.2000.avi"
        );
        assert_eq!(stacking_marker("Movie.2000.mkv"), "");
    }

    #[test]
    fn episodes() {
        let r = detect_episode("Breaking.Bad.S01E02.720p.mkv", "Breaking Bad");
        assert_eq!((r.season, r.episodes.clone()), (1, vec![2]));
        let r = detect_episode("Show.S02E03E04.mkv", "");
        assert_eq!((r.season, r.episodes.clone()), (2, vec![3, 4]));
        let r = detect_episode("Show - 3x07 - Title.avi", "Show");
        assert_eq!((r.season, r.episodes.clone()), (3, vec![7]));
        let r = detect_episode("Season 2/Show - 05.mkv", "Show");
        assert_eq!((r.season, r.episodes.clone()), (2, vec![5]));
        let r = detect_episode("Show.S01E01-E02.mkv", "Show");
        assert_eq!(r.episodes, vec![1, 2]);
        let r = detect_episode("Show 2023-05-01.mkv", "Show");
        assert_eq!(
            (r.season, r.date.clone()),
            (2023, Some("2023-05-01".into()))
        );
        let r = detect_episode("Show.Part.IV.mkv", "Show");
        assert_eq!(r.episodes, vec![4]);
    }

    #[test]
    fn episode_or_movie() {
        assert!(looks_like_episode("The.Office.S03E10.mkv"));
        assert!(looks_like_episode("Season 1/01.mkv"));
        assert!(looks_like_episode("Friends 1x05.avi"));
        assert!(!looks_like_episode("Oceans.Eleven.2001.1080p.mkv"));
        assert!(!looks_like_episode("2001.A.Space.Odyssey.1968.mkv"));
        assert!(!looks_like_episode("Movie.1920x1080.mkv"));
    }

    #[test]
    fn roles() {
        assert_eq!(video_role("Movie-sample", "x"), VideoRole::Sample);
        assert_eq!(video_role("Movie-trailer", "x"), VideoRole::Trailer);
        assert_eq!(video_role("anything", "Featurettes"), VideoRole::Extra);
        assert_eq!(video_role("Movie.2000.1080p", "Movie"), VideoRole::Main);
    }

    #[test]
    fn episode_titles() {
        assert_eq!(
            clean_episode_title("Show.S01E02.The.Title.mkv", "Show"),
            "The Title"
        );
        // as in tmm: the stop word becomes a space, so `getBaseName` cuts at
        // the last remaining dot
        assert_eq!(
            clean_episode_title("Show.S01E02.The.Title.720p.mkv", "Show"),
            "The"
        );
    }
}
