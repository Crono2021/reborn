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

/// Volume/extension suffix kept in random mode so archive sets stay
/// extractable and clients recognize file types: `.part01.rar`, `.r00`,
/// `.001`, `.7z.001`, `.zip.001`, `.z01`, `.vol0+1.par2`, `.par2`, or the
/// plain extension (1-8 alphanumerics). Returns `(suffix, is_volume)`.
pub fn volume_suffix(original: &str) -> (String, bool) {
    let name = sanitize_file_name(original).to_ascii_lowercase();
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() < 2 {
        return (String::new(), false);
    }
    let is_num = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    let is_ext =
        |s: &str| !s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_alphanumeric());
    let n = parts.len();
    let last = parts[n - 1];
    if !is_ext(last) {
        return (String::new(), false);
    }
    if n >= 3 {
        let prev = parts[n - 2];
        // name.part01.rar
        if last == "rar" && prev.starts_with("part") && is_num(&prev[4..]) {
            return (format!(".{prev}.{last}"), true);
        }
        // name.vol00+01.par2
        if last == "par2" && prev.starts_with("vol") && prev[3..].split('+').all(is_num) {
            return (format!(".{prev}.{last}"), true);
        }
        // name.7z.001 / name.zip.001 / name.tar.001
        if is_num(last) && ["7z", "zip", "tar", "rar"].contains(&prev) {
            return (format!(".{prev}.{last}"), true);
        }
    }
    // name.r00 / name.z01 / name.001
    let old_volume =
        (last.len() == 3 && (last.starts_with('r') || last.starts_with('z')) && is_num(&last[1..]))
            || (is_num(last) && last.len() == 3);
    if old_volume || last == "par2" {
        return (format!(".{last}"), true);
    }
    (format!(".{last}"), false)
}

/// Chooses the published name for a new file (persisted by the caller and
/// reused for every retry/resume).
///
/// Random mode: `job_id` is a random identifier shared by all files of the
/// job (so multi-volume archives keep matching names), followed by the
/// volume suffix / extension; non-volume files of multi-file jobs get an
/// index so names never collide (some clients rename obfuscated files and
/// would otherwise overwrite one with another).
pub fn choose_publish_name(
    mode: NamingMode,
    original: &str,
    job_random_id: &str,
    file_index: usize,
    file_count: usize,
) -> String {
    match mode {
        NamingMode::Original => {
            let s = sanitize_file_name(original);
            if s.is_empty() {
                reborn_core::ids::random_name_id()
            } else {
                s
            }
        }
        NamingMode::Random => {
            let (suffix, volume) = volume_suffix(original);
            if file_count > 1 && !volume {
                format!("{job_random_id}-{}{suffix}", file_index + 1)
            } else {
                format!("{job_random_id}{suffix}")
            }
        }
    }
}

/// Warning for random-name jobs whose files could collide in NZB clients
/// that rename obfuscated files to the job name (observed with NZBGet 26.3
/// and its default `RenameAfterUnpack=yes`; see docs/compatibility.md).
pub const COLLISION_WARNING: &str = "random_names_same_type";

pub fn collision_risk(mode: NamingMode, originals: &[&str]) -> bool {
    if mode != NamingMode::Random || originals.len() < 2 {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    originals.iter().any(|o| {
        let (suffix, volume) = volume_suffix(o);
        !volume && !seen.insert(suffix)
    })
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
        let id = reborn_core::ids::random_name_id();
        let n = choose_publish_name(NamingMode::Random, "secret holiday video.mkv", &id, 0, 1);
        assert!(!n.contains("secret") && !n.contains("holiday"));
        assert_eq!(n, format!("{id}.mkv"));
    }

    #[test]
    fn collision_risk_detection() {
        let r = NamingMode::Random;
        assert!(collision_risk(r, &["Episode 1.mkv", "Episode 2.mkv"]));
        assert!(!collision_risk(
            r,
            &["a.part1.rar", "a.part2.rar", "a.vol0+1.par2"]
        ));
        assert!(!collision_risk(r, &["a.mkv", "a.srt"]));
        assert!(!collision_risk(
            NamingMode::Original,
            &["Episode 1.mkv", "Episode 2.mkv"]
        ));
    }

    #[test]
    fn random_names_keep_volume_structure() {
        let id = "abc";
        let r = |name: &str, i, n| choose_publish_name(NamingMode::Random, name, id, i, n);
        assert_eq!(r("My.Backup.part01.rar", 0, 3), "abc.part01.rar");
        assert_eq!(r("My.Backup.part02.rar", 1, 3), "abc.part02.rar");
        assert_eq!(r("My.Backup.vol00+01.PAR2", 2, 3), "abc.vol00+01.par2");
        assert_eq!(r("data.r00", 0, 2), "abc.r00");
        assert_eq!(r("data.7z.001", 0, 2), "abc.7z.001");
        assert_eq!(r("disk.001", 0, 2), "abc.001");
        // non-volume files of a set get an index (no collisions)
        assert_eq!(r("Episode 1.mkv", 0, 2), "abc-1.mkv");
        assert_eq!(r("Episode 2.mkv", 1, 2), "abc-2.mkv");
        assert_eq!(r("README", 0, 1), "abc");
        assert_eq!(r("weird.ext with space", 0, 1), "abc");
    }

    #[test]
    fn subjects() {
        assert_eq!(subject("a.bin", 0, 1, 3, 10), "\"a.bin\" yEnc (3/10)");
        assert_eq!(subject("a\"b", 1, 2, 1, 1), "[2/2] - \"a'b\" yEnc (1/1)");
    }
}
