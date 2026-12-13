// persona.rs
//
// A plain-language summary of how the person works, built only from their own usage:
// when they are most active, what kind of apps take their time, and how often they switch.
//
// Everything here is a transparent rule over counted time, not a hidden model, and each
// trait comes with the numbers behind it so the dashboard can show its evidence.
//
// Privacy: the persona only ever reports time per CATEGORY and per hour. It never names an
// app, so sessions of redacted (sensitive) apps can count towards the totals without
// revealing anything. Window titles are not used at all.
//
// Read-only and self-contained.

#![allow(dead_code)]

use crate::analytics::timeslots::split_by_hour;
use crate::intelligence::nlp::CATEGORIES;
use crate::storage::database::AppRow;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// A tool in focus for at least this long per switch on average counts as "deep focus".
const DEEP_FOCUS_MAX_SWITCHES_PER_HOUR: f64 = 12.0;
const CONTEXT_SWITCHER_MIN_SWITCHES_PER_HOUR: f64 = 30.0;
/// Share of time a day-part needs before it names the person's rhythm.
const CHRONOTYPE_MIN_SHARE: f64 = 0.40;
/// Share a category needs before it names the person's main work.
const DOMINANT_MIN_SHARE: f64 = 0.25;
/// Length in hours of the "peak window".
const PEAK_WINDOW_HOURS: usize = 3;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CategoryShare {
    pub category: String,
    pub share: f64,
    pub secs: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Trait {
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Persona {
    /// Short name, for example "Early bird, engineering-focused".
    pub title: String,
    pub summary: String,
    pub chronotype: String,
    pub peak_start_hour: u8,
    pub peak_end_hour: u8,
    pub dominant_category: String,
    pub category_shares: Vec<CategoryShare>,
    pub focus_style: String,
    pub avg_session_secs: u64,
    pub median_session_secs: u64,
    pub switches_per_hour: f64,
    pub weekend_share: f64,
    pub days_observed: usize,
    pub total_secs: u64,
    /// "low" under 3 days of data, "medium" under 14, otherwise "high".
    pub confidence: String,
    pub traits: Vec<Trait>,
}

fn day_part(hour: usize) -> usize {
    match hour {
        5..=11 => 0,  // morning
        12..=16 => 1, // afternoon
        17..=21 => 2, // evening
        _ => 3,       // night
    }
}
const PART_NAME: [&str; 4] = ["morning", "afternoon", "evening", "night"];
const PART_TITLE: [&str; 4] = [
    "Early bird",
    "Daytime worker",
    "Evening worker",
    "Night owl",
];

fn hhmm(h: usize) -> String {
    format!("{:02}:00", h % 24)
}

fn pct(x: f64) -> u32 {
    (x * 100.0).round() as u32
}

/// Builds the persona from cleaned sessions. `category_of` maps app ids to categories (see
/// nlp::categorize_all); apps missing from it count as "Other". Returns None without data.
pub fn build_persona(
    rows: &[AppRow],
    category_of: &HashMap<Uuid, &'static str>,
) -> Option<Persona> {
    let rows: Vec<&AppRow> = rows.iter().filter(|r| r.duration_secs > 0).collect();
    if rows.is_empty() {
        return None;
    }

    let mut hourly = [0.0_f64; 24];
    let mut by_cat: HashMap<&'static str, f64> = HashMap::new();
    let mut weekend = 0.0;
    let mut total = 0.0;
    let mut dates = HashSet::new();
    for r in &rows {
        let cat = category_of.get(&r.app_id).copied().unwrap_or("Other");
        for s in split_by_hour(r.started_at, r.ended_at, r.tz_offset_min) {
            hourly[s.hour] += s.secs;
            *by_cat.entry(cat).or_insert(0.0) += s.secs;
            total += s.secs;
            if s.weekday >= 5 {
                weekend += s.secs;
            }
            dates.insert(s.date);
        }
    }
    if total <= 0.0 {
        return None;
    }

    // rhythm
    let mut parts = [0.0_f64; 4];
    for (h, secs) in hourly.iter().enumerate() {
        parts[day_part(h)] += secs;
    }
    let (top_part, top_secs) =
        parts.iter().copied().enumerate().fold(
            (0, 0.0),
            |best, cur| if cur.1 > best.1 { cur } else { best },
        );
    let top_share = top_secs / total;
    let chronotype = if top_share >= CHRONOTYPE_MIN_SHARE {
        PART_TITLE[top_part].to_string()
    } else {
        "Steady through the day".to_string()
    };

    // busiest consecutive PEAK_WINDOW_HOURS hours (wrapping past midnight)
    // Windows with the same total (common when all activity sits in one hour) are separated
    // by how busy their middle hour is, so the window is centred on the real peak.
    let window_total = |s: usize| {
        (0..PEAK_WINDOW_HOURS)
            .map(|i| hourly[(s + i) % 24])
            .sum::<f64>()
    };
    let mut peak_start = 0;
    let mut best_key = (-1.0_f64, -1.0_f64);
    for s in 0..24 {
        let key = (window_total(s), hourly[(s + PEAK_WINDOW_HOURS / 2) % 24]);
        let better =
            key.0 > best_key.0 + 1e-6 || ((key.0 - best_key.0).abs() <= 1e-6 && key.1 > best_key.1);
        if better {
            best_key = key;
            peak_start = s;
        }
    }
    let peak_end = (peak_start + PEAK_WINDOW_HOURS) % 24;

    // what they work with
    let mut shares: Vec<CategoryShare> = CATEGORIES
        .iter()
        .filter_map(|c| {
            by_cat.get(c).map(|secs| CategoryShare {
                category: c.to_string(),
                share: secs / total,
                secs: secs.round() as u64,
            })
        })
        .collect();
    shares.sort_by(|a, b| {
        b.share
            .total_cmp(&a.share)
            .then_with(|| a.category.cmp(&b.category))
    });
    let dominant = shares
        .iter()
        .find(|s| s.category != "Other" && s.share >= DOMINANT_MIN_SHARE)
        .map(|s| s.category.clone())
        .unwrap_or_else(|| "Mixed".to_string());

    // focus
    let n = rows.len() as f64;
    let hours_tracked = total / 3600.0;
    let switches_per_hour = n / hours_tracked;
    let mut durs: Vec<u64> = rows.iter().map(|r| r.duration_secs).collect();
    durs.sort_unstable();
    let median = durs[durs.len() / 2];
    let avg = (total / n).round() as u64;
    let focus_style = if switches_per_hour <= DEEP_FOCUS_MAX_SWITCHES_PER_HOUR {
        "Deep focus"
    } else if switches_per_hour >= CONTEXT_SWITCHER_MIN_SWITCHES_PER_HOUR {
        "Context switcher"
    } else {
        "Balanced"
    }
    .to_string();

    let weekend_share = weekend / total;
    let days = dates.len();
    let confidence = if days < 3 {
        "low"
    } else if days < 14 {
        "medium"
    } else {
        "high"
    }
    .to_string();

    let title = if dominant == "Mixed" {
        format!("{}, mixed tools", chronotype)
    } else {
        format!("{}, {}-focused", chronotype, dominant.to_lowercase())
    };

    let rhythm_detail = format!(
        "Busiest {}–{}. {}% of your tracked time is in the {}.",
        hhmm(peak_start),
        hhmm(peak_end),
        pct(top_share),
        PART_NAME[top_part]
    );
    let work_detail = match shares.first() {
        Some(s) => format!(
            "{}% of your time goes to {} apps.",
            pct(s.share),
            s.category
        ),
        None => String::new(),
    };
    let focus_detail = format!(
        "About {:.0} focus changes per hour; the typical stretch in one app is {}.",
        switches_per_hour,
        fmt_secs(median)
    );
    let weekend_detail = format!(
        "{}% of your tracked time falls on weekends.",
        pct(weekend_share)
    );

    let summary = format!(
        "{} with {} work. You are busiest between {} and {}, and your style is {}.",
        if chronotype == "Steady through the day" {
            "Your activity is spread across the day".to_string()
        } else {
            format!("You work mostly in the {}", PART_NAME[top_part])
        },
        if dominant == "Mixed" {
            "mixed".to_string()
        } else {
            dominant.to_lowercase()
        },
        hhmm(peak_start),
        hhmm(peak_end),
        focus_style.to_lowercase()
    );

    Some(Persona {
        title,
        summary,
        chronotype: chronotype.clone(),
        peak_start_hour: peak_start as u8,
        peak_end_hour: peak_end as u8,
        dominant_category: dominant.clone(),
        category_shares: shares,
        focus_style: focus_style.clone(),
        avg_session_secs: avg,
        median_session_secs: median,
        switches_per_hour,
        weekend_share,
        days_observed: days,
        total_secs: total.round() as u64,
        confidence,
        traits: vec![
            Trait {
                label: chronotype,
                detail: rhythm_detail,
            },
            Trait {
                label: dominant,
                detail: work_detail,
            },
            Trait {
                label: focus_style,
                detail: focus_detail,
            },
            Trait {
                label: "Weekends".to_string(),
                detail: weekend_detail,
            },
        ],
    })
}

fn fmt_secs(s: u64) -> String {
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}s", s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::pipeline::testkit::*;
    use chrono::{Duration, TimeZone, Utc};

    fn cats(h: &Habits) -> HashMap<Uuid, &'static str> {
        crate::intelligence::nlp::categorize_all(&h.apps, &h.rows)
    }

    #[test]
    fn no_data_gives_no_persona() {
        assert!(build_persona(&[], &HashMap::new()).is_none());
    }

    #[test]
    fn planted_week_is_described_correctly() {
        let h = habits(28, 3);
        let p = build_persona(&h.rows, &cats(&h)).expect("persona");
        // Mornings 09-12 are the most active block, mostly Engineering apps
        assert_eq!(p.dominant_category, "Engineering");
        assert!(
            p.peak_start_hour >= 8 && p.peak_start_hour <= 10,
            "peak {}",
            p.peak_start_hour
        );
        assert_eq!(p.days_observed, 28);
        assert_eq!(p.confidence, "high");
        // shares are a distribution
        let sum: f64 = p.category_shares.iter().map(|s| s.share).sum();
        assert!((sum - 1.0).abs() < 1e-9);
        assert!(
            p.category_shares
                .windows(2)
                .all(|w| w[0].share >= w[1].share)
        );
        assert!(p.title.to_lowercase().contains("engineering"));
        assert_eq!(p.traits.len(), 4);
        assert!(p.weekend_share > 0.0 && p.weekend_share < 0.5); // only the evening block
    }

    #[test]
    fn rhythm_follows_local_time_not_utc() {
        // 04:00-06:00 UTC at +05:30 is 09:30-11:30 local: a morning person
        let a = app("Visual Studio Code", "Code.exe");
        let rows: Vec<AppRow> = (0..5)
            .map(|d| {
                let t = Utc.with_ymd_and_hms(2026, 12, 7, 4, 0, 0).unwrap() + Duration::days(d);
                row(a.app_id, t, 7200, 330)
            })
            .collect();
        let map: HashMap<Uuid, &'static str> = [(a.app_id, "Engineering")].into();
        let p = build_persona(&rows, &map).unwrap();
        assert_eq!(p.chronotype, "Early bird");
        assert_eq!((p.peak_start_hour, p.peak_end_hour), (9, 12));
        assert_eq!(p.confidence, "medium");
    }

    #[test]
    fn night_owl_and_wraparound_peak() {
        let a = app("Spotify", "Spotify.exe");
        let rows: Vec<AppRow> = (0..4)
            .map(|d| {
                let t = Utc.with_ymd_and_hms(2026, 12, 7, 23, 0, 0).unwrap() + Duration::days(d);
                row(a.app_id, t, 7200, 0) // 23:00-01:00
            })
            .collect();
        let map: HashMap<Uuid, &'static str> = [(a.app_id, "Personal")].into();
        let p = build_persona(&rows, &map).unwrap();
        assert_eq!(p.chronotype, "Night owl");
        assert_eq!(p.peak_end_hour, (p.peak_start_hour + 3) % 24);
        assert!(p.peak_start_hour == 22 || p.peak_start_hour == 23 || p.peak_start_hour == 0);
    }

    #[test]
    fn focus_style_follows_switch_rate() {
        let a = app("Code", "Code.exe");
        let map: HashMap<Uuid, &'static str> = [(a.app_id, "Engineering")].into();
        let t0 = Utc.with_ymd_and_hms(2026, 12, 7, 9, 0, 0).unwrap();
        // 3 long sessions in 3 hours -> 1 switch per hour
        let calm: Vec<AppRow> = (0..3)
            .map(|i| row(a.app_id, t0 + Duration::hours(i), 3500, 0))
            .collect();
        assert_eq!(
            build_persona(&calm, &map).unwrap().focus_style,
            "Deep focus"
        );
        // 120 two-minute sessions back to back -> 30 switches per hour
        let busy: Vec<AppRow> = (0..120)
            .map(|i| row(a.app_id, t0 + Duration::seconds(i * 120), 120, 0))
            .collect();
        assert_eq!(
            build_persona(&busy, &map).unwrap().focus_style,
            "Context switcher"
        );
        // 20 per hour is in between
        let mid: Vec<AppRow> = (0..60)
            .map(|i| row(a.app_id, t0 + Duration::seconds(i * 180), 180, 0))
            .collect();
        assert_eq!(build_persona(&mid, &map).unwrap().focus_style, "Balanced");
    }

    #[test]
    fn spread_out_usage_is_mixed_and_steady() {
        let a = app("Mystery", "mystery.exe");
        let map: HashMap<Uuid, &'static str> = [(a.app_id, "Other")].into();
        let t0 = Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap();
        // one hour in each of 24 hours
        let rows: Vec<AppRow> = (0..24)
            .map(|h| row(a.app_id, t0 + Duration::hours(h), 3000, 0))
            .collect();
        let p = build_persona(&rows, &map).unwrap();
        assert_eq!(p.chronotype, "Steady through the day");
        assert_eq!(p.dominant_category, "Mixed");
        assert!(p.title.contains("mixed tools"));
        assert_eq!(p.confidence, "low"); // spans only 1 calendar day of data
    }

    #[test]
    fn never_names_apps() {
        let h = habits(14, 5);
        let p = build_persona(&h.rows, &cats(&h)).unwrap();
        let text = format!("{:?}", p);
        for a in h.apps.values() {
            assert!(
                !text.contains(&a.application_name),
                "persona leaked {}",
                a.application_name
            );
        }
    }
}
