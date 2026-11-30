//! Random identifiers from the operating system CSPRNG.

use data_encoding::BASE32_NOPAD;

/// `n` random bytes from the OS CSPRNG. Panics only if the OS RNG is
/// unavailable, which is unrecoverable for a program that issues tokens.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("operating system random number generator unavailable");
    buf
}

/// 128-bit random identifier, lowercase base32 without padding (26 chars).
/// Used for obfuscated file names: only `[a-z2-7]`, safe in yEnc headers,
/// NZB subjects and every filesystem.
pub fn random_name_id() -> String {
    BASE32_NOPAD
        .encode(&random_bytes::<16>())
        .to_ascii_lowercase()
}

/// 256-bit random token, lowercase hex (64 chars). Used for worker tokens,
/// enrollment tokens and lease tokens.
pub fn random_token() -> String {
    data_encoding::HEXLOWER.encode(&random_bytes::<32>())
}

/// A fresh Message-ID (RFC 5536 `<left@right>`), without angle brackets.
///
/// The left part is 22–30 random letters and digits (at least 131 bits), so
/// it is globally unique and reveals nothing about the content. Its length
/// varies so that the IDs do not share one recognisable fixed-width format.
/// `domain` must be a plain DNS-like label set (validated here) so it cannot
/// inject header syntax.
pub fn new_message_id(domain: &str) -> Result<String, InvalidDomain> {
    validate_domain(domain)?;
    let mut d = Draw::new();
    let len = d.between(MSGID_LEN.0, MSGID_LEN.1);
    Ok(format!("{}@{}", d.string(ALNUM, ALNUM, len), domain))
}

/// Length range of the random left part of a Message-ID. 62^22 > 2^130.
const MSGID_LEN: (usize, usize) = (22, 30);
/// Length range of the random label of a poster domain. Long enough that a
/// random label is practically never a real, registered domain (36^8 ≈ 2.8e12
/// combinations against a few hundred million registered names).
const DOMAIN_LABEL_LEN: (usize, usize) = (8, 14);
/// Length range of the random mailbox name of a poster.
const LOCAL_PART_LEN: (usize, usize) = (6, 12);
/// Common top-level domains, so poster domains look like ordinary ones.
const POSTER_TLDS: &[&str] = &["com", "net", "org", "info", "eu", "de", "nl"];

const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const LOWER_ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
const ALNUM: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// A random domain for one upload (poster address and Message-IDs), e.g.
/// `k2v9qmzt4h.net`. Uploads must not share a fixed domain: it would let
/// anyone link every upload made with reborn by searching for it.
pub fn random_domain() -> String {
    let mut d = Draw::new();
    let len = d.between(DOMAIN_LABEL_LEN.0, DOMAIN_LABEL_LEN.1);
    let label = d.string(LOWER, LOWER_ALNUM, len);
    let tld = POSTER_TLDS[d.below(POSTER_TLDS.len())];
    format!("{label}.{tld}")
}

/// A random `From:` value for one upload at `domain`, either
/// `name@domain` or `name <name@domain>` (both forms are common).
pub fn random_poster(domain: &str) -> String {
    let mut d = Draw::new();
    let len = d.between(LOCAL_PART_LEN.0, LOCAL_PART_LEN.1);
    let local = d.string(LOWER, LOWER_ALNUM, len);
    if d.below(2) == 0 {
        format!("{local}@{domain}")
    } else {
        format!("{local} <{local}@{domain}>")
    }
}

/// Unbiased random choices from the OS CSPRNG, drawn from a small buffer.
struct Draw {
    buf: [u8; 64],
    pos: usize,
}

impl Draw {
    fn new() -> Self {
        Self {
            buf: random_bytes(),
            pos: 0,
        }
    }

    fn byte(&mut self) -> u8 {
        if self.pos == self.buf.len() {
            self.buf = random_bytes();
            self.pos = 0;
        }
        self.pos += 1;
        self.buf[self.pos - 1]
    }

    /// Uniform in `0..n` (`1 <= n <= 256`), by rejection sampling.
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

    /// Uniform in `lo..=hi`.
    fn between(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }

