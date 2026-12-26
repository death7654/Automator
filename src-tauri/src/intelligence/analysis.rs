// analysis.rs
//
// Hourly use, app-to-app transitions, habit chains and the weekly heatmap.

use crate::storage::database::AppDatabase;
use chrono::{DateTime, Datelike, Local, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

const SEP: char = '\u{1}';
const MAX_CHAIN: usize = 5;

/// One session. `start` and `end` are milliseconds since 1970.
#[derive(Deserialize)]
pub struct Slot {
    app_id: String,
    name: String,
    start: i64,
    end: i64,
}

#[derive(Serialize)]
pub struct AppName {
    id: String,
    name: String,
}

#[derive(Serialize)]
pub struct Habit {
    key: String,
    apps: Vec<AppName>,
    count: u32,
    total: u32,
    pct: u32,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct HeatCell {
    day: u32,
    hour: u32,
    secs: f64,
    days: usize,
    intensity: f64,
    top_apps: Vec<(String, f64)>,
}

#[derive(Serialize)]
pub struct Analysis {
    hourly: BTreeMap<String, [f64; 24]>,
    #[serde(skip)]
    pairs: BTreeMap<String, u32>,
    #[serde(skip)]
    totals: BTreeMap<String, u32>,
    habits: Vec<Habit>,
    heat: Vec<Vec<HeatCell>>,
    today: Vec<Total>,
    week: Week,
}

/// `sample` is the preview data; without it the recorded sessions are used.
#[tauri::command]
pub async fn usage_analysis(
    db: tauri::State<'_, Arc<Mutex<AppDatabase>>>,
    sample: Option<Vec<Slot>>,
) -> Result<Analysis, String> {
    let slots = sample.unwrap_or_else(|| {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        d.app_usage
            .iter()
            .rev()
            .take(5000)
            .map(|r| Slot {
                app_id: r.app_id.to_string(),
                name: d.apps.get(&r.app_id).map_or_else(|| "Unknown".to_string(), |a| a.application_name.clone()),
                start: r.started_at.timestamp_millis(),
                end: r.ended_at.timestamp_millis(),
            })
            .collect()
    });
    let result = analyse(slots);
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((result.hourly.clone(), result.pairs.clone(), result.totals.clone()));
    Ok(result)
}

fn analyse(mut list: Vec<Slot>) -> Analysis {
    list.sort_by_key(|s| s.start);
    let mut hourly: BTreeMap<String, [f64; 24]> = BTreeMap::new();
    let mut pairs: BTreeMap<String, u32> = BTreeMap::new();
    let mut totals: BTreeMap<String, u32> = BTreeMap::new();
    let mut names: BTreeMap<&str, &str> = BTreeMap::new();
    let mut cells: Vec<(f64, BTreeMap<&str, f64>, HashSet<chrono::NaiveDate>)> = vec![Default::default(); 168];

    for (i, s) in list.iter().enumerate() {
        names.insert(&s.app_id, &s.name);
        *totals.entry(s.app_id.clone()).or_default() += 1;
        if let Some(b) = list.get(i + 1) {
            if b.app_id != s.app_id && b.start - s.end <= 5 * 60_000 {
                *pairs.entry(format!("{}{SEP}{}", s.app_id, b.app_id)).or_default() += 1;
            }
        }
        let hours = hourly.entry(s.app_id.clone()).or_insert([0.0; 24]);
        let mut t = s.start;
        while t < s.end {
            let Some(utc) = DateTime::<Utc>::from_timestamp_millis(t) else { break };
            let local = Local.from_utc_datetime(&utc.naive_utc());
            let into_hour = i64::from(local.minute() * 60 + local.second()) * 1000 + t.rem_euclid(1000);
            let next = (t - into_hour + 3_600_000).min(s.end);
            let secs = (next - t) as f64 / 1000.0;
            let hour = local.hour() as usize;
            hours[hour] += secs;
            let cell = &mut cells[local.weekday().num_days_from_monday() as usize * 24 + hour];
            cell.0 += secs;
            *cell.1.entry(&s.name).or_default() += secs;
            cell.2.insert(local.date_naive());
            t = next;
        }
    }

    let max = cells.iter().map(|c| c.0).fold(1.0, f64::max);
    let flat: Vec<HeatCell> = cells
        .into_iter()
        .enumerate()
        .map(|(i, (secs, apps, days))| {
            let mut top: Vec<(String, f64)> = apps.into_iter().map(|(n, v)| (n.to_string(), v)).collect();
            top.sort_by(|a, b| b.1.total_cmp(&a.1));
            top.truncate(3);
            HeatCell { day: i as u32 / 24, hour: i as u32 % 24, secs, days: days.len(), intensity: secs / max, top_apps: top }
        })
        .collect();

    let habits = habits(&pairs, &totals, &names);
    let (today, week) = summaries(&list);
    Analysis { today, week, hourly, pairs, totals, habits, heat: flat.chunks(24).map(<[HeatCell]>::to_vec).collect() }
}

#[derive(Serialize)]
pub struct Total {
    app_id: String,
    application_name: String,
    executable_name: String,
    total_secs: u64,
    sessions: u32,
    bar_pct: u64,
}

#[derive(Serialize)]
pub struct Day {
    start: i64,
    label: String,
    secs: u64,
    pct: f64,
    today: bool,
}

#[derive(Serialize)]
pub struct WeekApp {
    name: String,
    secs: u64,
    change: String,
}

#[derive(Serialize)]
pub struct Week {
    days: Vec<Day>,
    total: u64,
    change: Option<i64>,
    apps: Vec<WeekApp>,
}

/// Today's totals and the last seven days against the seven before.
fn summaries(list: &[Slot]) -> (Vec<Total>, Week) {
    // midnight `ago` days back, in milliseconds
    let midnight = |ago: i64| crate::local_midnight(ago).timestamp_millis();
    let overlap = |s: &Slot, from: i64, to: i64| (s.end.min(to) - s.start.max(from)).max(0) as u64 / 1000;
    let today_start = midnight(0);

    let mut today: BTreeMap<&str, (&str, u64, u32)> = BTreeMap::new();
    for s in list.iter().filter(|s| s.start >= today_start) {
        let e = today.entry(&s.app_id).or_insert((&s.name, 0, 0));
        e.1 += (s.end - s.start).max(0) as u64 / 1000;
        e.2 += 1;
    }
    let max = today.values().map(|v| v.1).max().unwrap_or(0).max(1);
    let mut today: Vec<Total> = today
        .into_iter()
        .map(|(id, (name, secs, sessions))| Total {
            app_id: id.to_string(),
            application_name: name.to_string(),
            executable_name: String::new(),
            total_secs: secs,
            sessions,
            bar_pct: (secs * 100 / max).max(2),
        })
        .collect();
    today.sort_by(|a, b| b.total_secs.cmp(&a.total_secs));

    let mut days: Vec<Day> = (0..7)
        .map(|i| {
            let start = midnight(6 - i);
            let secs = list.iter().map(|s| overlap(s, start, midnight(5 - i))).sum();
            let label = Local.timestamp_millis_opt(start).earliest().map_or_else(String::new, |d| d.format("%a").to_string());
            Day { start, label, secs, pct: 0.0, today: i == 6 }
        })
        .collect();
    let busiest = days.iter().map(|d| d.secs).max().unwrap_or(0).max(1);
    for d in &mut days {
        d.pct = d.secs as f64 * 100.0 / busiest as f64;
    }

    let (before, start, end) = (midnight(13), midnight(6), midnight(-1));
    let mut per_app: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for s in list {
        let e = per_app.entry(&s.name).or_default();
        e.0 += overlap(s, start, end);
        e.1 += overlap(s, before, start);
    }
    let total: u64 = days.iter().map(|d| d.secs).sum();
    let previous: u64 = per_app.values().map(|v| v.1).sum();
    let percent = |now: u64, then: u64| ((now as f64 - then as f64) * 100.0 / then as f64).round() as i64;
    let mut apps: Vec<WeekApp> = per_app
        .into_iter()
        .filter(|(_, v)| v.0 > 0)
        .map(|(name, (secs, prev))| {
            let change = if prev == 0 && previous > 0 {
                "new".to_string()
            } else if prev >= 600 {
                format!("{:+}%", percent(secs, prev))
            } else {
                String::new()
            };
            WeekApp { name: name.to_string(), secs, change }
        })
        .collect();
    apps.sort_by(|a, b| b.secs.cmp(&a.secs));
    apps.truncate(6);

    let change = (previous >= 1800).then(|| percent(total, previous));
    (today, Week { days, total, change, apps })
}

/// Whether a rule's time window covers this hour. Windows may wrap past midnight.
#[tauri::command]
pub fn rule_matches(hour: u32, start_hour: u32, end_hour: u32) -> bool {
    if start_hour == end_hour {
        true
    } else if start_hour < end_hour {
        hour >= start_hour && hour < end_hour
    } else {
        hour >= start_hour || hour < end_hour
    }
}

/// Chains of two to five apps built from strong steps (seen 3+ times, 30%+ of the time).
fn habits(pairs: &BTreeMap<String, u32>, totals: &BTreeMap<String, u32>, names: &BTreeMap<&str, &str>) -> Vec<Habit> {
    let mut out: BTreeMap<&str, Vec<(&str, u32, u32)>> = BTreeMap::new();
    for (key, &count) in pairs {
        let Some((a, b)) = key.split_once(SEP) else { continue };
        let total = totals.get(a).copied().unwrap_or(0);
        let pct = if total > 0 { (100.0 * f64::from(count) / f64::from(total)).round() as u32 } else { 0 };
        if count >= 3 && pct >= 30 {
            out.entry(a).or_default().push((b, count, pct));
        }
    }
    for list in out.values_mut() {
        list.sort_by(|x, y| y.1.cmp(&x.1));
    }

    let mut chains: Vec<(Vec<&str>, u32, u32)> = Vec::new();
    for (&first, list) in &out {
        for &(to, mut count, mut pct) in list {
            let mut ids = vec![first, to];
            while ids.len() < MAX_CHAIN {
                let next = out.get(ids[ids.len() - 1]).and_then(|l| l.iter().find(|e| !ids.contains(&e.0)));
                let Some(&(id, c, p)) = next else { break };
                ids.push(id);
                count = count.min(c);
                pct = pct.min(p);
            }
            chains.push((ids, count, pct));
        }
    }

    // drop routines that sit inside a longer one
    let inside = |i: usize| {
        let short = &chains[i].0;
        chains.iter().any(|(long, ..)| long.len() > short.len() && long.windows(short.len()).any(|w| w == short.as_slice()))
    };
    // the same apps in another order are one routine: keep the strongest
    let strength = |count: u32, pct: u32| f64::from(pct) * f64::from(count + 1).ln();
    let mut by_set: BTreeMap<Vec<&str>, usize> = BTreeMap::new();
    for i in (0..chains.len()).filter(|&i| !inside(i)) {
        let mut set = chains[i].0.clone();
        set.sort_unstable();
        let best = by_set.entry(set).or_insert(i);
        if strength(chains[i].1, chains[i].2) > strength(chains[*best].1, chains[*best].2) {
            *best = i;
        }
    }
    let score = |i: usize| strength(chains[i].1, chains[i].2) * (1.0 + 0.15 * (chains[i].0.len() as f64 - 2.0));
    let mut kept: Vec<usize> = by_set.into_values().collect();
    kept.sort_by(|&a, &b| score(b).total_cmp(&score(a)));

    kept.into_iter()
        .take(6)
        .map(|i| {
            let (ids, count, pct) = &chains[i];
            Habit {
                key: ids.join(&SEP.to_string()),
                apps: ids.iter().map(|&id| AppName { id: id.to_string(), name: names.get(id).unwrap_or(&id).to_string() }).collect(),
                count: *count,
                total: totals.get(ids[0]).copied().unwrap_or(0),
                pct: *pct,
            }
        })
        .collect()
}

type Last = (BTreeMap<String, [f64; 24]>, BTreeMap<String, u32>, BTreeMap<String, u32>);
/// Kept from the latest analysis, for ranking workspaces.
static LAST: Mutex<Option<Last>> = Mutex::new(None);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    id: String,
    app_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    name: String,
    enabled: bool,
    start_hour: u32,
    end_hour: u32,
    workspace_id: String,
    boost: f64,
}

#[derive(Serialize)]
pub struct Reason {
    icon: &'static str,
    text: String,
}

#[derive(Serialize)]
pub struct Rank {
    id: String,
    confidence: u32,
    reasons: Vec<Reason>,
}

fn reason(icon: &'static str, text: String) -> Reason {
    Reason { icon, text }
}

/// Scores each workspace for this hour, the app in focus and the user's rules. Best first.
#[tauri::command]
pub fn rank_workspaces(
    workspaces: Vec<Workspace>,
    rules: Vec<Rule>,
    current: Option<String>,
    current_name: Option<String>,
    hour: u32,
    hour_label: String,
) -> Vec<Rank> {
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let hour = hour % 24;
    let mut out: Vec<Rank> = workspaces
        .into_iter()
        .map(|ws| {
            let mut reasons = Vec::new();
            let mut score = 0.0;
            let mut sum = [0.0_f64; 24];
            if let Some((hourly, ..)) = last.as_ref() {
                for v in ws.app_ids.iter().filter_map(|id| hourly.get(id)) {
                    for h in 0..24 {
                        sum[h] += v[h];
                    }
                }
            }
            let smooth: [f64; 24] = std::array::from_fn(|h| sum[h] + 0.5 * (sum[(h + 23) % 24] + sum[(h + 1) % 24]));
            let peak = smooth.iter().copied().fold(0.0, f64::max);
            if peak > 0.0 {
                let affinity = smooth[hour as usize] / peak;
                score += 70.0 * affinity;
                if affinity >= 0.5 {
                    reasons.push(reason("clock", format!("Usually active around {hour_label}")));
                }
            }
            if let Some(cur) = &current {
                if ws.app_ids.contains(cur) {
                    score += 20.0;
                    reasons.push(reason("app", format!("{} is in focus", current_name.as_deref().unwrap_or("An app"))));
                } else if let Some((_, pairs, totals)) = last.as_ref() {
                    let base = f64::from(totals.get(cur).copied().unwrap_or(0));
                    let mut best = 0.0_f64;
                    if base > 0.0 {
                        for id in &ws.app_ids {
                            let n = pairs.get(&format!("{cur}{SEP}{id}")).copied().unwrap_or(0);
                            best = best.max(f64::from(n) / base);
                        }
                    }
                    if best >= 0.25 {
                        score += 20.0 * best;
                        let name = current_name.as_deref().unwrap_or("this app");
                        reasons.push(reason("link", format!("Often follows {name} ({}%)", (best * 100.0).round())));
                    }
                }
            }
            for r in rules.iter().filter(|r| r.enabled && r.workspace_id == ws.id) {
                if rule_matches(hour, r.start_hour, r.end_hour) {
                    score += r.boost;
                    reasons.push(reason("bolt", format!("Rule: {} (+{}%)", r.name, r.boost)));
                }
            }
            if reasons.is_empty() {
                let text = if peak > 0.0 { "Not typical for this hour" } else { "Not enough history yet" };
                reasons.push(reason("clock", text.to_string()));
            }
            let confidence = if ws.app_ids.is_empty() { 0 } else { score.round().clamp(0.0, 99.0) as u32 };
            Rank { id: ws.id, confidence, reasons }
        })
        .collect();
    out.sort_by(|a, b| b.confidence.cmp(&a.confidence));
    out
}
