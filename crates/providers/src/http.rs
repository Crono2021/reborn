//! Streaming HTTP(S) byte source with Range support detection.

use crate::net_guard::{NetPolicy, check_url, guarded_client};
use crate::{ByteSource, OpenedStream, SourceError, Validators};
use async_trait::async_trait;
use futures::StreamExt;
use reborn_core::Secret;
use reqwest::StatusCode;
use reqwest::header::{
    ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, ETAG, LAST_MODIFIED, RANGE, RETRY_AFTER,
};

#[derive(Debug, Clone, Copy)]
pub struct HttpClientOptions {
    pub policy: NetPolicy,
}

impl Default for HttpClientOptions {
    fn default() -> Self {
        Self {
            policy: NetPolicy::STRICT,
        }
    }
}

pub const USER_AGENT: &str = concat!("reborn/", env!("CARGO_PKG_VERSION"));

/// A file reachable at an HTTP(S) URL. The URL is treated as a secret:
/// debrid download URLs are signed and grant access by themselves.
pub struct HttpByteSource {
    client: reqwest::Client,
    url: Secret,
    policy: NetPolicy,
}

impl HttpByteSource {
    pub fn new(url: Secret, opts: HttpClientOptions) -> Result<Self, SourceError> {
        let client = guarded_client(opts.policy, USER_AGENT)
            .map_err(|e| SourceError::Unexpected(e.to_string()))?;
        Ok(Self::with_client(client, url, opts.policy))
    }

    pub fn with_client(client: reqwest::Client, url: Secret, policy: NetPolicy) -> Self {
        Self {
            client,
            url,
            policy,
        }
    }
}

fn header_str(h: &reqwest::header::HeaderMap, k: reqwest::header::HeaderName) -> Option<String> {
    h.get(k).and_then(|v| v.to_str().ok()).map(str::to_string)
}

/// Parses `bytes START-END/TOTAL`.
fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (a, b) = range.split_once('-')?;
    let total = if total == "*" {
        None
    } else {
        Some(total.parse().ok()?)
    };
    Some((a.parse().ok()?, b.parse().ok()?, total))
}

pub fn retry_after_secs(h: &reqwest::header::HeaderMap) -> Option<u64> {
    // Only the delta-seconds form; HTTP-date is rare from APIs and ignored.
    header_str(h, RETRY_AFTER)
        .and_then(|v| v.trim().parse().ok())
        .map(|s: u64| s.min(3600))
}

fn net_err(e: reqwest::Error) -> SourceError {
    // reqwest errors may include the URL: always redact.
    SourceError::Network(reborn_core::redact(&e.without_url().to_string()))
}

