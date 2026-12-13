// timeslots.rs
//
// Shared time helpers for the AI modules (persona, recommender, evaluation).
//
// Session timestamps are stored in UTC, and every row carries `tz_offset_min` (minutes
// east of UTC, for example 330 for India). Anything that talks about "morning" or "9 am"
// must use local time, so this module converts first and then splits a session across the
// local hours it covers, the same way the dashboard heatmap does.
//
// Pure functions, no I/O. Not a Tauri module.

#![allow(dead_code)]

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, Timelike, Utc};

/// UTC instant -> local wall-clock time, using the offset stored on the row.
pub fn to_local(t: DateTime<Utc>, tz_offset_min: i16) -> NaiveDateTime {
    (t + Duration::minutes(tz_offset_min as i64)).naive_utc()
}

/// Local hour of day, 0 to 23.
pub fn local_hour(t: DateTime<Utc>, tz_offset_min: i16) -> usize {
    to_local(t, tz_offset_min).hour() as usize
}

/// The part of a session that falls inside one local clock hour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HourSlice {
    pub date: NaiveDate,
    /// 0 = Monday ... 6 = Sunday.
    pub weekday: usize,
    /// 0 to 23, local.
    pub hour: usize,
    pub secs: f64,
}

/// Splits [start, end) at local hour boundaries. An empty or reversed range gives nothing.
pub fn split_by_hour(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    tz_offset_min: i16,
) -> Vec<HourSlice> {
    let mut t = to_local(start, tz_offset_min);
    let end = to_local(end, tz_offset_min);
    let mut out = Vec::new();
    while t < end {
        // Start of the current hour, then the next boundary. `next` is always after `t`,
        // so the loop always makes progress.
        let hour_start = t.date().and_hms_opt(t.hour(), 0, 0).unwrap_or(t);
        let next = hour_start + Duration::hours(1);
        let slice_end = if next < end { next } else { end };
        let secs = (slice_end - t).num_milliseconds() as f64 / 1000.0;
        if secs > 0.0 {
            out.push(HourSlice {
                date: t.date(),
                weekday: t.weekday().num_days_from_monday() as usize,
                hour: t.hour() as usize,
                secs,
            });
        }
        t = slice_end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(h: u32, m: u32) -> DateTime<Utc> {
        // 2026-12-10 is a Thursday
        Utc.with_ymd_and_hms(2026, 12, 10, h, m, 0).unwrap()
    }

    #[test]
    fn local_conversion_applies_the_offset() {
        assert_eq!(local_hour(utc(9, 50), 0), 9);
        assert_eq!(local_hour(utc(9, 50), 330), 15); // 15:20 in India
        assert_eq!(local_hour(utc(23, 0), 330), 4); // next day, 04:30
        assert_eq!(local_hour(utc(2, 0), -300), 21); // previous evening
    }

    #[test]
    fn session_inside_one_hour_is_one_slice() {
        let s = split_by_hour(utc(9, 10), utc(9, 40), 0);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].hour, s[0].secs), (9, 1800.0));
        assert_eq!(s[0].weekday, 3); // Thursday
    }

    #[test]
    fn session_is_split_at_hour_boundaries() {
        let s = split_by_hour(utc(9, 50), utc(11, 20), 0);
        let got: Vec<(usize, f64)> = s.iter().map(|x| (x.hour, x.secs)).collect();
        assert_eq!(got, vec![(9, 600.0), (10, 3600.0), (11, 1200.0)]);
    }

    #[test]
    fn split_uses_local_hours_and_crosses_midnight() {
        // 18:00-19:00 UTC is 23:30-00:30 at +05:30
        let s = split_by_hour(utc(18, 0), utc(19, 0), 330);
        let got: Vec<(usize, f64, usize)> = s.iter().map(|x| (x.hour, x.secs, x.weekday)).collect();
        assert_eq!(got, vec![(23, 1800.0, 3), (0, 1800.0, 4)]); // Thu 23h, then Fri 0h
        assert_ne!(s[0].date, s[1].date);
    }

    #[test]
    fn empty_or_reversed_range_gives_nothing() {
        assert!(split_by_hour(utc(9, 0), utc(9, 0), 0).is_empty());
        assert!(split_by_hour(utc(10, 0), utc(9, 0), 0).is_empty());
    }

    #[test]
    fn total_seconds_are_preserved() {
        let s = split_by_hour(utc(1, 7), utc(14, 53), 330);
        let total: f64 = s.iter().map(|x| x.secs).sum();
        assert!((total - (13.0 * 3600.0 + 46.0 * 60.0)).abs() < 1e-6);
    }
}
