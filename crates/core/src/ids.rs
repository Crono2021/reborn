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
/// The left part is 128 random bits so it is globally unique and reveals
/// nothing about the content. `domain` must be a plain DNS-like label set
/// (validated here) so it cannot inject header syntax.
pub fn new_message_id(domain: &str) -> Result<String, InvalidDomain> {
    validate_domain(domain)?;
    Ok(format!(
        "{}@{}",
        BASE32_NOPAD
            .encode(&random_bytes::<16>())
            .to_ascii_lowercase(),
        domain
    ))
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
        let m = new_message_id("reborn.invalid").unwrap();
        assert!(m.ends_with("@reborn.invalid"));
        assert!(new_message_id("bad>domain").is_err());
        assert!(new_message_id("a\r\nX-Injected: 1").is_err());
        assert!(new_message_id("").is_err());
    }
}
