//! Publication names, subjects and the private name manifest.
//!
//! In [`NamingMode::Random`] the name visible on Usenet (yEnc `name=`,
//! subject, NZB) is a 128-bit random identifier. The mapping to the
//! original name lives only in the local checkpoint DB and in a private
//! manifest (JSON) that the user keeps next to the NZB. Standard NZB clients
//! (SABnzbd, NZBGet) download the file under the random name; `reborn nzb
//! restore` (or any user, by hand) renames it back after checking SHA-256.
//!
//! Random names are for privacy and collision avoidance only — not for
//! evading moderation or takedowns (see docs/security.md).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NamingMode {
    #[default]
    Original,
    Random,
}

/// Makes an untrusted provider file name safe for headers, NZB and file
/// systems: no control characters, no path separators, no leading dots
/// (hidden files / `..`), no Windows-reserved characters, bounded length.
pub fn sanitize_file_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| match c {
            c if c.is_control() => '_',
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    s = s
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' '])
        .to_string();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        s.insert(0, '_');
    }
    while s.len() > 200 {
        s.pop();
    }
    s
}

/// Chooses the published name for a new file (persisted by the caller and
/// reused for every retry/resume).
pub fn choose_publish_name(mode: NamingMode, original: &str) -> String {
    match mode {
        NamingMode::Original => {
            let s = sanitize_file_name(original);
            if s.is_empty() {
                reborn_core::ids::random_name_id()
            } else {
                s
            }
        }
        NamingMode::Random => reborn_core::ids::random_name_id(),
    }
}

/// Conventional binary subject: `[i/n] - "name" yEnc (part/total)`.
/// The file counter is only added for multi-file jobs.
pub fn subject(
    publish_name: &str,
    file_index: usize,
    file_count: usize,
    part: u32,
    total: u32,
) -> String {
    let name = publish_name.replace('"', "'");
    if file_count > 1 {
        format!(
            "[{}/{}] - \"{}\" yEnc ({}/{})",
            file_index + 1,
            file_count,
            name,
            part,
            total
        )
    } else {
        format!("\"{name}\" yEnc ({part}/{total})")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    pub publish_name: String,
    pub original_name: String,
    /// Logical folder components (untrusted; sanitized on restore).
    #[serde(default)]
    pub path: Vec<String>,
    pub size: u64,
    pub sha256: String,
}

/// Private manifest. Contains original names: never upload it to Usenet or
/// share it publicly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub job_id: String,
    pub created_at: i64,
    pub files: Vec<ManifestFile>,
}

pub const MANIFEST_FORMAT: &str = "reborn-manifest/1";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_hostile_names() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitize_file_name("a\r\nb"), "a__b");
        assert_eq!(sanitize_file_name("..hidden"), "hidden");
        assert_eq!(sanitize_file_name("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_file_name("C:\\x"), "C__x");
        assert_eq!(sanitize_file_name("Película 2024.mkv"), "Película 2024.mkv");
        assert!(sanitize_file_name(&"x".repeat(1000)).len() <= 200);
    }

    #[test]
    fn random_names_never_leak_original() {
        let n = choose_publish_name(NamingMode::Random, "secret holiday video.mkv");
        assert!(!n.contains("secret") && !n.contains("mkv"));
        assert_eq!(n.len(), 26);
        assert_ne!(
            n,
            choose_publish_name(NamingMode::Random, "secret holiday video.mkv")
        );
    }

    #[test]
    fn subjects() {
        assert_eq!(subject("a.bin", 0, 1, 3, 10), "\"a.bin\" yEnc (3/10)");
        assert_eq!(subject("a\"b", 1, 2, 1, 1), "[2/2] - \"a'b\" yEnc (1/1)");
    }
}
