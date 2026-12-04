//! Candidate scoring, duration verification and search query variants
//! combining tinyMediaManager's Dice bigram similarity with Spanish release
//! fallbacks (bilingual titles, uploader signature cleanup, ±5 min runtime check).

use regex::Regex;
use std::sync::LazyLock;

/// `Similarity.letterPairs` / `wordLetterPairs` using stack-allocated `[char; 2]`
/// bigrams uppercased in a single pass (zero per-bigram heap allocations).
fn word_letter_pairs_upper(s: &str) -> Vec<[char; 2]> {
    let mut out = Vec::with_capacity(s.len());
    let mut chars: Vec<char> = Vec::new();
    for word in s.split(char::is_whitespace) {
        chars.clear();
        for c in word.chars() {
            chars.extend(c.to_uppercase());
        }
        if chars.len() == 1 {
            chars.push(' ');
        }
        for w in chars.windows(2) {
            out.push([w[0], w[1]]);
        }
    }
    out
}

/// `Similarity.compareStrings`: Dice coefficient over word letter bigrams,
/// computed in O(n log n) via sorted merge-count (bit-for-bit identical to
/// tinyMediaManager's multiset intersection).
pub fn compare_strings(a: &str, b: &str) -> f32 {
    if a.eq_ignore_ascii_case(b) {
        return 1.0;
    }
    if (!a.is_ascii() || !b.is_ascii()) && a.to_lowercase() == b.to_lowercase() {
        return 1.0;
    }
    let mut p1 = word_letter_pairs_upper(a);
    let mut p2 = word_letter_pairs_upper(b);
    let union = p1.len() + p2.len();
    if union == 0 {
        return 0.0;
    }
    p1.sort_unstable();
    p2.sort_unstable();
    let (mut i, mut j, mut intersection) = (0usize, 0usize, 0usize);
    while i < p1.len() && j < p2.len() {
        match p1[i].cmp(&p2[j]) {
            std::cmp::Ordering::Equal => {
                intersection += 1;
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
        }
    }
    (2.0 * intersection as f64 / union as f64) as f32
}

/// `MetadataUtil.removeNonSearchCharacters`.
pub fn remove_non_search_characters(s: &str) -> String {
    s.chars()
        .map(|c| {
            if matches!(c, '\\' | '_' | '.' | ':' | '|') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

static YEAR_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^.* \d{4}$").expect("year suffix"));
static TRAILING_YEAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r" \d{4}$").expect("trailing year"));
static TRAILING_YEAR_WS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+\d{4}$").expect("trailing year ws"));

/// `MetadataUtil.calculateScore`.
pub fn calculate_score(search: &str, title: &str) -> f32 {
    let s1 = compare_strings(search, title);
    let s2 = compare_strings(search, &remove_non_search_characters(title));
    let mut s3 = 0.0;
    if YEAR_SUFFIX_RE.is_match(search) {
        let stripped = TRAILING_YEAR_RE.replace(search, "");
        s3 = compare_strings(&stripped, title);
    }
    s1.max(s3.max(s2))
}

/// `MetadataUtil.calculateYearPenalty`.
pub fn year_penalty(search_year: i32, result_year: i32) -> f32 {
    if search_year == 0 {
        return 0.0;
    }
    if result_year == 0 {
        return 0.11;
    }
    let diff = (search_year - result_year).abs();
    match diff {
        0 => 0.0,
        d if d > 100 => 0.11,
        d => 0.01 + d as f32 / 1000.0,
    }
}

/// Duration check for movies (when actual file duration and TMDB runtime are
/// both known). Returns `(penalty, mismatch)`:
/// - Difference `<= 5` minutes → `(0.0, false)` (confirmed).
/// - Difference `> 5` minutes → `(0.35, true)` (blocks false auto-pick on
///   remakes or unrelated films with the same title).
pub fn duration_check(actual_secs: Option<u64>, runtime_mins: Option<u64>) -> (f32, bool) {
    let (Some(secs), Some(mins)) = (actual_secs, runtime_mins) else {
        return (0.0, false);
    };
    if secs < 60 || mins == 0 {
        return (0.0, false);
    }
    let actual_mins = (secs + 30) / 60;
    let diff = actual_mins.abs_diff(mins);
    if diff > 5 { (0.35, true) } else { (0.0, false) }
}

/// Palantir's `tmm.json` → `titlePrefix`.
const TITLE_PREFIXES: &[&str] = &[
    "A", "An", "D'", "D`", "Das", "Der", "Des", "Die", "Du", "D´", "Ein", "Eine", "L'", "L`", "La",
    "Le", "Les", "L´", "The", "Un", "Une",
];

static SORTABLE_PREFIX_RES: LazyLock<Vec<(&'static str, &'static str, Regex)>> =
    LazyLock::new(|| {
        TITLE_PREFIXES
            .iter()
            .map(|&prefix| {
                let delim = if prefix.ends_with(['\'', '`', '´']) {
                    ""
                } else {
                    " "
                };
                let rx = Regex::new(&format!("(?i)^(.*), {}$", regex::escape(prefix)))
                    .expect("sortable prefix");
                (prefix, delim, rx)
            })
            .collect()
    });

/// `Utils.removeSortableName`: `"Matrix, The"` → `"The Matrix"`.
pub fn remove_sortable_name(title: &str) -> String {
    if !title.contains(", ") {
        return title.trim().to_string();
    }
    let mut t = title.to_string();
    for (prefix, delim, rx) in SORTABLE_PREFIX_RES.iter() {
        if let std::borrow::Cow::Owned(next) = rx.replace(&t, format!("{prefix}{delim}$1").as_str())
        {
            t = next;
        }
    }
    t.trim().to_string()
}

/// Generates fallback search queries from a cleaned title, ordered from most
/// faithful to more aggressive:
/// 1. The cleaned title itself.
/// 2. Without trailing uploader signature tokens (e.g. `danitralla1979`, `2023krom`).
/// 3. Both halves of a bilingual title (`Origen - Inception` or `Origen / Inception`).
/// 4. Without trailing 4-digit year.
pub fn query_variants(raw_title: &str) -> Vec<String> {
    static NICK_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\s+(?:[a-z]+\d{2,}|\d{2,}[a-z]+)$").expect("nick regex"));
    let mut out = Vec::new();
    let mut push = |s: String| {
        let trimmed = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if !trimmed.is_empty()
            && !out
                .iter()
                .any(|x: &String| x.eq_ignore_ascii_case(&trimmed))
        {
            out.push(trimmed);
        }
    };

    let base = remove_non_search_characters(&remove_sortable_name(raw_title));
    push(base.clone());

    let no_nick = NICK_RE.replace(&base, "").into_owned();
    push(no_nick.clone());

    // Bilingual split: "Origen - Inception" / "Origen / Inception"
    for sep in [" - ", " / "] {
        if let Some((left, right)) = base.split_once(sep) {
            if left.trim().len() >= 2 {
                push(left.trim().to_string());
            }
            if right.trim().len() >= 2 {
                push(right.trim().to_string());
            }
        }
    }

    // Parenthetical bilingual title: "Cosecha oscura (Dark Harvest)" -> both halves
    if let Some((before, rest)) = raw_title.split_once('(')
        && let Some((inside, _)) = rest.split_once(')')
    {
        let left = remove_non_search_characters(&remove_sortable_name(before));
        let right = remove_non_search_characters(&remove_sortable_name(inside));
        if left.trim().len() >= 2 {
            push(left);
        }
        if right.trim().len() >= 2 && !right.trim().chars().all(|c| c.is_ascii_digit()) {
            push(right);
        }
    }

    let no_year = TRAILING_YEAR_WS_RE.replace(&no_nick, "").into_owned();
    push(no_year);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity_and_duration() {
        assert_eq!(compare_strings("Dune", "dune"), 1.0);
        assert!(compare_strings("Blade Runner", "Blade Runner 2049") > 0.7);
        assert_eq!(duration_check(Some(8880), Some(148)), (0.0, false));
        assert_eq!(duration_check(Some(8880), Some(145)), (0.0, false));
        assert_eq!(duration_check(Some(8880), Some(110)), (0.35, true));
    }

    #[test]
    fn generates_bilingual_and_nick_variants() {
        let v = query_variants("Origen - Inception");
        assert!(v.iter().any(|s| s == "Origen"));
        assert!(v.iter().any(|s| s == "Inception"));
        let v2 = query_variants("Matrix danitralla1979");
        assert!(v2.iter().any(|s| s == "Matrix"));
    }
}
