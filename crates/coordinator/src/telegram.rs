//! Optional backup of every generated NZB to a Telegram chat (bot API
//! `sendDocument`). Configured from the admin panel: bot token (secret,
//! write-only) and chat id. Delivery never blocks or fails a completion.

use reborn_core::Secret;
use reborn_providers::net_guard::{NetPolicy, guarded_client};
use std::time::Duration;

pub const KEY_TOKEN: &str = "telegram_bot_token";
pub const KEY_CHAT: &str = "telegram_chat_id";

/// Telegram's limit for documents sent by bots.
pub const MAX_DOCUMENT_BYTES: usize = 50 * 1024 * 1024;
/// Telegram's limit for a document caption.
const MAX_CAPTION_CHARS: usize = 1024;

#[derive(Debug, Clone)]
pub struct TelegramConfig {
    pub bot_token: Secret,
    pub chat_id: String,
}

/// Where the bot API lives; overridable for tests.
#[derive(Debug, Clone)]
pub struct TelegramEndpoint {
    pub api_base: String,
    pub policy: NetPolicy,
    pub retry_delays: Vec<Duration>,
}

impl Default for TelegramEndpoint {
    fn default() -> Self {
        Self {
            api_base: "https://api.telegram.org".into(),
            policy: NetPolicy::STRICT,
            retry_delays: vec![
                Duration::from_secs(5),
                Duration::from_secs(30),
                Duration::from_secs(120),
            ],
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TelegramError {
    #[error("Telegram rejected the request: {0}")]
    Rejected(String),
    #[error("Telegram is rate limiting; retry in {0} s")]
    RateLimited(u64),
    #[error("network: {0}")]
    Network(String),
}

impl TelegramError {
    fn retryable(&self) -> bool {
        !matches!(self, TelegramError::Rejected(_))
    }
}

/// A chat id is a number (groups are negative) or `@channelusername`.
pub fn valid_chat_id(id: &str) -> bool {
    let id = id.trim();
    let numeric = id
        .strip_prefix('-')
        .unwrap_or(id)
        .bytes()
        .all(|b| b.is_ascii_digit())
        && !id.trim_start_matches('-').is_empty()
        && id.len() <= 20;
    let username = id.strip_prefix('@').is_some_and(|u| {
        (5..=32).contains(&u.len()) && u.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    });
    numeric || username
}

/// Bot tokens look like `123456789:AA…` (digits, colon, 30+ url-safe chars).
pub fn valid_bot_token(t: &str) -> bool {
    match t.trim().split_once(':') {
        Some((id, rest)) => {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
                && rest.len() >= 30
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }
        None => false,
    }
}

/// File in the NZB backup message.
#[derive(Debug, Clone)]
pub struct BackupFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

pub fn human_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.2} {}", U[i])
    }
}

/// Safe file name for the attached `.nzb`.
pub fn nzb_file_name(title: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_matches('.').trim();
    let base: String = if clean.is_empty() {
        "reborn".into()
    } else {
        clean.chars().take(120).collect()
    };
    format!("{base}.nzb")
}

