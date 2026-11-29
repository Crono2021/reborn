//! Secret handling.
//!
//! [`Secret`] holds a credential (API key, password, token). Its `Debug` and
//! `Display` implementations print `[REDACTED]`, and it never serializes its
//! contents, so it cannot leak through logs or config dumps by accident.
//! Access to the value is explicit via [`Secret::expose`].
//!
//! [`redact`] scrubs secrets that may appear inside free text (URLs, error
//! messages from remote services, HTTP headers) before it is logged.

use std::fmt;

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the underlying secret. Call sites should be few and obvious.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([REDACTED])")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // Best-effort wipe. Not a guarantee (copies may exist), but it avoids
        // leaving the value lying around in freed heap memory.
        // SAFETY: we overwrite bytes with 0, which keeps the String valid UTF-8.
        unsafe {
            for b in self.0.as_bytes_mut() {
                std::ptr::write_volatile(b, 0);
            }
        }
    }
}

impl serde::Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("[REDACTED]")
    }
}

impl<'de> serde::Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Secret)
    }
}

/// Query-string / form keys whose values are always considered secret.
const SECRET_KEYS: &[&str] = &[
    "apikey",
    "api_key",
    "key",
    "token",
    "password",
    "pass",
    "secret",
    "auth",
    "access_token",
    "lease_token",
    "sig",
    "signature",
];

/// Removes secrets from free-form text before logging.
///
/// * `key=value` pairs whose key is secret-like (`apikey=`, `token=`, ...)
/// * `Authorization: ...` / `Bearer ...` values
/// * `AUTHINFO PASS ...` NNTP commands
/// * every URL path (download URLs from debrid services are signed: the path
///   itself is the credential), keeping only scheme and host
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, token) in text.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&redact_token(token));
    }
    // Header / NNTP forms where the secret is the *next* word.
    const PLACEHOLDER: &str = "[REDACTED]";
    for marker in ["bearer ", "basic ", "authinfo pass ", "authinfo user "] {
        let mut search_from = 0;
        loop {
            let lower = out.to_ascii_lowercase();
            let Some(rel) = lower[search_from..].find(marker) else {
                break;
            };
            let start = search_from + rel + marker.len();
            let end = out[start..]
                .find([' ', '\r', '\n'])
                .map_or(out.len(), |e| start + e);
            out.replace_range(start..end, PLACEHOLDER);
            search_from = start + PLACEHOLDER.len();
        }
    }
    out
}

fn redact_token(token: &str) -> String {
    if let Some(scheme_end) = token.find("://") {
        let scheme = &token[..scheme_end];
        if scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-')
        {
            return redact_url(token);
        }
    }
    redact_pairs(token)
}

fn redact_url(raw: &str) -> String {
    match url::Url::parse(raw.trim_end_matches([',', '.', ')', '"', '\''])) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("");
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            let has_path = u.path() != "/" && !u.path().is_empty();
            let has_query = u.query().is_some();
            let suffix = if has_path || has_query {
                "/[REDACTED]"
            } else {
                ""
            };
            format!("{}://{host}{port}{suffix}", u.scheme())
        }
        Err(_) => "[REDACTED-URL]".to_string(),
    }
}

fn redact_pairs(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for (i, part) in token.split('&').enumerate() {
        if i > 0 {
            out.push('&');
        }
        match part.split_once('=') {
            Some((k, _)) => {
                let key = k
                    .rsplit(['?', ';', ','])
                    .next()
                    .unwrap_or(k)
                    .to_ascii_lowercase();
                let key = key.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                if SECRET_KEYS.contains(&key) {
                    out.push_str(k);
                    out.push_str("=[REDACTED]");
                } else {
                    out.push_str(part);
                }
            }
            None => out.push_str(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_never_prints() {
        let s = Secret::new("hunter2");
        assert_eq!(format!("{s:?}"), "Secret([REDACTED])");
        assert_eq!(format!("{s}"), "[REDACTED]");
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"[REDACTED]\"");
        assert_eq!(s.expose(), "hunter2");
    }

    #[test]
    fn redacts_urls_and_pairs() {
        let r = redact("GET https://dl.example.com/dl/abc123/file.mkv?token=xyz failed");
        assert_eq!(r, "GET https://dl.example.com/[REDACTED] failed");
        assert!(!r.contains("abc123"));

        let r = redact("apikey=SUPERSECRET&id=5");
        assert_eq!(r, "apikey=[REDACTED]&id=5");

        let r = redact("header Authorization: Bearer abcdef rest");
        assert!(!r.contains("abcdef"), "{r}");

        let r = redact("sent AUTHINFO PASS p4ss");
        assert!(!r.contains("p4ss"), "{r}");
    }

    #[test]
    fn keeps_harmless_text() {
        assert_eq!(redact("segment 3 of 10 posted"), "segment 3 of 10 posted");
        assert_eq!(redact("size=100"), "size=100");
    }
}
