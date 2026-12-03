//! Deterministic per-job / per-segment metadata derivation from a 256-bit
//! OS-CSPRNG seed.
//!
//! Because every per-article value (`Subject:`, `From:`, Message-ID domain,
//! yEnc `name=`, MKV `SegmentUID`) is derived from a private seed persisted
//! once per job, retries and resumes reproduce the exact same values while
//! two segments of the same file share no visible metadata on Usenet.

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};

const SUBJECT_LEN: (usize, usize) = (28, 44);
const YENC_NAME_LEN: (usize, usize) = (20, 32);
const DOMAIN_LABEL_LEN: (usize, usize) = (8, 14);
const LOCAL_PART_LEN: (usize, usize) = (6, 12);
const POSTER_TLDS: &[&str] = &["com", "net", "org", "info", "eu", "de", "nl"];

const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const LOWER_ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
const ALNUM: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SeedError {
    #[error("invalid obfuscation seed: expected 64 lowercase hex characters")]
    InvalidHex,
}

/// Private 256-bit seed stored per job in the local checkpoint DB.
/// Never published to Usenet or included in NZBs.
#[derive(Clone, PartialEq, Eq)]
pub struct ObfuscationSeed([u8; 32]);

impl std::fmt::Debug for ObfuscationSeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ObfuscationSeed([REDACTED])")
    }
}

/// Per-article obfuscated headers for one segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleMetadata {
    pub subject: String,
    pub poster: String,
    pub message_id_domain: String,
    pub yenc_name: String,
}

impl ObfuscationSeed {
    /// Generates a fresh 256-bit seed from the operating system CSPRNG.
    pub fn random() -> Self {
        Self(reborn_core::ids::random_bytes::<32>())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn to_hex(&self) -> String {
        HEXLOWER.encode(&self.0)
    }

    pub fn from_hex(hex: &str) -> Result<Self, SeedError> {
        if hex.len() != 64 {
            return Err(SeedError::InvalidHex);
        }
        let decoded = HEXLOWER
            .decode(hex.as_bytes())
            .map_err(|_| SeedError::InvalidHex)?;
        let arr: [u8; 32] = decoded.try_into().map_err(|_| SeedError::InvalidHex)?;
        Ok(Self(arr))
    }

    /// Derives unlinkable per-article metadata for `(file_id, segment_idx)`.
    pub fn article_metadata(&self, file_id: &str, segment_idx: u64) -> ArticleMetadata {
        let mut draw = SeededDraw::new(self.derive(b"article", file_id, segment_idx));
        let subj_len = draw.between(SUBJECT_LEN.0, SUBJECT_LEN.1);
        let subject = draw.string(ALNUM, ALNUM, subj_len);

        let dom_len = draw.between(DOMAIN_LABEL_LEN.0, DOMAIN_LABEL_LEN.1);
        let label = draw.string(LOWER, LOWER_ALNUM, dom_len);
        let tld = POSTER_TLDS[draw.below(POSTER_TLDS.len())];
        let message_id_domain = format!("{label}.{tld}");

        let local_len = draw.between(LOCAL_PART_LEN.0, LOCAL_PART_LEN.1);
        let local = draw.string(LOWER, LOWER_ALNUM, local_len);
        let poster = if draw.below(2) == 0 {
            format!("{local}@{message_id_domain}")
        } else {
            format!("{local} <{local}@{message_id_domain}>")
        };

        let yenc_len = draw.between(YENC_NAME_LEN.0, YENC_NAME_LEN.1);
        let yenc_name = draw.string(LOWER, LOWER_ALNUM, yenc_len);

        ArticleMetadata {
            subject,
            poster,
            message_id_domain,
            yenc_name,
        }
    }

    /// Derives a deterministic, non-zero 128-bit UID for container metadata
    /// (e.g. Matroska `SegmentUID`) for `file_id`.
    pub fn media_uid(&self, file_id: &str) -> [u8; 16] {
        let digest = self.derive(b"media-uid", file_id, 0);
        let mut uid = [0u8; 16];
        uid.copy_from_slice(&digest[..16]);
        // Matroska spec forbids an all-zero SegmentUID.
        if uid.iter().all(|&b| b == 0) {
            uid[0] = 1;
        }
        uid
    }

    /// Deterministically picks one newsgroup from `groups` for `file_id`
    /// (returns `None` only if `groups` is empty).
    pub fn pick_group<'a>(&self, file_id: &str, groups: &'a [String]) -> Option<&'a str> {
        if groups.is_empty() {
            return None;
        }
        if groups.len() == 1 {
            return Some(groups[0].as_str());
        }
        let mut draw = SeededDraw::new(self.derive(b"newsgroup", file_id, 0));
        let idx = draw.below(groups.len().min(256));
        Some(groups[idx].as_str())
    }

    fn derive(&self, tag: &[u8], file_id: &str, idx: u64) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"reborn-obfuscate/1");
        h.update((tag.len() as u32).to_le_bytes());
        h.update(tag);
        h.update((file_id.len() as u32).to_le_bytes());
        h.update(file_id.as_bytes());
        h.update(idx.to_le_bytes());
        h.update(self.0);
        h.finalize().into()
    }
}

