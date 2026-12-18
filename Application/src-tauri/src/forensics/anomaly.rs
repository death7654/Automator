// anomaly.rs
//
// Finds usage sessions that do not fit your normal pattern, using an Isolation Forest
// (Liu, Ting and Zhou, 2008): random trees isolate unusual points in fewer splits than
// ordinary ones, so a short average path means "anomalous".
//
// Each session is described by six numbers:
//   time of day as sin and cos (so 23:00 and 01:00 are close), weekend or not,
//   log of the length, how rare the app is overall, and how rare the app is at this hour.
//
// The forest only ranks sessions; the reasons shown to the user come from plain rules so
// that every flag can be explained in one sentence. A fixed seed makes results repeatable.

use crate::storage::database::{AppInfo, AppRow};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::HashMap;
use uuid::Uuid;

const D: usize = 6;
const TREES: usize = 100;
const SUBSAMPLE: usize = 256;
pub const MIN_SESSIONS: usize = 60;
const MIN_SECS: u64 = 10;
const FLAG_FRACTION: f64 = 0.02;
const MIN_SCORE: f64 = 0.55;
const MAX_REPORTED: usize = 30;
const SEED: u64 = 0x9E37_79B9_7F4A_7C15;

#[derive(Debug, Clone, Serialize)]
pub struct Anomaly {
    pub id: Uuid,
    pub app_name: String,
    pub started_at: DateTime<Utc>,
    pub duration_secs: u64,
    pub score: f64,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnomalyReport {
    pub ready: bool,
    pub message: String,
    pub sessions_analysed: usize,
    pub anomalies: Vec<Anomaly>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SelfTest {
    pub ready: bool,
    pub message: String,
    pub injected: usize,
    pub found_in_top_k: usize,
    pub recall_at_k: f64,
    /// The hit rate that picking sessions at random would give, for comparison.
    pub random_expectation: f64,
}

// ---------------------------------------------------------------- random numbers

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

// ---------------------------------------------------------------- the forest

enum Node {
    Leaf(usize),
    Split {
        feature: usize,
        value: f64,
        left: Box<Node>,
        right: Box<Node>,
    },
}

fn build(data: &[[f64; D]], idx: &[usize], depth: usize, max_depth: usize, rng: &mut XorShift) -> Node {
    if depth >= max_depth || idx.len() <= 1 {
        return Node::Leaf(idx.len());
    }
    for _ in 0..(D * 2) {
        let f = rng.below(D);
        let mut lo = f64::MAX;
        let mut hi = f64::MIN;
        for &i in idx {
            let v = data[i][f];
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
        if hi - lo < 1e-12 {
            continue;
        }
        let split = lo + rng.unit() * (hi - lo);
        let (left, right): (Vec<usize>, Vec<usize>) = idx.iter().copied().partition(|&i| data[i][f] < split);
        if left.is_empty() || right.is_empty() {
            continue;
        }
        return Node::Split {
            feature: f,
            value: split,
            left: Box::new(build(data, &left, depth + 1, max_depth, rng)),
            right: Box::new(build(data, &right, depth + 1, max_depth, rng)),
        };
    }
    Node::Leaf(idx.len())
}

/// Average path length of an unsuccessful search in a binary tree of n points.
fn c_factor(n: usize) -> f64 {
    if n <= 1 {
        return 0.0;
    }
    let n = n as f64;
    2.0 * ((n - 1.0).ln() + 0.577_215_664_9) - 2.0 * (n - 1.0) / n
}

fn path_length(node: &Node, x: &[f64; D], depth: f64) -> f64 {
    match node {
        Node::Leaf(size) => depth + c_factor(*size),
        Node::Split {
            feature,
            value,
            left,
            right,
        } => {
            if x[*feature] < *value {
                path_length(left, x, depth + 1.0)
            } else {
                path_length(right, x, depth + 1.0)
            }
        }
    }
}

/// Anomaly score between 0 and 1 for every row of `data`. Around 0.5 is ordinary.
fn isolation_scores(data: &[[f64; D]]) -> Vec<f64> {
    let n = data.len();
    if n < 2 {
        return vec![0.5; n];
    }
    let psi = SUBSAMPLE.min(n);
    let max_depth = (psi as f64).log2().ceil() as usize;
    let mut rng = XorShift(SEED);

    let mut forest: Vec<Node> = Vec::with_capacity(TREES);
    for _ in 0..TREES {
        let mut pool: Vec<usize> = (0..n).collect();
        for i in 0..psi {
            let j = i + rng.below(n - i);
            pool.swap(i, j);
        }
        forest.push(build(data, &pool[..psi], 0, max_depth, &mut rng));
    }

    let norm = c_factor(psi).max(1e-9);
    data.iter()
        .map(|x| {
            let mean = forest.iter().map(|t| path_length(t, x, 0.0)).sum::<f64>() / TREES as f64;
            2f64.powf(-mean / norm)
        })
        .collect()
}

// ---------------------------------------------------------------- features

fn local_seconds(r: &AppRow) -> i64 {
    r.started_at.timestamp() + r.tz_offset_min as i64 * 60
}
fn local_hour(r: &AppRow) -> usize {
    (local_seconds(r).rem_euclid(86400) / 3600) as usize
}
fn is_weekend(r: &AppRow) -> bool {
    // 1970-01-01 was a Thursday, so with Monday = 0 the weekday is (days + 3) mod 7
    let weekday = (local_seconds(r).div_euclid(86400) + 3).rem_euclid(7);
    weekday >= 5
}

struct Stats {
    total: usize,
    app_total: HashMap<Uuid, usize>,
    app_hour: HashMap<(Uuid, usize), usize>,
    durations: HashMap<Uuid, Vec<u64>>,
}

fn stats_of(sessions: &[&AppRow]) -> Stats {
    let mut st = Stats {
        total: sessions.len(),
        app_total: HashMap::new(),
        app_hour: HashMap::new(),
        durations: HashMap::new(),
    };
    for r in sessions {
        *st.app_total.entry(r.app_id).or_insert(0) += 1;
        *st.app_hour.entry((r.app_id, local_hour(r))).or_insert(0) += 1;
        st.durations.entry(r.app_id).or_default().push(r.duration_secs);
    }
    for v in st.durations.values_mut() {
        v.sort_unstable();
    }
    st
}

fn features(r: &AppRow, st: &Stats) -> [f64; D] {
    let hour = local_hour(r);
    let angle = (hour as f64 + 0.5) / 24.0 * std::f64::consts::TAU;
    let app_total = *st.app_total.get(&r.app_id).unwrap_or(&1) as f64;
    let at_hour = *st.app_hour.get(&(r.app_id, hour)).unwrap_or(&1) as f64;
    let share = app_total / st.total.max(1) as f64;
    [
        angle.sin(),
        angle.cos(),
        if is_weekend(r) { 1.0 } else { 0.0 },
        (r.duration_secs as f64 + 1.0).ln(),
        -share.ln(),
        -((at_hour + 1.0) / (app_total + 24.0)).ln(),
    ]
}

fn fmt_dur(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}m", (secs / 60).max(1))
    }
}

fn reasons_for(r: &AppRow, st: &Stats, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let hour = local_hour(r);
    let app_total = *st.app_total.get(&r.app_id).unwrap_or(&0);
    let at_hour = *st.app_hour.get(&(r.app_id, hour)).unwrap_or(&0);

    if app_total >= 10 && (at_hour as f64) <= (app_total as f64 * 0.02).max(1.0) {
        out.push(format!(
            "{name} is rarely used around {hour:02}:00 ({at_hour} of {app_total} sessions)"
        ));
    }
    if let Some(d) = st.durations.get(&r.app_id) {
        if app_total >= 10 {
            let median = d[d.len() / 2];
            if r.duration_secs > 900 && r.duration_secs > median.saturating_mul(3) {
                out.push(format!(
                    "Much longer than usual: {} against a typical {}",
                    fmt_dur(r.duration_secs),
                    fmt_dur(median)
                ));
            }
        }
    }
    if app_total <= 5 {
        out.push(format!("{name} has only been seen {app_total} times"));
    }
    if hour < 5 {
        out.push("Late-night activity".to_string());
    }
    if out.is_empty() {
        out.push("An unusual mix of time, app and length".to_string());
    }
    out
}

// ---------------------------------------------------------------- public API

fn usable(rows: &[AppRow]) -> Vec<&AppRow> {
    rows.iter().filter(|r| r.duration_secs >= MIN_SECS).collect()
}

pub fn detect(rows: &[AppRow], apps: &HashMap<Uuid, AppInfo>) -> AnomalyReport {
    let sessions = usable(rows);
    if sessions.len() < MIN_SESSIONS {
        return AnomalyReport {
            ready: false,
            message: format!(
                "Needs at least {MIN_SESSIONS} sessions to learn what is normal; there are {} so far.",
                sessions.len()
            ),
            sessions_analysed: sessions.len(),
            anomalies: Vec::new(),
        };
    }

    let st = stats_of(&sessions);
    let data: Vec<[f64; D]> = sessions.iter().map(|r| features(r, &st)).collect();
    let scores = isolation_scores(&data);

    let mut order: Vec<usize> = (0..sessions.len()).collect();
    order.sort_by(|&a, &b| scores[b].partial_cmp(&scores[a]).unwrap_or(std::cmp::Ordering::Equal));

    let want = ((sessions.len() as f64 * FLAG_FRACTION).ceil() as usize).clamp(1, MAX_REPORTED);
    let anomalies: Vec<Anomaly> = order
        .into_iter()
        .take(want)
        .filter(|&i| scores[i] >= MIN_SCORE)
        .map(|i| {
            let r = sessions[i];
            let name = apps
                .get(&r.app_id)
                .map(|a| a.application_name.clone())
                .unwrap_or_else(|| "Unknown app".to_string());
            Anomaly {
                id: r.id,
                reasons: reasons_for(r, &st, &name),
                app_name: name,
                started_at: r.started_at,
                duration_secs: r.duration_secs,
                score: (scores[i] * 1000.0).round() / 1000.0,
            }
        })
        .collect();

    AnomalyReport {
        ready: true,
        message: if anomalies.is_empty() {
            "Nothing stands out from your usual pattern.".to_string()
        } else {
            format!("{} sessions stand out from your usual pattern.", anomalies.len())
        },
        sessions_analysed: sessions.len(),
        anomalies,
    }
}

/// Checks the detector against outliers we planted ourselves: sessions of your most-used app
/// at about 03:00 on days you actually used the computer, half of them very long. If the
/// forest ranks these near the top, it can find obvious outliers. It says nothing about how
/// it copes with subtle ones, and the report should say so.
pub fn selftest(rows: &[AppRow]) -> SelfTest {
    const INJECT: usize = 10;
    let real = usable(rows);
    if real.len() < MIN_SESSIONS + 40 {
        return SelfTest {
            ready: false,
            message: format!("Needs at least {} sessions; there are {} so far.", MIN_SESSIONS + 40, real.len()),
            injected: 0,
            found_in_top_k: 0,
            recall_at_k: 0.0,
            random_expectation: 0.0,
        };
    }

    // the most-used app by total time
    let mut by_app: HashMap<Uuid, u64> = HashMap::new();
    for r in &real {
        *by_app.entry(r.app_id).or_insert(0) += r.duration_secs;
    }
    let victim = by_app
        .iter()
        .max_by_key(|(_, secs)| **secs)
        .map(|(id, _)| *id)
        .unwrap_or_else(Uuid::nil);

    let mut planted: Vec<AppRow> = Vec::with_capacity(INJECT);
    for k in 0..INJECT {
        let base = real[(k * real.len()) / INJECT];
        let off = base.tz_offset_min as i64 * 60;
        let day_start_local = (base.started_at.timestamp() + off).div_euclid(86400) * 86400;
        let start_utc = day_start_local + 3 * 3600 + ((k as i64 * 7) % 50) * 60 - off;
        let dur: u64 = if k % 2 == 0 { 2400 } else { 5400 };
        let Some(started_at) = DateTime::<Utc>::from_timestamp(start_utc, 0) else { continue };
        let mut row = base.clone();
        row.id = Uuid::new_v4();
        row.app_id = victim;
        row.started_at = started_at;
        row.ended_at = started_at + chrono::Duration::seconds(dur as i64);
        row.duration_secs = dur;
        row.active_secs = dur;
        planted.push(row);
    }

    let planted_ids: Vec<Uuid> = planted.iter().map(|r| r.id).collect();
    let mut all: Vec<&AppRow> = real.clone();
    all.extend(planted.iter());

    let st = stats_of(&all);
    let data: Vec<[f64; D]> = all.iter().map(|r| features(r, &st)).collect();
    let scores = isolation_scores(&data);

    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by(|&a, &b| scores[b].partial_cmp(&scores[a]).unwrap_or(std::cmp::Ordering::Equal));

    let k = planted.len();
    let found = order
        .iter()
        .take(k)
        .filter(|&&i| planted_ids.contains(&all[i].id))
        .count();

    SelfTest {
        ready: true,
        message: format!(
            "Planted {k} sessions that do not belong; {found} of them are among the top {k} flagged."
        ),
        injected: k,
        found_in_top_k: found,
        recall_at_k: if k == 0 { 0.0 } else { found as f64 / k as f64 },
        random_expectation: if all.is_empty() { 0.0 } else { k as f64 / all.len() as f64 },
    }
}
