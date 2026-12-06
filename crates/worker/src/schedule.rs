//! Breaks, daily quotas and allowed hours.
//!
//! All rules are optional. Counters are persisted (JSON, atomic writes) so
//! they survive restarts, and "today" is computed in the configured IANA
//! time zone (or the system zone) with `jiff`, so day changes and DST come
//! from the time zone database rather than fixed offsets.
//!
//! These are the user's preferences. They do not guarantee that a provider
//! will never restrict an account (see docs/providers.md).

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use reborn_core::ByteSize;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl From<jiff::civil::Weekday> for Day {
    fn from(w: jiff::civil::Weekday) -> Self {
        use jiff::civil::Weekday::*;
        match w {
            Monday => Day::Mon,
            Tuesday => Day::Tue,
            Wednesday => Day::Wed,
            Thursday => Day::Thu,
            Friday => Day::Fri,
            Saturday => Day::Sat,
            Sunday => Day::Sun,
        }
    }
}

impl std::fmt::Display for Day {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Day::Mon => "mon",
            Day::Tue => "tue",
            Day::Wed => "wed",
            Day::Thu => "thu",
            Day::Fri => "fri",
            Day::Sat => "sat",
            Day::Sun => "sun",
        })
    }
}

impl std::str::FromStr for Day {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "mon" | "monday" => Ok(Day::Mon),
            "tue" | "tuesday" => Ok(Day::Tue),
            "wed" | "wednesday" => Ok(Day::Wed),
            "thu" | "thursday" => Ok(Day::Thu),
            "fri" | "friday" => Ok(Day::Fri),
            "sat" | "saturday" => Ok(Day::Sat),
            "sun" | "sunday" => Ok(Day::Sun),
            other => Err(format!(
                "invalid day '{other}': expected mon, tue, wed, thu, fri, sat or sun"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeWindow {
    /// Local start time (inclusive), e.g. "01:00:00".
    pub start: Time,
    /// Local end time (exclusive). If `end <= start` the window crosses midnight.
    pub end: Time,
}

impl TimeWindow {
    pub fn contains(&self, t: Time) -> bool {
        if self.start < self.end {
            t >= self.start && t < self.end
        } else {
            t >= self.start || t < self.end
        }
    }
}

impl std::fmt::Display for TimeWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.start.second() == 0 && self.end.second() == 0 {
            write!(
                f,
                "{:02}:{:02}-{:02}:{:02}",
                self.start.hour(),
                self.start.minute(),
                self.end.hour(),
                self.end.minute()
            )
        } else {
            write!(f, "{}-{}", self.start, self.end)
        }
    }
}

impl std::str::FromStr for TimeWindow {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (a, b) = s
            .split_once('-')
            .ok_or_else(|| format!("invalid window '{s}': expected HH:MM-HH:MM"))?;
        let start: Time = a
            .trim()
            .parse()
            .map_err(|_| format!("invalid start time in '{s}': expected HH:MM or HH:MM:SS"))?;
        let end: Time = b
            .trim()
            .parse()
            .map_err(|_| format!("invalid end time in '{s}': expected HH:MM or HH:MM:SS"))?;
        if start == end {
            return Err(format!(
                "invalid window '{s}': start and end times must differ"
            ));
        }
        Ok(TimeWindow { start, end })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SchedulePolicy {
    /// Rest after every job (minutes).
    pub break_after_job_minutes: Option<u32>,
    /// Rest `break_minutes` after transferring this much (download + upload).
    pub break_after_bytes: Option<ByteSize>,
    /// Rest `break_minutes` after this many minutes of continuous activity.
    pub break_after_active_minutes: Option<u32>,
    /// Length of the volume/activity breaks.
    pub break_minutes: Option<u32>,
    pub max_active_minutes_per_day: Option<u32>,
    pub daily_download_limit: Option<ByteSize>,
    pub daily_upload_limit: Option<ByteSize>,
    /// Stop for good after uploading this much since the last manual reset
    /// (unlike the daily limit, it does not reset at midnight).
    #[serde(default)]
    pub stop_after_upload: Option<ByteSize>,
    /// Empty = any time.
    #[serde(default)]
    pub allowed_windows: Vec<TimeWindow>,
    /// Empty = every day.
    #[serde(default)]
    pub allowed_days: Vec<Day>,
    /// IANA zone, e.g. "Europe/Madrid". None = system zone.
    pub timezone: Option<String>,
}

impl SchedulePolicy {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(tz) = &self.timezone {
            TimeZone::get(tz).map_err(|_| format!("unknown time zone '{tz}'"))?;
        }
        if (self.break_after_bytes.is_some() || self.break_after_active_minutes.is_some())
            && self.break_minutes.unwrap_or(0) == 0
        {
            return Err("a break length is required for volume/activity breaks".into());
        }
        Ok(())
    }

