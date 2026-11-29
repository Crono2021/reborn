//! Breaks, daily quotas and allowed hours.
//!
//! All rules are optional. Counters are persisted (JSON, atomic writes) so
//! they survive restarts, and "today" is computed in the configured IANA
//! time zone (or the system zone), so day changes and DST are handled by
//! the zone database rather than by fixed offsets.
//!
//! These are the user's preferences. They do not guarantee that a provider
//! will never restrict an account (see docs/providers.md).

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use reborn_core::ByteSize;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeWindow {
    /// Local start time (inclusive), e.g. 01:00.
    pub start: NaiveTime,
    /// Local end time (exclusive). If `end <= start` the window crosses midnight.
    pub end: NaiveTime,
}

impl TimeWindow {
    pub fn contains(&self, t: NaiveTime) -> bool {
        if self.start < self.end {
            t >= self.start && t < self.end
        } else {
            t >= self.start || t < self.end
        }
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
    /// Empty = any time.
    #[serde(default)]
    pub allowed_windows: Vec<TimeWindow>,
    /// Empty = every day.
    #[serde(default)]
    pub allowed_days: Vec<Weekday>,
    /// IANA zone, e.g. "Europe/Madrid". None = system zone.
    pub timezone: Option<String>,
}

impl SchedulePolicy {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(tz) = &self.timezone {
            tz.parse::<chrono_tz::Tz>()
                .map_err(|_| format!("unknown time zone '{tz}'"))?;
        }
        if (self.break_after_bytes.is_some() || self.break_after_active_minutes.is_some())
            && self.break_minutes.unwrap_or(0) == 0
        {
            return Err("a break length is required for volume/activity breaks".into());
        }
        Ok(())
    }
}

/// Persisted usage counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UsageCounters {
    /// Local date the daily counters belong to.
    pub day: Option<NaiveDate>,
    pub downloaded_today: u64,
    pub uploaded_today: u64,
    pub active_secs_today: u64,
    pub bytes_since_break: u64,
    pub active_secs_since_break: u64,
    pub break_until: Option<DateTime<Utc>>,
    pub manual_pause: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Availability {
    Available,
    Resting { until: DateTime<Utc> },
    Paused,
    OutsideSchedule { next_start: Option<DateTime<Utc>> },
    QuotaReached { resets_at: DateTime<Utc> },
}

impl Availability {
    pub fn is_available(&self) -> bool {
        matches!(self, Availability::Available)
    }
}

/// Converts between UTC instants and local wall-clock in the policy zone.
#[derive(Clone, Copy)]
enum Zone {
    Named(chrono_tz::Tz),
    System,
}

impl Zone {
    fn of(p: &SchedulePolicy) -> Self {
        p.timezone
            .as_deref()
            .and_then(|t| t.parse().ok())
            .map(Zone::Named)
            .unwrap_or(Zone::System)
    }
    fn local(&self, t: DateTime<Utc>) -> (NaiveDate, NaiveTime, Weekday) {
        match self {
            Zone::Named(tz) => {
                let l = t.with_timezone(tz);
                (l.date_naive(), l.time(), l.weekday())
            }
            Zone::System => {
                let l = t.with_timezone(&chrono::Local);
                (l.date_naive(), l.time(), l.weekday())
            }
        }
    }
    /// First instant of `date` (handles DST gaps by taking the earliest valid time).
    fn start_of(&self, date: NaiveDate) -> DateTime<Utc> {
        let naive = date.and_time(NaiveTime::MIN);
        let pick = |r: chrono::LocalResult<DateTime<Utc>>| r.earliest();
        let r = match self {
            Zone::Named(tz) => pick(
                tz.from_local_datetime(&naive)
                    .map(|d| d.with_timezone(&Utc)),
            ),
            Zone::System => pick(
                chrono::Local
                    .from_local_datetime(&naive)
                    .map(|d| d.with_timezone(&Utc)),
            ),
        };
        r.unwrap_or_else(|| Utc.from_utc_datetime(&naive))
    }
}

pub struct Scheduler {
    pub policy: SchedulePolicy,
    pub counters: UsageCounters,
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

    /// Resets daily counters when the local date changed.
    fn roll_day(&mut self, now: DateTime<Utc>) {
        let (today, _, _) = Zone::of(&self.policy).local(now);
        if self.counters.day != Some(today) {
            self.counters.day = Some(today);
            self.counters.downloaded_today = 0;
            self.counters.uploaded_today = 0;
            self.counters.active_secs_today = 0;
        }
    }

    fn in_schedule(&self, t: DateTime<Utc>) -> bool {
        let (_, time, wd) = Zone::of(&self.policy).local(t);
        let day_ok = self.policy.allowed_days.is_empty() || self.policy.allowed_days.contains(&wd);
        let time_ok = self.policy.allowed_windows.is_empty()
            || self.policy.allowed_windows.iter().any(|w| w.contains(time));
        day_ok && time_ok
    }

    /// Next instant (minute resolution, within 8 days) the schedule allows work.
    fn next_allowed(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut t = now;
        for _ in 0..(8 * 24 * 60) {
            t += Duration::minutes(1);
            if self.in_schedule(t) {
                return Some(t);
            }
        }
        None
    }

    fn next_midnight(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let z = Zone::of(&self.policy);
        let (today, _, _) = z.local(now);
        z.start_of(today.succ_opt().unwrap_or(today))
    }

    /// Whether the worker may work right now (and if not, why / until when).
    pub fn availability(&mut self, now: DateTime<Utc>) -> Availability {
        self.roll_day(now);
        if self.counters.manual_pause {
            return Availability::Paused;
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
        now: DateTime<Utc>,
        downloaded: u64,
        uploaded: u64,
        active_secs: u64,
    ) {
        self.roll_day(now);
        let c = &mut self.counters;
        c.downloaded_today += downloaded;
        c.uploaded_today += uploaded;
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
        if volume || activity {
            if let Some(m) = p.break_minutes.filter(|m| *m > 0) {
                self.start_break(now, m);
            }
        }
    }

    pub fn record_job_finished(&mut self, now: DateTime<Utc>) {
        if let Some(m) = self.policy.break_after_job_minutes.filter(|m| *m > 0) {
            self.start_break(now, m);
        }
    }

    fn start_break(&mut self, now: DateTime<Utc>, minutes: u32) {
        let until = now + Duration::minutes(minutes as i64);
        self.counters.break_until = Some(self.counters.break_until.map_or(until, |u| u.max(until)));
        self.counters.bytes_since_break = 0;
        self.counters.active_secs_since_break = 0;
    }

    pub fn set_manual_pause(&mut self, paused: bool) {
        self.counters.manual_pause = paused;
    }

    /// Ends a break early (manual resume).
    pub fn skip_break(&mut self) {
        self.counters.break_until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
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
                start: NaiveTime::from_hms_opt(23, 0, 0).unwrap(),
                end: NaiveTime::from_hms_opt(7, 0, 0).unwrap(),
            }],
            allowed_days: vec![],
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
            allowed_days: vec![Weekday::Sat, Weekday::Sun],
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
}