/// Counter-mode SHA-256 byte generator for unbiased rejection sampling.
struct SeededDraw {
    key: [u8; 32],
    counter: u64,
    buf: [u8; 32],
    pos: usize,
}

impl SeededDraw {
    fn new(key: [u8; 32]) -> Self {
        let mut d = Self {
            key,
            counter: 0,
            buf: [0u8; 32],
            pos: 32,
        };
        d.refill();
        d
    }

    fn refill(&mut self) {
        let mut h = Sha256::new();
        h.update(self.key);
        h.update(self.counter.to_le_bytes());
        self.buf = h.finalize().into();
        self.counter += 1;
        self.pos = 0;
    }

    fn byte(&mut self) -> u8 {
        if self.pos == self.buf.len() {
            self.refill();
        }
        let b = self.buf[self.pos];
        self.pos += 1;
        b
    }

    fn below(&mut self, n: usize) -> usize {
        assert!((1..=256).contains(&n));
        let limit = 256 - 256 % n;
        loop {
            let b = self.byte() as usize;
            if b < limit {
                return b % n;
            }
        }
    }

    fn between(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }

    fn string(&mut self, first: &[u8], rest: &[u8], len: usize) -> String {
        (0..len)
            .map(|i| {
                let set = if i == 0 { first } else { rest };
                set[self.below(set.len())] as char
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn seed_hex_roundtrip_and_redacted_debug() {
        let seed = ObfuscationSeed::random();
        let hex = seed.to_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(ObfuscationSeed::from_hex(&hex).unwrap(), seed);
        assert!(format!("{seed:?}").contains("REDACTED"));
        assert!(!format!("{seed:?}").contains(&hex));
        assert!(ObfuscationSeed::from_hex("short").is_err());
        assert!(ObfuscationSeed::from_hex(&"z".repeat(64)).is_err());
    }

    #[test]
    fn article_metadata_is_deterministic_and_unlinkable_across_segments() {
        let seed = ObfuscationSeed::random();
        let a0 = seed.article_metadata("file-1", 0);
        let a0_again = seed.article_metadata("file-1", 0);
        assert_eq!(a0, a0_again);

        let mut subjects = HashSet::new();
        let mut posters = HashSet::new();
        let mut domains = HashSet::new();
        let mut yenc_names = HashSet::new();
        for idx in 0..500 {
            let m = seed.article_metadata("file-1", idx);
            assert!((SUBJECT_LEN.0..=SUBJECT_LEN.1).contains(&m.subject.len()));
            assert!(!m.subject.contains("yEnc"));
            assert!(!m.subject.contains(".mkv"));
            assert!(reborn_core::ids::validate_domain(&m.message_id_domain).is_ok());
            assert!(m.poster.contains(&m.message_id_domain));
            assert!((YENC_NAME_LEN.0..=YENC_NAME_LEN.1).contains(&m.yenc_name.len()));
            assert!(!m.yenc_name.contains('.'));
            assert!(subjects.insert(m.subject));
            assert!(posters.insert(m.poster));
            assert!(domains.insert(m.message_id_domain));
            assert!(yenc_names.insert(m.yenc_name));
        }
    }

    #[test]
    fn different_seeds_produce_different_media_uids() {
        let s1 = ObfuscationSeed::random();
        let s2 = ObfuscationSeed::random();
        let u1 = s1.media_uid("file-1");
        let u2 = s2.media_uid("file-1");
        assert_ne!(u1, u2);
        assert_eq!(u1, s1.media_uid("file-1"));
        assert!(u1.iter().any(|&b| b != 0));
    }

    #[test]
    fn pick_group_distributes_deterministically() {
        let seed = ObfuscationSeed::random();
        let groups = vec![
            "alt.binaries.flowed".to_string(),
            "alt.binaries.misc".to_string(),
            "alt.binaries.boneless".to_string(),
        ];
        let g = seed.pick_group("file-a", &groups).unwrap();
        assert_eq!(seed.pick_group("file-a", &groups).unwrap(), g);
        assert!(groups.iter().any(|x| x == g));
        assert_eq!(seed.pick_group("file-a", &[]), None);
    }
}