    fn zone(&self) -> TimeZone {
        self.timezone
            .as_deref()
            .and_then(|t| TimeZone::get(t).ok())
            .unwrap_or_else(TimeZone::system)
    }
}

/// Persisted usage counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UsageCounters {
    /// Local date the daily counters belong to.
    pub day: Option<Date>,
    pub downloaded_today: u64,
    pub uploaded_today: u64,
    pub active_secs_today: u64,
    pub bytes_since_break: u64,
    pub active_secs_since_break: u64,
    pub break_until: Option<Timestamp>,
    pub manual_pause: bool,
    /// Uploaded since the total cap was last reset (never reset at midnight).
    pub uploaded_since_reset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Availability {
    Available,
    Resting {
        until: Timestamp,
    },
    Paused,
    OutsideSchedule {
        next_start: Option<Timestamp>,
    },
    QuotaReached {
        resets_at: Timestamp,
    },
    /// `stop_after_upload` reached: waits for a manual reset or a higher cap.
    UploadCapReached {
        limit: u64,
    },
}

impl Availability {
    pub fn is_available(&self) -> bool {
        matches!(self, Availability::Available)
    }
}

pub struct Scheduler {
    pub policy: SchedulePolicy,
    pub counters: UsageCounters,
}

fn plus_minutes(t: Timestamp, m: i64) -> Timestamp {
    t.checked_add(SignedDuration::from_mins(m)).unwrap_or(t)
}

impl Scheduler {
    pub fn new(policy: SchedulePolicy, counters: UsageCounters) -> Self {
        Self { policy, counters }
    }

    pub fn load(policy: SchedulePolicy, path: &Path) -> Self {
        let counters = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self::new(policy, counters)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::config::write_private(path, &serde_json::to_vec_pretty(&self.counters).unwrap())
    }

    fn local(&self, t: Timestamp) -> jiff::ZonedDateTime {
        t.to_zoned_datetime(self.policy.zone())
    }

    /// Resets daily counters when the local date changed.
    fn roll_day(&mut self, now: Timestamp) {
        let today = self.local(now).date();
        if self.counters.day != Some(today) {
            self.counters.day = Some(today);
            self.counters.downloaded_today = 0;
            self.counters.uploaded_today = 0;
            self.counters.active_secs_today = 0;
        }
    }

    fn in_schedule(&self, t: Timestamp) -> bool {
        let z = self.local(t);
        let day_ok = self.policy.allowed_days.is_empty()
            || self.policy.allowed_days.contains(&Day::from(z.weekday()));
        let time_ok = self.policy.allowed_windows.is_empty()
            || self
                .policy
                .allowed_windows
                .iter()
                .any(|w| w.contains(z.time()));
        day_ok && time_ok
    }

    /// Next instant (minute resolution, within 8 days) the schedule allows work.
    fn next_allowed(&self, now: Timestamp) -> Option<Timestamp> {
        let mut t = now;
        for _ in 0..(8 * 24 * 60) {
            t = plus_minutes(t, 1);
            if self.in_schedule(t) {
                return Some(t);
            }
        }
        None
    }

    fn next_midnight(&self, now: Timestamp) -> Timestamp {
        self.local(now)
            .tomorrow()
            .and_then(|d| d.start_of_day())
            .map(|z| z.timestamp())
            .unwrap_or_else(|_| plus_minutes(now, 24 * 60))
    }

