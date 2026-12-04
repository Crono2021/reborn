//! Platform target detection, writability checks, and atomic binary replacement.

use std::path::{Path, PathBuf};

/// Which Reborn binary is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    Cli,
    Coordinator,
    Desktop,
}

/// How the running installation can be replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallStrategy {
    /// Replace a standalone binary (or Linux AppImage) atomically and re-exec.
    ReplaceBinary { target_path: PathBuf },
    /// Launch a verified Windows NSIS installer silently (`/S`) and exit.
    WindowsNsisInstaller,
    /// Installed via a package manager / read-only filesystem / container.
    ReadOnly { reason: String },
}

/// Resolved target info for the current binary.
#[derive(Debug, Clone)]
pub struct InstallInfo {
    /// Manifest key, e.g. `linux-x86_64-cli`, `linux-x86_64-appimage`, `windows-x86_64-nsis`.
    pub target_key: String,
    pub strategy: InstallStrategy,
    /// Directory where staged downloads are written (same filesystem as `target_path` when possible).
    pub stage_dir: PathBuf,
}

impl InstallInfo {
    pub fn can_self_update(&self) -> bool {
        !matches!(self.strategy, InstallStrategy::ReadOnly { .. })
    }
}

/// Detects the current platform target and whether self-updating is possible.
pub fn detect_install(component: Component) -> InstallInfo {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    if std::env::var_os("REBORN_NO_AUTO_UPDATE")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return InstallInfo {
            target_key: default_target_key(component, os, arch),
            strategy: InstallStrategy::ReadOnly {
                reason: "disabled by REBORN_NO_AUTO_UPDATE".into(),
            },
            stage_dir: std::env::temp_dir(),
        };
    }

    match component {
        Component::Desktop => detect_desktop(os, arch),
        Component::Cli | Component::Coordinator => detect_binary(component, os, arch),
    }
}

fn default_target_key(component: Component, os: &str, arch: &str) -> String {
    let suffix = match component {
        Component::Cli => "cli",
        Component::Coordinator => "coordinator",
        Component::Desktop => match os {
            "linux" => "appimage",
            "windows" => "nsis",
            "macos" => "dmg",
            _ => "desktop",
        },
    };
    format!("{os}-{arch}-{suffix}")
}

fn detect_desktop(os: &str, arch: &str) -> InstallInfo {
    let target_key = default_target_key(Component::Desktop, os, arch);
    match os {
        "linux" => {
            if let Some(appimage) = std::env::var_os("APPIMAGE") {
                let path = PathBuf::from(appimage);
                if let Some(parent) = path.parent()
                    && is_dir_writable(parent)
                {
                    let stage_dir = parent.to_path_buf();
                    return InstallInfo {
                        target_key,
                        strategy: InstallStrategy::ReplaceBinary { target_path: path },
                        stage_dir,
                    };
                }
            }
            InstallInfo {
                target_key,
                strategy: InstallStrategy::ReadOnly {
                    reason: "packaged Linux install (use AppImage for automatic updates)".into(),
                },
                stage_dir: std::env::temp_dir(),
            }
        }
        "windows" => InstallInfo {
            target_key,
            strategy: InstallStrategy::WindowsNsisInstaller,
            stage_dir: std::env::temp_dir(),
        },
        _ => InstallInfo {
            target_key,
            strategy: InstallStrategy::ReadOnly {
                reason: "manual download required on this platform".into(),
            },
            stage_dir: std::env::temp_dir(),
        },
    }
}

fn detect_binary(component: Component, os: &str, arch: &str) -> InstallInfo {
    let target_key = default_target_key(component, os, arch);
    let Ok(exe) = std::env::current_exe() else {
        return InstallInfo {
            target_key,
            strategy: InstallStrategy::ReadOnly {
                reason: "cannot locate current executable".into(),
            },
            stage_dir: std::env::temp_dir(),
        };
    };
    let exe = exe.canonicalize().unwrap_or(exe);
    if exe.starts_with("/nix/store") {
        return InstallInfo {
            target_key,
            strategy: InstallStrategy::ReadOnly {
                reason: "managed by Nix store".into(),
            },
            stage_dir: std::env::temp_dir(),
        };
    }
    let Some(parent) = exe.parent() else {
        return InstallInfo {
            target_key,
            strategy: InstallStrategy::ReadOnly {
                reason: "executable has no parent directory".into(),
            },
            stage_dir: std::env::temp_dir(),
        };
    };
    if !is_dir_writable(parent) {
        return InstallInfo {
            target_key,
            strategy: InstallStrategy::ReadOnly {
                reason: "install directory is read-only".into(),
            },
            stage_dir: std::env::temp_dir(),
        };
    }
    let stage_dir = parent.to_path_buf();
    InstallInfo {
        target_key,
        strategy: InstallStrategy::ReplaceBinary { target_path: exe },
        stage_dir,
    }
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".reborn-update-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Removes leftover `*.reborn-old` files created by a previous self-update.
pub fn cleanup_old_binary() {
    let target = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    if let Some(path) = target {
        let old = old_backup_path(&path);
        let _ = std::fs::remove_file(old);
    }
}

pub fn old_backup_path(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".reborn-old");
    target.with_file_name(name)
}

/// Atomically replaces `target` with `staged` on disk (keeping a `.reborn-old`
/// backup until the next healthy startup).
pub fn replace_binary_on_disk(staged: &Path, target: &Path) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o755))?;
    }
    let backup = old_backup_path(target);
    let _ = std::fs::remove_file(&backup);

    #[cfg(unix)]
    {
        // Best-effort backup before atomic rename.
        let _ = std::fs::hard_link(target, &backup);
        std::fs::rename(staged, target)?;
    }

    #[cfg(windows)]
    {
        // Windows allows renaming a running executable, then moving the new one into place.
        std::fs::rename(target, &backup)?;
        if let Err(e) = std::fs::rename(staged, target) {
            // Roll back immediately if the second rename fails.
            let _ = std::fs::rename(&backup, target);
            return Err(e);
        }
    }

    Ok(())
}

/// Replaces the running binary and restarts the process in place.
/// On Unix this calls `execv` (never returns on success).
/// On Windows this spawns the updated binary (or silent NSIS installer) and exits.
pub fn apply_and_restart(strategy: &InstallStrategy, staged: &Path) -> Result<(), std::io::Error> {
    match strategy {
        InstallStrategy::ReplaceBinary { target_path } => {
            replace_binary_on_disk(staged, target_path)?;
            let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                let err = std::process::Command::new(target_path).args(&args).exec();
                Err(err)
            }
            #[cfg(windows)]
            {
                std::process::Command::new(target_path)
                    .args(&args)
                    .spawn()?;
                std::process::exit(0);
            }
        }
        InstallStrategy::WindowsNsisInstaller => {
            std::process::Command::new(staged).arg("/S").spawn()?;
            std::process::exit(0);
        }
        InstallStrategy::ReadOnly { reason } => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            reason.clone(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_replace_swaps_contents_and_creates_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("reborn");
        let staged = dir.path().join("reborn.new");
        std::fs::write(&target, b"old-binary").unwrap();
        std::fs::write(&staged, b"new-binary").unwrap();

        replace_binary_on_disk(&staged, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new-binary");
        assert!(!staged.exists());
        let backup = old_backup_path(&target);
        assert_eq!(std::fs::read(&backup).unwrap(), b"old-binary");
    }
}
