//! Restores original names after downloading a random-name NZB with any
//! standard client. Every file is verified by SHA-256 before renaming, and
//! target paths are confined to the download directory.

use crate::naming::{Manifest, sanitize_file_name};
use reborn_core::ResumableSha256;
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreStatus {
    Renamed(PathBuf),
    /// Published file not found in the directory.
    Missing,
    /// Found, but its SHA-256 differs from the manifest: left untouched.
    HashMismatch,
    /// Target name already exists: left untouched.
    TargetExists(PathBuf),
}

#[derive(Debug, Clone)]
pub struct RestoreReport {
    pub results: Vec<(String, RestoreStatus)>,
}

pub async fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut h = ResumableSha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize_hex())
}

/// Computes the confined target path: `dir/<sanitized folders>/<sanitized name>`.
pub fn target_path(dir: &Path, folders: &[String], name: &str) -> Option<PathBuf> {
    let mut p = dir.to_path_buf();
    for c in folders {
        let s = sanitize_file_name(c);
        if s.is_empty() {
            continue;
        }
        p.push(s);
    }
    let n = sanitize_file_name(name);
    if n.is_empty() {
        return None;
    }
    p.push(n);
    // sanitize_file_name removes separators and leading dots, so `p` can only
    // be below `dir`; double-check component-wise anyway.
    p.strip_prefix(dir).ok().filter(|rel| {
        rel.components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    })?;
    Some(p)
}

/// Finds the downloaded file for a manifest entry: by its published name
/// first, otherwise by size + SHA-256 among the files in `dir`. Some NZB
/// clients rename obfuscated single files (e.g. SABnzbd names them after the
/// job), so the published name alone is not reliable.
async fn locate(
    dir: &Path,
    publish: &str,
    size: u64,
    sha: &str,
    taken: &[PathBuf],
) -> std::io::Result<Option<(PathBuf, bool)>> {
    let direct = dir.join(publish);
    if !publish.is_empty() && tokio::fs::try_exists(&direct).await? {
        let ok = sha256_file(&direct).await? == sha;
        return Ok(Some((direct, ok)));
    }
    let mut rd = tokio::fs::read_dir(dir).await?;
    while let Some(e) = rd.next_entry().await? {
        let p = e.path();
        let md = e.metadata().await?;
        if !md.is_file() || md.len() != size || taken.contains(&p) {
            continue;
        }
        if sha256_file(&p).await? == sha {
            return Ok(Some((p, true)));
        }
    }
    Ok(None)
}

pub async fn restore_names(dir: &Path, manifest: &Manifest) -> std::io::Result<RestoreReport> {
    let mut results = Vec::new();
    let mut taken: Vec<PathBuf> = Vec::new();
    for f in &manifest.files {
        let publish = sanitize_file_name(&f.publish_name);
        let status = match locate(dir, &publish, f.size, &f.sha256, &taken).await? {
            None => RestoreStatus::Missing,
            Some((_, false)) => RestoreStatus::HashMismatch,
            Some((src, true)) => match target_path(dir, &f.path, &f.original_name) {
                None => RestoreStatus::Missing,
                Some(t) if t == src => {
                    taken.push(src);
                    RestoreStatus::Renamed(t)
                }
                Some(t) if tokio::fs::try_exists(&t).await? => RestoreStatus::TargetExists(t),
                Some(t) => {
                    if let Some(parent) = t.parent() {
                        tokio::fs::create_dir_all(parent).await?;
                    }
                    tokio::fs::rename(&src, &t).await?;
                    taken.push(t.clone());
                    RestoreStatus::Renamed(t)
                }
            },
        };
        results.push((f.publish_name.clone(), status));
    }
    Ok(RestoreReport { results })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::naming::{MANIFEST_FORMAT, ManifestFile};

    #[test]
    fn confines_paths() {
        let d = Path::new("/dl");
        assert_eq!(
            target_path(d, &["..".into(), "a".into()], "../../x").unwrap(),
            PathBuf::from("/dl/a/_.._x")
        );
        assert_eq!(
            target_path(d, &["/etc".into()], "passwd").unwrap(),
            PathBuf::from("/dl/_etc/passwd")
        );
        assert!(target_path(d, &[], "..").is_none());
    }

    #[tokio::test]
    async fn renames_only_verified_files() {
        let dir = tempfile::tempdir().unwrap();
        tokio::fs::write(dir.path().join("rand1"), b"hello")
            .await
            .unwrap();
        tokio::fs::write(dir.path().join("rand2"), b"tampered")
            .await
            .unwrap();
        let sha_hello = {
            let mut h = ResumableSha256::new();
            h.update(b"hello");
            h.finalize_hex()
        };
        let m = Manifest {
            format: MANIFEST_FORMAT.into(),
            job_id: "j".into(),
            created_at: 0,
            files: vec![
                ManifestFile {
                    publish_name: "rand1".into(),
                    original_name: "Hello.txt".into(),
                    path: vec!["Docs".into()],
                    size: 5,
                    sha256: sha_hello.clone(),
                },
                ManifestFile {
                    publish_name: "rand2".into(),
                    original_name: "Other.txt".into(),
                    path: vec![],
                    size: 5,
                    sha256: sha_hello,
                },
                ManifestFile {
                    publish_name: "rand3".into(),
                    original_name: "Gone.txt".into(),
                    path: vec![],
                    size: 1,
                    sha256: "00".into(),
                },
            ],
        };
        let r = restore_names(dir.path(), &m).await.unwrap();
        assert_eq!(
            r.results[0].1,
            RestoreStatus::Renamed(dir.path().join("Docs").join("Hello.txt"))
        );
        assert_eq!(r.results[1].1, RestoreStatus::HashMismatch);
        assert_eq!(r.results[2].1, RestoreStatus::Missing);
        assert!(dir.path().join("rand2").exists());
    }

    #[tokio::test]
    async fn finds_files_renamed_by_the_nzb_client() {
        let dir = tempfile::tempdir().unwrap();
        // SABnzbd renamed the obfuscated file after the job name
        tokio::fs::write(dir.path().join("my-job"), b"payload")
            .await
            .unwrap();
        tokio::fs::write(dir.path().join("other"), b"PAYLOAD")
            .await
            .unwrap(); // same size, other content
        let sha = {
            let mut h = ResumableSha256::new();
            h.update(b"payload");
            h.finalize_hex()
        };
        let m = Manifest {
            format: MANIFEST_FORMAT.into(),
            job_id: "j".into(),
            created_at: 0,
            files: vec![ManifestFile {
                publish_name: "abcdefrandom".into(),
                original_name: "Real Name.bin".into(),
                path: vec![],
                size: 7,
                sha256: sha,
            }],
        };
        let r = restore_names(dir.path(), &m).await.unwrap();
        assert_eq!(
            r.results[0].1,
            RestoreStatus::Renamed(dir.path().join("Real Name.bin"))
        );
        assert!(
            dir.path().join("other").exists(),
            "files with a different hash are untouched"
        );
    }
}
