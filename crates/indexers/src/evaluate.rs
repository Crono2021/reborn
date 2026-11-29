//! Match evaluation.
//!
//! | level         | meaning                                                         | reuse |
//! |---------------|-----------------------------------------------------------------|-------|
//! | `Confirmed`   | SHA-256 of the content equals the source's SHA-256              | automatic |
//! | `Probable`    | same normalized name and compatible size, hash unknown         | manual review only |
//! | `Unverified`  | some similarity (name or size) only                             | never automatic |
//! | `None`        | nothing comparable                                              | — |
//! | `Unavailable` | candidate's articles are missing on the server                  | never |
//!
//! Names and sizes can be equal for different files; a torrent info-hash is
//! not a file hash; an article existing on a server says nothing about its
//! content. Only hashes confirm identity.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchLevel {
    None,
    Unavailable,
    Unverified,
    Probable,
    Confirmed,
}

impl MatchLevel {
    /// Only confirmed matches may be reused without a human decision.
    pub fn auto_reusable(self) -> bool {
        self == MatchLevel::Confirmed
    }
}

/// What we know about the content we want to publish.
#[derive(Debug, Clone, Default)]
pub struct SourceFacts {
    pub name: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
}

/// What we know about an existing publication.
#[derive(Debug, Clone, Default)]
pub struct CandidateFacts {
    pub name: String,
    /// Payload size if known exactly (e.g. yEnc `size=`), or article bytes.
    pub size: Option<u64>,
    /// `true` when `size` is the exact payload size; NZB/indexer sizes are
    /// usually article sizes (yEnc overhead ≈ 1–4 %).
    pub size_is_exact: bool,
    /// Hash established by a full verification or by our own catalog.
    pub sha256: Option<String>,
    /// `Some(false)` if an availability check found missing articles.
    pub available: Option<bool>,
}

pub fn normalize_name(n: &str) -> String {
    n.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn size_compatible(src: u64, cand: u64, exact: bool) -> bool {
    if exact {
        src == cand
    } else {
        // article bytes are larger than the payload by the yEnc overhead
        cand >= src && (cand as f64) <= src as f64 * 1.06 + 4096.0
    }
}

pub fn evaluate_candidate(src: &SourceFacts, cand: &CandidateFacts) -> MatchLevel {
    if cand.available == Some(false) {
        return MatchLevel::Unavailable;
    }
    if let (Some(a), Some(b)) = (&src.sha256, &cand.sha256) {
        return if a.eq_ignore_ascii_case(b)
            && src
                .size
                .zip(cand.size)
                .is_none_or(|(x, y)| x == y || !cand.size_is_exact)
        {
            MatchLevel::Confirmed
        } else {
            MatchLevel::None
        };
    }
    let name_eq = !src.name.is_empty() && normalize_name(&src.name) == normalize_name(&cand.name);
    let size_ok = match (src.size, cand.size) {
        (Some(a), Some(b)) => Some(size_compatible(a, b, cand.size_is_exact)),
        _ => None,
    };
    match (name_eq, size_ok) {
        (true, Some(true)) => MatchLevel::Probable,
        (true, Some(false)) => MatchLevel::None,
        (true, None) | (false, Some(true)) => MatchLevel::Unverified,
        _ => MatchLevel::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src() -> SourceFacts {
        SourceFacts {
            name: "My.Holiday.2024.mkv".into(),
            size: Some(1_000_000),
            sha256: None,
        }
    }

    #[test]
    fn name_and_size_are_never_confirmation() {
        let c = CandidateFacts {
            name: "my holiday 2024 mkv".into(),
            size: Some(1_000_000),
            size_is_exact: true,
            ..Default::default()
        };
        let m = evaluate_candidate(&src(), &c);
        assert_eq!(m, MatchLevel::Probable);
        assert!(!m.auto_reusable());
    }

    #[test]
    fn hash_confirms_or_refutes() {
        let mut s = src();
        s.sha256 = Some("ab".repeat(32));
        let ok = CandidateFacts {
            name: "other".into(),
            sha256: Some("AB".repeat(32)),
            size: Some(1_000_000),
            size_is_exact: true,
            ..Default::default()
        };
        assert_eq!(evaluate_candidate(&s, &ok), MatchLevel::Confirmed);
        let bad = CandidateFacts {
            sha256: Some("cd".repeat(32)),
            ..ok.clone()
        };
        assert_eq!(
            evaluate_candidate(&s, &bad),
            MatchLevel::None,
            "same name, different hash = different file"
        );
    }

    #[test]
    fn article_sizes_and_unavailability() {
        let c = CandidateFacts {
            name: "My Holiday 2024.mkv".into(),
            size: Some(1_030_000),
            size_is_exact: false,
            ..Default::default()
        };
        assert_eq!(evaluate_candidate(&src(), &c), MatchLevel::Probable);
        let too_big = CandidateFacts {
            size: Some(2_000_000),
            ..c.clone()
        };
        assert_eq!(evaluate_candidate(&src(), &too_big), MatchLevel::None);
        let gone = CandidateFacts {
            available: Some(false),
            ..c
        };
        assert_eq!(evaluate_candidate(&src(), &gone), MatchLevel::Unavailable);
        let only_size = CandidateFacts {
            name: "unrelated".into(),
            size: Some(1_000_000),
            size_is_exact: true,
            ..Default::default()
        };
        assert_eq!(
            evaluate_candidate(&src(), &only_size),
            MatchLevel::Unverified
        );
    }
}