#[async_trait]
impl ByteSource for HttpByteSource {
    async fn open(&self, offset: u64) -> Result<OpenedStream, SourceError> {
        let url = url::Url::parse(self.url.expose())
            .map_err(|_| SourceError::Unexpected("invalid URL".into()))?;
        check_url(&url, self.policy).map_err(|e| SourceError::Blocked(e.to_string()))?;
        let mut req = self.client.get(url);
        if offset > 0 {
            req = req.header(RANGE, format!("bytes={offset}-"));
        }
        let resp = req.send().await.map_err(net_err)?;
        let status = resp.status();
        let h = resp.headers().clone();
        let mut validators = Validators {
            size: None,
            etag: header_str(&h, ETAG).filter(|e| !e.starts_with("W/")),
            last_modified: header_str(&h, LAST_MODIFIED),
        };
        let accept_ranges =
            header_str(&h, ACCEPT_RANGES).is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
        let (start_offset, range_supported) = match status {
            StatusCode::OK => {
                validators.size = header_str(&h, CONTENT_LENGTH).and_then(|v| v.parse().ok());
                (0, accept_ranges)
            }
            StatusCode::PARTIAL_CONTENT => {
                let (a, _b, total) = header_str(&h, CONTENT_RANGE)
                    .as_deref()
                    .and_then(parse_content_range)
                    .ok_or_else(|| {
                        SourceError::Unexpected("206 without valid Content-Range".into())
                    })?;
                if a != offset {
                    return Err(SourceError::Unexpected(format!(
                        "server returned range starting at {a}, asked {offset}"
                    )));
                }
                validators.size = total;
                (a, true)
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                return Err(SourceError::Changed);
            }
            StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::GONE => {
                return Err(SourceError::Expired);
            }
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(SourceError::RateLimited {
                    retry_after_secs: retry_after_secs(&h),
                });
            }
            StatusCode::SERVICE_UNAVAILABLE => {
                return Err(SourceError::RateLimited {
                    retry_after_secs: retry_after_secs(&h),
                });
            }
            s if s.is_server_error() => {
                return Err(SourceError::Temporary(format!("HTTP {}", s.as_u16())));
            }
            s => return Err(SourceError::Unexpected(format!("HTTP {}", s.as_u16()))),
        };
        let stream = resp.bytes_stream().map(|r| r.map_err(net_err)).boxed();
        Ok(OpenedStream {
            stream,
            start_offset,
            validators,
            range_supported,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reborn_testkit::http_origin::{FileSpec, HttpOrigin};
    use reborn_testkit::synthetic;

    async fn read_all(mut o: OpenedStream) -> Vec<u8> {
        let mut v = Vec::new();
        while let Some(c) = o.stream.next().await {
            v.extend_from_slice(&c.unwrap());
        }
        v
    }

    fn local(url: String) -> HttpByteSource {
        HttpByteSource::new(
            Secret::new(url),
            HttpClientOptions {
                policy: NetPolicy::LOCAL_TESTING,
            },
        )
        .unwrap()
    }

    #[tokio::test]
    async fn streams_full_and_ranged() {
        let o = HttpOrigin::start().await;
        let url = o.add("a.bin", FileSpec::new(300_000, 1));
        let src = local(url);
        let full = src.open(0).await.unwrap();
        assert!(full.range_supported);
        assert_eq!(full.validators.size, Some(300_000));
        assert_eq!(read_all(full).await, synthetic::bytes(1, 0, 300_000));
        let part = src.open(123_456).await.unwrap();
        assert_eq!(part.start_offset, 123_456);
        assert_eq!(part.validators.size, Some(300_000));
        assert_eq!(
            read_all(part).await,
            synthetic::bytes(1, 123_456, 300_000 - 123_456)
        );
    }

    #[tokio::test]
    async fn no_range_support_restarts_at_zero() {
        let o = HttpOrigin::start().await;
        let mut spec = FileSpec::new(10_000, 2);
        spec.range_support = false;
        let src = local(o.add("b.bin", spec));
        let s = src.open(5_000).await.unwrap();
        assert_eq!(s.start_offset, 0);
        assert!(!s.range_supported);
    }

    #[tokio::test]
    async fn strict_policy_blocks_local_targets() {
        let o = HttpOrigin::start().await;
        let url = o.add("c.bin", FileSpec::new(10, 3));
        let strict =
            HttpByteSource::new(Secret::new(url.clone()), HttpClientOptions::default()).unwrap();
        assert!(matches!(strict.open(0).await, Err(SourceError::Blocked(_))));
        let https_local = url.replace("http://", "https://");
        let strict =
            HttpByteSource::new(Secret::new(https_local), HttpClientOptions::default()).unwrap();
        assert!(matches!(strict.open(0).await, Err(SourceError::Blocked(_))));
    }

    #[tokio::test]
    async fn expired_links() {
        let o = HttpOrigin::start().await;
        let src = local(o.url("missing"));
        assert!(matches!(src.open(0).await, Err(SourceError::Expired)));
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(
            parse_content_range("bytes 10-19/100"),
            Some((10, 19, Some(100)))
        );
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, 0, None)));
        assert_eq!(parse_content_range("items 1-2/3"), None);
    }
}