    /// Current availability at wall-clock `Timestamp::now()`.
    pub fn availability_now(&mut self) -> Availability {
        self.availability(Timestamp::now())
    }

    /// Whether the worker may work right now (and if not, why / until when).
    pub fn availability(&mut self, now: Timestamp) -> Availability {
        self.roll_day(now);
        if self.counters.manual_pause {
            return Availability::Paused;
        }
        if let Some(limit) = self
            .policy
            .stop_after_upload
            .filter(|l| l.0 > 0 && self.counters.uploaded_since_reset >= l.0)
        {
            return Availability::UploadCapReached { limit: limit.0 };
        }
        if let Some(until) = self.counters.break_until {
            if now < until {
                return Availability::Resting { until };
            }
            self.counters.break_until = None;
        }
        let p = &self.policy;
        let c = &self.counters;
        let quota_hit = p
            .daily_download_limit
            .is_some_and(|l| c.downloaded_today >= l.0)
            || p.daily_upload_limit
                .is_some_and(|l| c.uploaded_today >= l.0)
            || p.max_active_minutes_per_day
                .is_some_and(|m| c.active_secs_today >= m as u64 * 60);
        if quota_hit {
            return Availability::QuotaReached {
                resets_at: self.next_midnight(now),
            };
        }
        if !self.in_schedule(now) {
            return Availability::OutsideSchedule {
                next_start: self.next_allowed(now),
            };
        }
        Availability::Available
    }

    /// Adds traffic and active time; may start a volume/activity break.
    pub fn record_activity(
        &mut self,
        now: Timestamp,
        downloaded: u64,
        uploaded: u64,
        active_secs: u64,
    ) {
        self.roll_day(now);
        let c = &mut self.counters;
        c.downloaded_today += downloaded;
        c.uploaded_today += uploaded;
        c.uploaded_since_reset += uploaded;
        c.active_secs_today += active_secs;
        c.bytes_since_break += downloaded + uploaded;
        c.active_secs_since_break += active_secs;
        let p = &self.policy;
        let volume = p
            .break_after_bytes
            .is_some_and(|b| c.bytes_since_break >= b.0);
        let activity = p
            .break_after_active_minutes
            .is_some_and(|m| c.active_secs_since_break >= m as u64 * 60);
        if (volume || activity)
            && let Some(m) = p.break_minutes.filter(|m| *m > 0)
        {
            self.start_break(now, m);
        }
    }

    pub fn record_job_finished(&mut self, now: Timestamp) {
        if let Some(m) = self.policy.break_after_job_minutes.filter(|m| *m > 0) {
            self.start_break(now, m);
        }
    }

    fn start_break(&mut self, now: Timestamp, minutes: u32) {
        let until = plus_minutes(now, minutes as i64);
        self.counters.break_until = Some(self.counters.break_until.map_or(until, |u| u.max(until)));
        self.counters.bytes_since_break = 0;
        self.counters.active_secs_since_break = 0;
    }

    pub fn set_manual_pause(&mut self, paused: bool) {
        self.counters.manual_pause = paused;
    }

    /// Starts counting the total upload cap again from zero.
    pub fn reset_upload_cap(&mut self) {
        self.counters.uploaded_since_reset = 0;
    }

