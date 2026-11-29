//! Sizes and rates.
//!
//! Conventions (documented for users in docs/user-guide.md):
//! * `B` = byte, `b` = bit. `Mbps` / `Mbit/s` are **bits** per second.
//! * `KB`, `MB`, `GB` are decimal (1 KB = 1000 B), matching how ISPs and
//!   providers advertise speeds. `KiB`, `MiB`, `GiB` are binary (1024).
//! * Internally everything is bytes per second (`u64`). `0` means "unlimited".

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("invalid value '{0}': expected e.g. '10 MB/s', '500 KB/s', '100 Mbps' or 'unlimited'")]
pub struct ParseUnitError(pub String);

/// Bytes per second. `ByteRate(0)` = unlimited.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(transparent)]
pub struct ByteRate(pub u64);

impl ByteRate {
    pub const UNLIMITED: ByteRate = ByteRate(0);

    pub fn is_unlimited(self) -> bool {
        self.0 == 0
    }

    pub fn bytes_per_sec(self) -> u64 {
        self.0
    }

    /// The stricter of two limits (unlimited is the loosest).
    pub fn min_limit(self, other: ByteRate) -> ByteRate {
        match (self.is_unlimited(), other.is_unlimited()) {
            (true, _) => other,
            (_, true) => self,
            _ => ByteRate(self.0.min(other.0)),
        }
    }
}

fn split_number(s: &str) -> Option<(f64, &str)> {
    let s = s.trim();
    let idx = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(idx);
    let num: f64 = num.replace(',', ".").parse().ok()?;
    if !num.is_finite() || num < 0.0 {
        return None;
    }
    Some((num, unit.trim()))
}

/// Multiplier (in bytes) for a size unit. Case-sensitive on `b`/`B`.
fn size_multiplier(unit: &str) -> Option<f64> {
    Some(match unit {
        "" | "B" => 1.0,
        "KB" | "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024f64.powi(4),
        "b" | "bit" => 1.0 / 8.0,
        "Kb" | "kb" | "Kbit" | "kbit" => 1e3 / 8.0,
        "Mb" | "Mbit" => 1e6 / 8.0,
        "Gb" | "Gbit" => 1e9 / 8.0,
        _ => return None,
    })
}

impl FromStr for ByteRate {
    type Err = ParseUnitError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseUnitError(s.to_string());
        let t = s.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("unlimited") || t == "0" {
            return Ok(ByteRate::UNLIMITED);
        }
        let (num, unit) = split_number(t).ok_or_else(err)?;
        let unit = match unit {
            u if u.ends_with("ps") => u.trim_end_matches("ps"), // Mbps, kbps
            u if u.ends_with("/s") => u.trim_end_matches("/s"),
            _ => return Err(err()),
        };
        let unit = match unit {
            "k" | "K" => "Kb", // "kbps"
            "M" => "Mb",
            "G" => "Gb",
            u => u,
        };
        let mult = size_multiplier(unit).ok_or_else(err)?;
        let v = (num * mult).round();
        if v > u64::MAX as f64 {
            return Err(err());
        }
        // A non-zero request must never round to "unlimited".
        Ok(ByteRate((v as u64).max(if num > 0.0 { 1 } else { 0 })))
    }
}

impl fmt::Display for ByteRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_unlimited() {
            return f.write_str("unlimited");
        }
        write!(f, "{}/s", ByteSize(self.0))
    }
}

/// Byte count.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(transparent)]
pub struct ByteSize(pub u64);

impl FromStr for ByteSize {
    type Err = ParseUnitError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseUnitError(s.to_string());
        let (num, unit) = split_number(s).ok_or_else(err)?;
        // Bits are not a valid unit for a size: only names ending in 'B'.
        if !(unit.is_empty() || unit.ends_with('B')) {
            return Err(err());
        }
        let mult = size_multiplier(unit).ok_or_else(err)?;
        let v = (num * mult).round();
        if v > u64::MAX as f64 {
            return Err(err());
        }
        Ok(ByteSize(v as u64))
    }
}

impl fmt::Display for ByteSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
        let mut v = self.0 as f64;
        let mut i = 0;
        while v >= 1000.0 && i < UNITS.len() - 1 {
            v /= 1000.0;
            i += 1;
        }
        if i == 0 {
            write!(f, "{} B", self.0)
        } else {
            write!(f, "{v:.2} {}", UNITS[i])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rates_distinguishing_bits_and_bytes() {
        assert_eq!("10 MB/s".parse::<ByteRate>().unwrap(), ByteRate(10_000_000));
        assert_eq!("500 KB/s".parse::<ByteRate>().unwrap(), ByteRate(500_000));
        assert_eq!(
            "100 Mbps".parse::<ByteRate>().unwrap(),
            ByteRate(12_500_000)
        );
        assert_eq!(
            "100Mbit/s".parse::<ByteRate>().unwrap(),
            ByteRate(12_500_000)
        );
        assert_eq!("8 kbps".parse::<ByteRate>().unwrap(), ByteRate(1_000));
        assert_eq!("1 MiB/s".parse::<ByteRate>().unwrap(), ByteRate(1_048_576));
        assert_eq!("1,5 MB/s".parse::<ByteRate>().unwrap(), ByteRate(1_500_000));
        assert_eq!(
            "unlimited".parse::<ByteRate>().unwrap(),
            ByteRate::UNLIMITED
        );
        assert!("10 MB".parse::<ByteRate>().is_err(), "a size is not a rate");
        assert!("fast".parse::<ByteRate>().is_err());
        assert!("-1 MB/s".parse::<ByteRate>().is_err());
    }

    #[test]
    fn min_limit_respects_unlimited() {
        let u = ByteRate::UNLIMITED;
        assert_eq!(u.min_limit(ByteRate(5)), ByteRate(5));
        assert_eq!(ByteRate(5).min_limit(u), ByteRate(5));
        assert_eq!(ByteRate(5).min_limit(ByteRate(3)), ByteRate(3));
    }

    #[test]
    fn sizes() {
        assert_eq!(
            "64 MiB".parse::<ByteSize>().unwrap(),
            ByteSize(64 * 1024 * 1024)
        );
        assert_eq!("2 GB".parse::<ByteSize>().unwrap(), ByteSize(2_000_000_000));
        assert!("2 Gb".parse::<ByteSize>().is_err());
        assert_eq!(ByteSize(1_500_000).to_string(), "1.50 MB");
    }
}
