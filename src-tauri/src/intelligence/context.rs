//! Next-app suggestions from a first-order Markov chain combined with time of day,
//! day of week and part of the month. Back-tested on the newest 20% of the history.
use std::collections::{BTreeSet, HashMap};
use chrono::{Datelike, Duration, NaiveDateTime, Timelike, Utc};
use serde::Serialize;
use uuid::Uuid;
use crate::intelligence::insights;
use crate::storage::database::{AppInfo, AppRow};

#[derive(Clone, Copy)]
struct When { hour: u32, weekday: u32, part: u32 }
impl When {
    fn of(t: NaiveDateTime) -> Self {
        Self { hour: t.hour(), weekday: t.weekday().num_days_from_monday(), part: (t.day0() / 7).min(3) }
    }
}
struct Event { app: Uuid, prev: Option<Uuid>, at: When, row: usize }

/// App switches in time order. A gap over 30 minutes starts a new chain.
fn events(rows: &[AppRow], skip: &BTreeSet<Uuid>) -> Vec<Event> {
    let mut out = Vec::new();
    let mut last: Option<(Uuid, chrono::DateTime<Utc>)> = None;
    for (row, r) in rows.iter().enumerate() {
        if r.duration_secs < 5 || skip.contains(&r.app_id) { continue; }
        let prev = last.filter(|(_, end)| r.started_at - *end <= Duration::minutes(30)).map(|p| p.0);
        last = Some((r.app_id, r.ended_at));
        if prev == Some(r.app_id) { continue; }
        let local = r.started_at.naive_utc() + Duration::minutes(r.tz_offset_min as i64);
        out.push(Event { app: r.app_id, prev, at: When::of(local), row });
    }
    out
}

const WEIGHTS: [f64; 5] = [0.45, 0.25, 0.10, 0.15, 0.05];
const REASONS: [&str; 5] = ["usually follows what you're using", "usual at this time of day",
    "usual on this day of the week", "usual for this day and time", "usual at this time of the month"];

/// Best apps for this moment as (app, score, main reason). `w` weighs the five signals.
fn rank(history: &[Event], prev: Option<Uuid>, now: When, w: [f64; 5], k: usize) -> Vec<(Uuid, f64, &'static str)> {
    let mut totals = [0f64; 5];
    let mut seen: HashMap<Uuid, (f64, [f64; 5])> = HashMap::new();
    for e in history {
        let d = e.at.hour.abs_diff(now.hour);
        let near = d.min(24 - d) <= 1;
        let day = e.at.weekday == now.weekday;
        let hit = [prev.is_some() && e.prev == prev, near, day, near && day, e.at.part == now.part];
        let entry = seen.entry(e.app).or_default();
        entry.0 += 1.0;
        for i in 0..5 {
            if hit[i] { totals[i] += 1.0; entry.1[i] += 1.0; }
        }
    }
    let n = history.len().max(1) as f64;
    let mut out: Vec<_> = seen.into_iter().filter(|(a, _)| Some(*a) != prev).map(|(app, (all, c))| {
        let base = all / n;
        // smoothed, so a signal seen only once or twice cannot dominate
        let parts: [f64; 5] = std::array::from_fn(|i| w[i] * (c[i] + 2.0 * base) / (totals[i] + 2.0));
        let best = (0..5).max_by(|a, b| parts[*a].total_cmp(&parts[*b])).unwrap_or(0);
        (app, parts.iter().sum::<f64>(), if w == [0.0; 5] { "used often" } else { REASONS[best] })
    }).collect();
    if w == [0.0; 5] {
        for o in &mut out { o.1 = history.iter().filter(|e| e.app == o.0).count() as f64; }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out.truncate(k);
    out
}

#[derive(Serialize)]
pub struct Item { pub name: String, pub reason: String }
#[derive(Serialize)]
pub struct Score { pub name: String, pub percent: f64 }
#[derive(Serialize)]
pub struct Report { pub items: Vec<Item>, pub tests: usize, pub scores: Vec<Score> }

pub fn suggest(rows: &[AppRow], apps: &HashMap<Uuid, AppInfo>, untracked: &[String], now: NaiveDateTime) -> Report {
    // this app is in front while its suggestions are being read, so leave it out
    let skip: BTreeSet<Uuid> = apps.values().filter(|a| {
        let exe = a.executable_name.to_ascii_lowercase();
        exe == "automator.exe" || exe == "personatrace.exe" || exe == "lockapp.exe" || untracked.contains(&exe)
    }).map(|a| a.app_id).collect();
    let all = events(rows, &skip);
    let name = |id: Uuid| apps.get(&id).map_or_else(|| "Unknown".into(), |a| a.application_name.clone());

    let items = rank(&all, all.last().map(|e| e.app), When::of(now), WEIGHTS, 3)
        .into_iter().map(|(a, _, reason)| Item { name: name(a), reason: reason.into() }).collect();

    let split = all.len() * 4 / 5;
    let (train, test) = all.split_at(split);
    let mut report = Report { items, tests: 0, scores: Vec::new() };
    if train.len() < 20 || test.len() < 5 { return report; }

    let cut = test[0].row;
    let fp = insights::compute(&rows[..cut], apps, rows[cut].started_at);
    let mut hits = [0usize; 4];
    for e in test {
        let Some(prev) = e.prev else { continue };
        report.tests += 1;
        for (i, w) in [[0.0; 5], [1.0, 0.0, 0.0, 0.0, 0.0], WEIGHTS].into_iter().enumerate() {
            hits[i] += rank(train, Some(prev), e.at, w, 3).iter().any(|r| r.0 == e.app) as usize;
        }
        let rec = insights::recommend_from(&fp, BTreeSet::from([prev]), e.at.hour as usize, 3);
        hits[3] += rec.items.iter().any(|r| r.app.app_id == e.app) as usize;
    }
    if report.tests > 0 {
        report.scores = ["Most used apps", "Markov chain only", "Markov + day, time, date", "FP-Growth recommender"]
            .iter().zip(hits)
            .map(|(n, h)| Score { name: n.to_string(), percent: 100.0 * h as f64 / report.tests as f64 })
            .collect();
    }
    report
}