    /// Ends a break early (manual resume).
    pub fn skip_break(&mut self) {
        self.counters.break_until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn madrid(p: SchedulePolicy) -> SchedulePolicy {
        SchedulePolicy {
            timezone: Some("Europe/Madrid".into()),
            ..p
        }
    }

    #[test]
    fn no_rules_means_always_available() {
        let mut s = Scheduler::new(SchedulePolicy::default(), UsageCounters::default());
        assert!(s.availability(at("2026-11-29T12:00:00Z")).is_available());
    }

    #[test]
    fn breaks_after_job_and_volume() {
        let p = SchedulePolicy {
            break_after_job_minutes: Some(10),
            break_after_bytes: Some(ByteSize(1_000)),
            break_minutes: Some(30),
            ..Default::default()
        };
        let mut s = Scheduler::new(p, UsageCounters::default());
        let t0 = at("2026-11-29T12:00:00Z");
        s.record_job_finished(t0);
        assert_eq!(
            s.availability(t0),
            Availability::Resting {
                until: at("2026-11-29T12:10:00Z")
            }
        );
        assert!(s.availability(at("2026-11-29T12:10:00Z")).is_available());
        s.record_activity(at("2026-11-29T12:11:00Z"), 600, 500, 60);
        assert_eq!(
            s.availability(at("2026-11-29T12:11:00Z")),
            Availability::Resting {
                until: at("2026-11-29T12:41:00Z")
            }
        );
        assert_eq!(s.counters.bytes_since_break, 0);
        s.skip_break();
        assert!(s.availability(at("2026-11-29T12:12:00Z")).is_available());
    }

    #[test]
    fn daily_quota_resets_at_local_midnight() {
        let p = madrid(SchedulePolicy {
            daily_upload_limit: Some(ByteSize(100)),
            ..Default::default()
        });
        let mut s = Scheduler::new(p, UsageCounters::default());
        // 22:30 UTC = 23:30 in Madrid (CET, UTC+1)
        let t = at("2026-11-29T22:30:00Z");
        s.record_activity(t, 0, 150, 1);
        assert_eq!(
            s.availability(t),
            Availability::QuotaReached {
                resets_at: at("2026-11-29T23:00:00Z")
            }
        );
        // 23:05 UTC = 00:05 next day in Madrid: counters reset
        assert!(s.availability(at("2026-11-29T23:05:00Z")).is_available());
        assert_eq!(s.counters.uploaded_today, 0);
    }

    #[test]
    fn windows_cross_midnight_and_days() {
        let p = madrid(SchedulePolicy {
            allowed_windows: vec![TimeWindow {
                start: Time::constant(23, 0, 0, 0),
                end: Time::constant(7, 0, 0, 0),
            }],
            ..Default::default()
        });
        let mut s = Scheduler::new(p, UsageCounters::default());
        assert!(s.availability(at("2026-11-29T23:30:00Z")).is_available()); // 00:30 local
        assert!(s.availability(at("2026-11-29T05:59:00Z")).is_available()); // 06:59 local
        match s.availability(at("2026-11-29T12:00:00Z")) {
            Availability::OutsideSchedule {
                next_start: Some(n),
            } => assert_eq!(n, at("2026-11-29T22:00:00Z")),
            other => panic!("{other:?}"),
        }
        let p2 = madrid(SchedulePolicy {
            allowed_days: vec![Day::Sat, Day::Sun],
            ..Default::default()
        });
        let mut s2 = Scheduler::new(p2, UsageCounters::default());
        assert!(s2.availability(at("2026-11-29T12:00:00Z")).is_available()); // Sunday
        assert!(!s2.availability(at("2026-11-30T12:00:00Z")).is_available()); // Monday
    }

    #[test]
    fn dst_change_keeps_local_day() {
        // Europe/Madrid switches CET→CEST on 2027-03-28 at 02:00 local.
        let p = madrid(SchedulePolicy {
            max_active_minutes_per_day: Some(1),
            ..Default::default()
        });
        let mut s = Scheduler::new(p, UsageCounters::default());
        let t = at("2027-03-28T10:00:00Z"); // 12:00 CEST
        s.record_activity(t, 0, 0, 120);
        match s.availability(t) {
            Availability::QuotaReached { resets_at } => {
                assert_eq!(resets_at, at("2027-03-28T22:00:00Z"))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn counters_persist() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("usage.json");
        let mut s = Scheduler::new(SchedulePolicy::default(), UsageCounters::default());
        s.record_activity(at("2026-11-29T12:00:00Z"), 10, 20, 30);
        s.set_manual_pause(true);
        s.save(&f).unwrap();
        let mut s2 = Scheduler::load(SchedulePolicy::default(), &f);
        assert_eq!(s2.counters.uploaded_today, 20);
        assert_eq!(
            s2.availability(at("2026-11-29T12:01:00Z")),
            Availability::Paused
        );
    }

    #[test]
    fn total_upload_cap_survives_midnight_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("usage.json");
        let p = madrid(SchedulePolicy {
            stop_after_upload: Some(ByteSize(100)),
            ..Default::default()
        });
        let mut s = Scheduler::new(p.clone(), UsageCounters::default());
        let t = at("2026-11-29T22:30:00Z");
        s.record_activity(t, 0, 60, 1);
        assert!(s.availability(t).is_available());
        s.record_activity(t, 0, 50, 1);
        assert_eq!(
            s.availability(t),
            Availability::UploadCapReached { limit: 100 }
        );
        // Next local day: the daily counters reset, the cap does not.
        let next_day = at("2026-11-30T09:00:00Z");
        assert_eq!(
            s.availability(next_day),
            Availability::UploadCapReached { limit: 100 }
        );
        assert_eq!(s.counters.uploaded_today, 0);
        s.save(&f).unwrap();
        let mut s2 = Scheduler::load(p, &f);
        assert_eq!(
            s2.availability(next_day),
            Availability::UploadCapReached { limit: 100 }
        );
        s2.reset_upload_cap();
        assert!(s2.availability(next_day).is_available());
        // Raising the cap also lets it work again.
        s2.record_activity(next_day, 0, 150, 1);
        s2.policy.stop_after_upload = Some(ByteSize(200));
        assert!(s2.availability(next_day).is_available());
    }

    #[test]
    fn accepts_the_policy_the_app_sends() {
        let p: SchedulePolicy = serde_json::from_str(
            r#"{"allowed_windows":[{"start":"23:00:00","end":"07:00:00"}],"allowed_days":["mon","sat"],"timezone":"Europe/Madrid","daily_upload_limit":50000000000,"stop_after_upload":500000000000,"break_minutes":null}"#,
        )
        .unwrap();
        p.validate().unwrap();
        assert_eq!(p.stop_after_upload, Some(ByteSize(500_000_000_000)));
        assert_eq!(p.allowed_days, vec![Day::Mon, Day::Sat]);
    }

    #[test]
    fn old_counters_without_new_fields_load() {
        let c: UsageCounters =
            serde_json::from_str(r#"{"day":null,"downloaded_today":1,"uploaded_today":2,"active_secs_today":3,"bytes_since_break":0,"active_secs_since_break":0,"break_until":null,"manual_pause":false}"#)
                .unwrap();
        assert_eq!(c.uploaded_today, 2);
        assert_eq!(c.uploaded_since_reset, 0);
    }

    #[test]
    fn invalid_policy() {
        assert!(
            SchedulePolicy {
                timezone: Some("Mars/Base".into()),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            SchedulePolicy {
                break_after_bytes: Some(ByteSize(1)),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn policy_serializes_readably() {
        let p = madrid(SchedulePolicy {
            allowed_windows: vec![TimeWindow {
                start: Time::constant(1, 0, 0, 0),
                end: Time::constant(8, 0, 0, 0),
            }],
            allowed_days: vec![Day::Mon],
            ..Default::default()
        });
        let j = serde_json::to_string(&p).unwrap();
        assert!(j.contains("\"01:00:00\"") && j.contains("\"mon\""), "{j}");
        assert_eq!(serde_json::from_str::<SchedulePolicy>(&j).unwrap(), p);
    }

    #[test]
    fn day_and_window_parse_and_display() {
        assert_eq!("Mon".parse::<Day>().unwrap(), Day::Mon);
        assert_eq!("sunday".parse::<Day>().unwrap(), Day::Sun);
        assert!("funday".parse::<Day>().is_err());
        assert_eq!(Day::Fri.to_string(), "fri");

        let w: TimeWindow = "23:00-07:00".parse().unwrap();
        assert_eq!(w.start, Time::constant(23, 0, 0, 0));
        assert_eq!(w.end, Time::constant(7, 0, 0, 0));
        assert_eq!(w.to_string(), "23:00-07:00");

        let w2: TimeWindow = "01:30:15-08:00:00".parse().unwrap();
        assert_eq!(w2.start, Time::constant(1, 30, 15, 0));
        assert_eq!(w2.to_string(), "01:30:15-08:00:00");

        assert!("01:00-01:00".parse::<TimeWindow>().is_err());
        assert!("invalid".parse::<TimeWindow>().is_err());
    }
}
