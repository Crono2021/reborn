//! Platform target detection, writability checks, and atomic binary replacement.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

/// Removes leftover `*.reborn-old` backups and stale `.reborn-update-*`
/// temporary files from previous self-updates.
pub fn cleanup_old_binary() {
    let target = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    if let Some(path) = target {
        let old = old_backup_path(&path);
        let _ = std::fs::remove_file(old);
        if let Some(parent) = path.parent() {
            sweep_stale_temp_files(parent);
        }
    }
    sweep_stale_temp_files(&std::env::temp_dir());
}

fn sweep_stale_temp_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let my_pid = format!("-{}-", std::process::id());
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(".reborn-update-") && !name_str.contains(&my_pid) {
            let _ = std::fs::remove_file(entry.path());
        }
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

/// Runs a lightweight pre-swap self-check on a verified staged artifact before
/// replacing the running installation on disk.
///
/// For CLI and coordinator binaries this executes `<staged> --version` with a
/// short timeout and checks that it exits cleanly and reports the expected
/// version, preventing a broken or incompatible binary from bricking the node.
/// For GUI bundles (AppImage / Windows NSIS) it validates the executable header.
pub fn verify_staged_binary(
    strategy: &InstallStrategy,
    component: Component,
    expected_version: &str,
    staged: &Path,
) -> Result<(), String> {
    let meta = std::fs::metadata(staged).map_err(|e| format!("staged file unreadable: {e}"))?;
    if meta.len() == 0 {
        return Err("staged file is empty".into());
    }
    match (strategy, component) {
        (InstallStrategy::ReadOnly { reason }, _) => Err(reason.clone()),
        (InstallStrategy::WindowsNsisInstaller, _) => {
            let mut magic = [0u8; 2];
            let mut f = std::fs::File::open(staged)
                .map_err(|e| format!("cannot open staged installer: {e}"))?;
            f.read_exact(&mut magic)
                .map_err(|e| format!("cannot read staged installer header: {e}"))?;
            if &magic != b"MZ" {
                return Err("staged Windows installer is not a valid PE executable".into());
            }
            Ok(())
        }
        (InstallStrategy::ReplaceBinary { .. }, Component::Desktop) => {
            let mut magic = [0u8; 4];
            let mut f = std::fs::File::open(staged)
                .map_err(|e| format!("cannot open staged AppImage: {e}"))?;
            f.read_exact(&mut magic)
                .map_err(|e| format!("cannot read staged AppImage header: {e}"))?;
            if &magic != b"\x7fELF" {
                return Err("staged AppImage is not a valid ELF executable".into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("cannot mark staged AppImage executable: {e}"))?;
            }
            Ok(())
        }
        (InstallStrategy::ReplaceBinary { .. }, Component::Cli | Component::Coordinator) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(staged, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("cannot mark staged binary executable: {e}"))?;
            }
            let mut child = {
                let mut attempts = 0u8;
                loop {
                    match Command::new(staged)
                        .arg("--version")
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()
                    {
                        Ok(c) => break c,
                        // On multi-threaded Linux processes, a concurrent fork() can
                        // briefly hold a writable fd across exec, yielding ETXTBSY.
                        Err(e)
                            if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                                && attempts < 10 =>
                        {
                            attempts += 1;
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        Err(e) => {
                            return Err(format!(
                                "staged binary failed to launch for self-check: {e}"
                            ));
                        }
                    }
                }
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            let status = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break st,
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err("staged binary self-check timed out".into());
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(e) => {
                        let _ = child.kill();
                        return Err(format!("staged binary self-check failed: {e}"));
                    }
                }
            };
            let mut stdout = String::new();
            if let Some(out) = child.stdout.take() {
                let _ = out.take(1024).read_to_string(&mut stdout);
            }
            let mut stderr = String::new();
            if let Some(err) = child.stderr.take() {
                let _ = err.take(1024).read_to_string(&mut stderr);
            }
            if !status.success() {
                let detail = stderr.trim();
                return Err(if detail.is_empty() {
                    format!("staged binary self-check exited with {status}")
                } else {
                    format!("staged binary self-check exited with {status}: {detail}")
                });
            }
            let expected_ver = expected_version.trim().trim_start_matches('v');
            let prefix = match component {
                Component::Cli => "reborn ",
                Component::Coordinator => "reborn-coordinator ",
                Component::Desktop => unreachable!(),
            };
            let first_line = stdout.lines().next().unwrap_or("").trim();
            if !first_line.starts_with(prefix) || !first_line.contains(expected_ver) {
                return Err(format!(
                    "staged binary reported unexpected version {first_line:?} (expected {prefix}{expected_ver})"
                ));
            }
            Ok(())
        }
    }
}

/// Replaces the running binary and restarts the process in place.
/// On Unix this calls `execv` (never returns on success).
/// On Windows this spawns the updated binary (or a silent NSIS installer helper
/// that waits for exit and relaunches the app) and exits.
pub fn apply_and_restart(strategy: &InstallStrategy, staged: &Path) -> Result<(), std::io::Error> {
    match strategy {
        InstallStrategy::ReplaceBinary { target_path } => {
            replace_binary_on_disk(staged, target_path)?;
            let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                let err = Command::new(target_path).args(&args).exec();
                Err(err)
            }
            #[cfg(windows)]
            {
                Command::new(target_path).args(&args).spawn()?;
                std::process::exit(0);
            }
        }
        InstallStrategy::WindowsNsisInstaller => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                const RELAUNCH_SCRIPT: &str = "$p = Get-Process -Id ([int]$env:REBORN_UPDATER_PID) -ErrorAction SilentlyContinue; \
                    if ($p) { $p.WaitForExit(30000) | Out-Null }; \
                    try { \
                        Start-Process -FilePath $env:REBORN_UPDATER_INSTALLER -ArgumentList '/S' -Wait | Out-Null \
                    } catch { \
                    } finally { \
                        if ($env:REBORN_UPDATER_EXE -and (Test-Path -LiteralPath $env:REBORN_UPDATER_EXE)) { \
                            Start-Process -FilePath $env:REBORN_UPDATER_EXE \
                        }; \
                        Remove-Item -LiteralPath $env:REBORN_UPDATER_INSTALLER -Force -ErrorAction SilentlyContinue \
                    }";
                let exe = std::env::current_exe().unwrap_or_default();
                let spawned = Command::new("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        RELAUNCH_SCRIPT,
                    ])
                    .env("REBORN_UPDATER_PID", std::process::id().to_string())
                    .env("REBORN_UPDATER_INSTALLER", staged)
                    .env("REBORN_UPDATER_EXE", &exe)
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                if spawned.is_err() {
                    Command::new(staged).arg("/S").spawn()?;
                }
                std::process::exit(0);
            }
            #[cfg(not(windows))]
            {
                Command::new(staged).arg("/S").spawn()?;
                std::process::exit(0);
            }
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