/// Caption: title, totals and every file with size and SHA-256.
pub fn caption(title: &str, files: &[BackupFile], published_at: i64) -> String {
    let total: u64 = files.iter().map(|f| f.size).sum();
    let when = jiff::Timestamp::from_second(published_at)
        .map(|t| t.strftime("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default();
    let mut s = format!(
        "📦 {title}\n{} · {} · {when}\n",
        if files.len() == 1 {
            "1 archivo".to_string()
        } else {
            format!("{} archivos", files.len())
        },
        human_size(total)
    );
    match files {
        // One file: its name and size are already in the header.
        [f] if f.name == title => s.push_str(&format!("\nSHA-256 {}", f.sha256)),
        [f] => s.push_str(&format!("\n{}\nSHA-256 {}", f.name, f.sha256)),
        _ => {
            for f in files {
                s.push_str(&format!(
                    "\n• {} — {}\n  SHA-256 {}",
                    f.name,
                    human_size(f.size),
                    f.sha256
                ));
            }
        }
    }
    if s.chars().count() > MAX_CAPTION_CHARS {
        s = s.chars().take(MAX_CAPTION_CHARS - 1).collect::<String>() + "…";
    }
    s
}

pub struct TelegramClient {
    http: reqwest::Client,
    endpoint: TelegramEndpoint,
}

impl TelegramClient {
    pub fn new(endpoint: TelegramEndpoint) -> Result<Self, TelegramError> {
        let http = guarded_client(endpoint.policy, reborn_providers::http::USER_AGENT)
            .map_err(|e| TelegramError::Network(e.to_string()))?;
        Ok(Self { http, endpoint })
    }

    fn url(&self, cfg: &TelegramConfig, method: &str) -> String {
        format!(
            "{}/bot{}/{method}",
            self.endpoint.api_base.trim_end_matches('/'),
            cfg.bot_token.expose()
        )
    }

    async fn call(&self, req: reqwest::RequestBuilder) -> Result<(), TelegramError> {
        // `without_url`: the URL contains the bot token.
        let r = req
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| TelegramError::Network(e.without_url().to_string()))?;
        let status = r.status().as_u16();
        let body: serde_json::Value = r.json().await.unwrap_or_default();
        if status == 200 && body["ok"] == true {
            return Ok(());
        }
        if status == 429 {
            let s = body["parameters"]["retry_after"].as_u64().unwrap_or(30);
            return Err(TelegramError::RateLimited(s));
        }
        let desc = body["description"]
            .as_str()
            .unwrap_or("unknown error")
            .chars()
            .take(200)
            .collect::<String>();
        let e = format!("HTTP {status}: {}", reborn_core::redact(&desc));
        if status >= 500 {
            Err(TelegramError::Network(e))
        } else {
            Err(TelegramError::Rejected(e))
        }
    }

    pub async fn send_message(
        &self,
        cfg: &TelegramConfig,
        text: &str,
    ) -> Result<(), TelegramError> {
        let req = self
            .http
            .post(self.url(cfg, "sendMessage"))
            .json(&serde_json::json!({
                "chat_id": cfg.chat_id,
                "text": text,
                "disable_web_page_preview": true,
            }));
        self.call(req).await
    }

    pub async fn send_document(
        &self,
        cfg: &TelegramConfig,
        file_name: &str,
        bytes: Vec<u8>,
        caption: &str,
    ) -> Result<(), TelegramError> {
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(file_name.to_string())
            .mime_str("application/x-nzb")
            .map_err(|e| TelegramError::Network(e.to_string()))?;
        let form = reqwest::multipart::Form::new()
            .text("chat_id", cfg.chat_id.clone())
            .text("caption", caption.to_string())
            .part("document", part);
        self.call(
            self.http
                .post(self.url(cfg, "sendDocument"))
                .multipart(form),
        )
        .await
    }

    /// Sends the NZB with retries. NZBs over Telegram's limit are announced
    /// with a text message instead (the NZB stays in the coordinator).
    pub async fn backup_nzb(
        &self,
        cfg: &TelegramConfig,
        title: &str,
        xml: Vec<u8>,
        caption: &str,
    ) -> Result<(), TelegramError> {
        let mut delays = self.endpoint.retry_delays.iter();
        loop {
            let r = if xml.len() > MAX_DOCUMENT_BYTES {
                self.send_message(
                    cfg,
                    &format!("{caption}\n\n(NZB de {} — demasiado grande para Telegram; descárgalo del coordinador)", human_size(xml.len() as u64)),
                )
                .await
            } else {
                self.send_document(cfg, &nzb_file_name(title), xml.clone(), caption)
                    .await
            };
            match r {
                Ok(()) => return Ok(()),
                Err(e) if e.retryable() => match delays.next() {
                    Some(d) => {
                        let wait = match &e {
                            TelegramError::RateLimited(s) => Duration::from_secs(*s).max(*d),
                            _ => *d,
                        };
                        tracing::warn!(error = %e, "Telegram backup failed; retrying");
                        tokio::time::sleep(wait).await;
                    }
                    None => return Err(e),
                },
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_and_tokens() {
        assert!(valid_chat_id("-1001234567890"));
        assert!(valid_chat_id("@mi_canal"));
        assert!(!valid_chat_id("-"));
        assert!(!valid_chat_id("hola mundo"));
        assert!(valid_bot_token(
            "123456:ABCdefGhIJKlmnoPQRstuVWXyz0123456789"
        ));
        assert!(!valid_bot_token("123456"));
        assert!(!valid_bot_token("abc:ABCdefGhIJKlmnoPQRstuVWXyz0123456789"));
    }

    #[test]
    fn caption_and_file_name() {
        let files = vec![BackupFile {
            name: "Atmósfera cero (1981).mkv".into(),
            size: 5_210_277_942,
            sha256: "ab".repeat(32),
        }];
        let c = caption("Atmósfera cero (1981).mkv", &files, 1_796_000_000);
        assert!(c.contains("1 archivo · 5.21 GB"), "{c}");
        assert!(c.contains(&"ab".repeat(32)));
        // A single file named like the title is not listed again.
        assert_eq!(c.matches("Atmósfera cero").count(), 1, "{c}");
        assert_eq!(nzb_file_name("a/b:c"), "a_b_c.nzb");
        assert_eq!(nzb_file_name("  "), "reborn.nzb");
        let many: Vec<_> = (0..100)
            .map(|i| BackupFile {
                name: format!("f{i}"),
                size: 1,
                sha256: "0".repeat(64),
            })
            .collect();
        assert!(caption("t", &many, 0).chars().count() <= MAX_CAPTION_CHARS);
    }
}