    /// `len` characters: the first from `first`, the rest from `rest`.
    fn string(&mut self, first: &[u8], rest: &[u8], len: usize) -> String {
        (0..len)
            .map(|i| {
                let set = if i == 0 { first } else { rest };
                set[self.below(set.len())] as char
            })
            .collect()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("invalid Message-ID domain: only letters, digits, '-' and '.' are allowed")]
pub struct InvalidDomain;

pub fn validate_domain(domain: &str) -> Result<(), InvalidDomain> {
    let ok = !domain.is_empty()
        && domain.len() <= 253
        && domain.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !l.starts_with('-')
        });
    if ok { Ok(()) } else { Err(InvalidDomain) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_well_formed() {
        let mut seen = HashSet::new();
        for _ in 0..10_000 {
            let id = random_name_id();
            assert_eq!(id.len(), 26);
            assert!(
                id.chars()
                    .all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c))
            );
            assert!(seen.insert(id));
        }
        assert_eq!(random_token().len(), 64);
    }

    #[test]
    fn message_ids() {
        let m = new_message_id("example.invalid").unwrap();
        assert!(m.ends_with("@example.invalid"));
        assert!(new_message_id("bad>domain").is_err());
        assert!(new_message_id("a\r\nX-Injected: 1").is_err());
        assert!(new_message_id("").is_err());
    }

    #[test]
    fn message_id_left_parts_are_random_alnum_of_varying_length() {
        let mut seen = HashSet::new();
        let mut lengths = HashSet::new();
        for _ in 0..10_000 {
            let m = new_message_id("abc.net").unwrap();
            let (left, right) = m.split_once('@').unwrap();
            assert_eq!(right, "abc.net");
            assert!((MSGID_LEN.0..=MSGID_LEN.1).contains(&left.len()), "{m}");
            assert!(left.bytes().all(|b| b.is_ascii_alphanumeric()), "{m}");
            lengths.insert(left.len());
            assert!(seen.insert(m));
        }
        assert_eq!(lengths.len(), MSGID_LEN.1 - MSGID_LEN.0 + 1);
    }

    #[test]
    fn random_domains_are_valid_and_unique() {
        let mut seen = HashSet::new();
        let mut tlds = HashSet::new();
        for _ in 0..10_000 {
            let d = random_domain();
            assert!(validate_domain(&d).is_ok(), "{d}");
            let (label, tld) = d.split_once('.').unwrap();
            assert!((DOMAIN_LABEL_LEN.0..=DOMAIN_LABEL_LEN.1).contains(&label.len()));
            assert!(label.as_bytes()[0].is_ascii_lowercase(), "{d}");
            assert!(POSTER_TLDS.contains(&tld));
            tlds.insert(tld.to_string());
            assert!(seen.insert(d));
        }
        assert_eq!(tlds.len(), POSTER_TLDS.len());
    }

    #[test]
    fn random_posters_use_the_domain_and_both_forms() {
        let (mut bare, mut named) = (0, 0);
        for _ in 0..1_000 {
            let p = random_poster("abc.net");
            assert!(p.bytes().all(|b| (0x20..0x7f).contains(&b)), "{p}");
            match p.split_once(" <") {
                Some((name, addr)) => {
                    assert_eq!(addr, format!("{name}@abc.net>"));
                    named += 1;
                }
                None => {
                    let local = p.strip_suffix("@abc.net").unwrap();
                    assert!((LOCAL_PART_LEN.0..=LOCAL_PART_LEN.1).contains(&local.len()));
                    assert!(local.bytes().all(|b| LOWER_ALNUM.contains(&b)));
                    bare += 1;
                }
            }
        }
        assert!(bare > 0 && named > 0);
    }

    #[test]
    fn draw_stays_in_range() {
        let mut d = Draw::new();
        for n in [1, 2, 7, 62, 255, 256] {
            for _ in 0..1_000 {
                assert!(d.below(n) < n);
            }
        }
        for _ in 0..1_000 {
            assert!((3..=5).contains(&d.between(3, 5)));
        }
    }
}
