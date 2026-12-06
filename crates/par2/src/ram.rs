//! Host RAM detection for the automatic PAR2 memory budget.
//!
//! [`default_ram_bytes`] picks `clamp(total RAM / 16, 128 MiB, 1 GiB)`.
//! /16 is safe because PAR2 recovery data is the only large allocation the
//! transfer engine makes besides `buffer_budget` (small segment buffers): the
//! engine encodes at most one file at a time, so even a small host has the
//! other 15/16 of RAM for the OS, buffers and GF worker threads.

use std::sync::OnceLock;

/// Lower clamp of the automatic budget (also the fallback when the total RAM
/// cannot be detected).
pub const AUTO_RAM_MIN_BYTES: u64 = 128 * 1024 * 1024;
/// Upper clamp of the automatic budget.
pub const AUTO_RAM_MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// Share of the total RAM used when `max_ram_bytes` is auto.
pub const AUTO_RAM_DIVISOR: u64 = 16;

/// Overridable total-system-RAM source (bytes), for tests: runtime input, so
/// `OnceLock` (not `LazyLock`) is the right cell here.
static TOTAL_RAM_SOURCE: OnceLock<fn() -> Option<u64>> = OnceLock::new();

/// Installs a total-RAM source; only the first call wins. Production code
/// leaves the default (`detect_total_ram`).
pub fn set_total_ram_source(source: fn() -> Option<u64>) -> bool {
    TOTAL_RAM_SOURCE.set(source).is_ok()
}

/// Detects the total physical RAM of the host.
/// Linux: `/proc/meminfo` `MemTotal` (kibibytes). Other platforms (or a
/// missing/unreadable source): `None`, and the caller falls back to the
/// 128 MiB lower clamp.
pub fn detect_total_ram() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        read_linux_memtotal()
    }
    // No sysinfo-style dependency is available in this workspace; keep the
    // conservative 128 MiB default on non-Linux hosts.
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn read_linux_memtotal() -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = meminfo.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kib = line["MemTotal:".len()..]
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(kib.saturating_mul(1024))
}

/// Effective automatic PAR2 RAM budget for this host:
/// `clamp(total RAM / 16, 128 MiB, 1 GiB)`, or 128 MiB when the total RAM
/// cannot be detected.
pub fn default_ram_bytes() -> u64 {
    let total = TOTAL_RAM_SOURCE.get().copied().unwrap_or(detect_total_ram)();
    total
        .map(|t| (t / AUTO_RAM_DIVISOR).clamp(AUTO_RAM_MIN_BYTES, AUTO_RAM_MAX_BYTES))
        .unwrap_or(AUTO_RAM_MIN_BYTES)
}
