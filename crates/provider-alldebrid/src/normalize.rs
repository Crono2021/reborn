//! Link classification and normalization (first de-duplication level).
//!
//! The normalized form is a de-duplication key, never a URL that is fetched.

use data_encoding_lite::base32_to_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Magnet,
    Http,
}

fn is_hex_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_b32_hash(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_alphabetic() || (b'2'..=b'7').contains(&b))
}

pub fn classify_link(link: &str) -> Option<LinkKind> {
    let l = link.trim();
    if l.len() > 8192 || l.chars().any(|c| c.is_control()) {
        return None;
    }
    if l.to_ascii_lowercase().starts_with("magnet:?") || is_hex_hash(l) || is_b32_hash(l) {
        return Some(LinkKind::Magnet);
    }
    let u = url::Url::parse(l).ok()?;
    (matches!(u.scheme(), "http" | "https") && u.host_str().is_some()).then_some(LinkKind::Http)
}

/// Extracts the BitTorrent info-hash (lowercase hex) from a magnet or bare hash.
pub fn magnet_info_hash(link: &str) -> Option<String> {
    let l = link.trim();
    let raw = if is_hex_hash(l) || is_b32_hash(l) {
        l.to_string()
    } else {
        let q = l.get(8..)?; // after "magnet:?"
        url::form_urlencoded::parse(q.as_bytes())
            .filter(|(k, _)| k == "xt")
            .find_map(|(_, v)| v.strip_prefix("urn:btih:").map(str::to_string))?
    };
    if is_hex_hash(&raw) {
        Some(raw.to_ascii_lowercase())
    } else if is_b32_hash(&raw) {
        base32_to_hex(&raw.to_ascii_uppercase())
    } else {
        None
    }
}

pub fn normalize_link(link: &str) -> Option<String> {
    match classify_link(link)? {
        LinkKind::Magnet => magnet_info_hash(link).map(|h| format!("magnet:?xt=urn:btih:{h}")),
        LinkKind::Http => {
            let mut u = url::Url::parse(link.trim()).ok()?;
            u.set_fragment(None);
            if u.scheme() == "http" {
                u.set_scheme("https").ok()?;
            }
            if u.port() == Some(443) || u.port() == Some(80) {
                u.set_port(None).ok()?;
            }
            let host = u.host_str()?.trim_start_matches("www.").to_string();
            u.set_host(Some(&host)).ok()?;
            let pairs: Vec<(String, String)> = u
                .query_pairs()
                .filter(|(k, _)| !k.starts_with("utm_") && k != "fbclid" && k != "gclid")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if pairs.is_empty() {
                u.set_query(None);
            } else {
                u.query_pairs_mut().clear().extend_pairs(pairs);
            }
            let path = u.path().to_string();
            if path.len() > 1 && path.ends_with('/') {
                u.set_path(path.trim_end_matches('/'));
            }
            Some(u.to_string())
        }
    }
}

mod data_encoding_lite {
    /// RFC 4648 base32 (uppercase, no padding) → lowercase hex.
    pub fn base32_to_hex(s: &str) -> Option<String> {
        let mut bits: u64 = 0;
        let mut nbits = 0;
        let mut out = Vec::new();
        for c in s.bytes() {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'2'..=b'7' => c - b'2' + 26,
                _ => return None,
            } as u64;
            bits = (bits << 5) | v;
            nbits += 5;
            if nbits >= 8 {
                nbits -= 8;
                out.push((bits >> nbits) as u8);
                bits &= (1 << nbits) - 1;
            }
        }
        Some(out.iter().map(|b| format!("{b:02x}")).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies() {
        assert_eq!(
            classify_link("magnet:?xt=urn:btih:ABCDEF0123456789ABCDEF0123456789ABCDEF01"),
            Some(LinkKind::Magnet)
        );
        assert_eq!(
            classify_link("abcdef0123456789abcdef0123456789abcdef01"),
            Some(LinkKind::Magnet)
        );
        assert_eq!(
            classify_link(" https://hoster.example/file/123 "),
            Some(LinkKind::Http)
        );
        assert_eq!(classify_link("ftp://x/y"), None);
        assert_eq!(classify_link("not a link"), None);
        assert_eq!(classify_link("https://a.example/\r\nX"), None);
    }

    #[test]
    fn normalizes_http_variants_to_one_key() {
        let a = normalize_link("http://www.Hoster.example:80/file/123/?utm_source=x#frag").unwrap();
        let b = normalize_link("https://hoster.example/file/123").unwrap();
        assert_eq!(a, b);
        assert_ne!(
            normalize_link("https://hoster.example/file/124").unwrap(),
            b
        );
        // meaningful query parameters are kept
        assert!(
            normalize_link("https://h.example/d?id=5")
                .unwrap()
                .contains("id=5")
        );
    }

    #[test]
    fn normalizes_magnets_by_info_hash() {
        let hex = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";
        let a = normalize_link(&format!(
            "magnet:?xt=urn:btih:{}&dn=Some+Name&tr=udp://t",
            hex.to_uppercase()
        ))
        .unwrap();
        let b = normalize_link(hex).unwrap();
        // same hash in base32
        let b32 = "YEX6DQDLXISUVHOJ6UM3GNNKPQJWPKEK";
        let c = normalize_link(&format!("magnet:?xt=urn:btih:{b32}")).unwrap();
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(a, format!("magnet:?xt=urn:btih:{hex}"));
    }
}
