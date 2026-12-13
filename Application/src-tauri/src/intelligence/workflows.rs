// workflows.rs
//
// Automated workflow creation: turns the app combinations that FP-Growth found into
// ready-to-run workflows ("open these apps, in this order, at this time or when this
// app is opened"). Nothing here changes the existing mining, rules, recommender or
// insights code; it only reads their output.
//
//   cleaned sessions --> working windows with the order apps were first opened   (build_windows)
//   association rules --> candidate app sets, nested duplicates removed          (candidate_sets, prune_nested)
//   windows containing a set --> launch order and gaps between launches          (order_steps)
//   windows containing a set --> time-of-day / weekday habit                     (find_time_trigger)
//   rules inside a set --> "when X is open, start the rest"                      (find_context_trigger)
//   all of the above --> score, name, rank, cap                                  (generate_workflows)
//
//   at run time, on the live context:
//   is_due()    should this workflow start now? (trigger, cooldown, nothing half-running)
//   plan_run()  which steps still need launching? (apps already open are skipped)
//
// Privacy and safety: workflows are built only from sessions that passed filtering.rs, so a
// sensitive (redacted) app can never be part of a workflow. Launching goes through
// execution.rs, which applies the same allow / confirm / never policy as everything else.
// Auto-run is opt-in per workflow and off by default.
//
// The pure algorithms are at the top and are unit tested. WorkflowState (bottom) runs the
// hourly background job and holds the settings. The Tauri commands that expose it live in
// lib.rs and the code that actually opens the apps is in system/workflow_runner.rs.

#![allow(dead_code)]

use crate::analytics::filtering::filter_sessions;
use crate::analytics::pipeline::{PipelineConfig, mine_rules};
use crate::analytics::rules::AssociationRule;
use crate::analytics::timeslots::to_local;
use crate::analytics::transactions::build_transactions;
use crate::intelligence::nlp::categorize_all;
use crate::storage::database::{AppInfo, AppRow, PATH, log_error};
use chrono::{DateTime, Datelike, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type Db = Arc<Mutex<crate::storage::database::AppDatabase>>;

const REFRESH_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);
const SETTINGS_FILE: &str = "workflows.json";

// ---------------------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct WorkflowConfig {
    /// Most apps one workflow opens.
    pub max_steps: usize,
    /// Most workflows returned.
    pub max_workflows: usize,
    /// An app set must have been used together in at least this many working windows.
    pub min_windows: usize,
    /// A nested set is dropped when a bigger set appeared in at least this share of its windows.
    pub subset_keep_ratio: f64,
    /// Windows needed before a time-of-day habit is believed.
    pub min_windows_for_time: usize,
    /// Share of the windows that must start inside the hour band.
    pub time_peak_share: f64,
    /// Widest hour band that still counts as "a time of day".
    pub max_band_hours: usize,
    /// How many times more often than a uniform spread the band must be hit.
    pub min_time_concentration: f64,
    /// A weekday is part of the habit when it holds at least this share of the windows.
    pub weekday_min_share: f64,
    /// Rule confidence needed for a "when X is open" trigger.
    pub min_trigger_confidence: f64,
    /// Pause between two launches is clamped to this range (seconds).
    pub min_step_delay_secs: u64,
    pub max_step_delay_secs: u64,
    /// A workflow does not start again on its own within this time.
    pub cooldown: Duration,
}

impl Default for WorkflowConfig {
    fn default() -> Self {
        Self {
            max_steps: 5,
            max_workflows: 6,
            min_windows: 3,
            subset_keep_ratio: 0.75,
            min_windows_for_time: 5,
            time_peak_share: 0.6,
            max_band_hours: 3,
            min_time_concentration: 2.5,
            weekday_min_share: 0.1,
            min_trigger_confidence: 0.7,
            min_step_delay_secs: 2,
            max_step_delay_secs: 15,
            cooldown: Duration::hours(2),
        }
    }
}

// ---------------------------------------------------------------------------------------
// What the dashboard receives
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AppMeta {
    pub name: String,
    pub category: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WorkflowStep {
    pub app_id: Uuid,
    pub name: String,
    pub category: String,
    /// Seconds to wait after the previous step before opening this one (0 for the first).
    pub delay_secs: u64,
}

/// "This workflow usually starts at this time of day."
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TimeTrigger {
    /// Local hour the habit starts (0 to 23).
    pub start_hour: u8,
    /// Local hour it ends, exclusive. Smaller than `start_hour` when the band wraps midnight.
    pub end_hour: u8,
    /// Share of the windows that started inside the band.
    pub share: f64,
    /// `share` divided by the share a uniform spread would give. Above 1 means a real habit.
    pub concentration: f64,
    /// 0 = Monday ... 6 = Sunday. Empty means every day.
    pub weekdays: Vec<u8>,
}

/// "When these apps are open, the rest of the workflow usually follows."
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ContextTrigger {
    pub when_open: Vec<Uuid>,
    pub when_open_names: Vec<String>,
    pub confidence: f64,
    pub lift: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WorkflowStats {
    /// Working windows in which the whole set was used.
    pub windows: usize,
    pub support: f64,
    pub confidence: f64,
    pub lift: f64,
    /// Share of those windows in which the apps were opened in exactly the chosen order.
    pub order_consistency: f64,
    /// 0 to 1, the ranking key.
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Workflow {
    /// Stable between runs for the same set of apps.
    pub id: String,
    pub name: String,
    pub category: Option<String>,
    pub steps: Vec<WorkflowStep>,
    pub time_trigger: Option<TimeTrigger>,
    pub context_trigger: Option<ContextTrigger>,
    /// "time", "context" or "manual": the trigger that suits this workflow best.
    pub suggested_mode: String,
    pub stats: WorkflowStats,
    pub reasons: Vec<String>,
    /// Filled in when the report is read, from the saved settings.
    pub auto_run: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkflowReport {
    /// "computing", "no_data", "learning", "none_found" or "ready".
    pub status: String,
    pub message: String,
    pub computed_at: Option<DateTime<Utc>>,
    pub windows_analysed: usize,
    pub workflows: Vec<Workflow>,
}

impl WorkflowReport {
    fn computing() -> Self {
        Self {
            status: "computing".into(),
            message: "Looking for workflows in your history.".into(),
            computed_at: None,
            windows_analysed: 0,
            workflows: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------------------
// Step 1: working windows that remember the order apps were opened
// ---------------------------------------------------------------------------------------

/// One working window (same boundaries as `build_transactions`) with the moment each app
/// was first used in it. `Transaction` only keeps the set, so the order lives here.
#[derive(Debug, Clone)]
pub struct Window {
    pub tz_offset_min: i16,
    pub first_open: BTreeMap<Uuid, DateTime<Utc>>,
}

impl Window {
    fn started_at(&self) -> Option<DateTime<Utc>> {
        self.first_open.values().min().copied()
    }
}

pub fn build_windows(rows: &[AppRow], gap: Duration) -> Vec<Window> {
    let mut sorted: Vec<&AppRow> = rows.iter().collect();
    sorted.sort_by(|a, b| {
        a.device_id
            .cmp(&b.device_id)
            .then(a.started_at.cmp(&b.started_at))
    });

    struct Open {
        device: Uuid,
        end: DateTime<Utc>,
        win: Window,
    }
    let new_open = |r: &AppRow| {
        let mut first_open = BTreeMap::new();
        first_open.insert(r.app_id, r.started_at);
        Open {
            device: r.device_id,
            end: r.ended_at,
            win: Window {
                tz_offset_min: r.tz_offset_min,
                first_open,
            },
        }
    };

    let mut out: Vec<Window> = Vec::new();
    let mut cur: Option<Open> = None;
    for r in sorted {
        match cur.as_mut() {
            Some(o) if o.device == r.device_id && r.started_at - o.end <= gap => {
                // Rows are sorted by start, so the first insert is the earliest.
                o.win.first_open.entry(r.app_id).or_insert(r.started_at);
                if r.ended_at > o.end {
                    o.end = r.ended_at;
                }
            }
            _ => {
                if let Some(done) = cur.take() {
                    out.push(done.win);
                }
                cur = Some(new_open(r));
            }
        }
    }
    if let Some(done) = cur.take() {
        out.push(done.win);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Step 2: candidate app sets from the rules
// ---------------------------------------------------------------------------------------

struct Candidate {
    /// Sorted ascending.
    set: Vec<Uuid>,
    /// Indexes into the rule list of every rule whose two sides together make `set`.
    rules: Vec<usize>,
    /// Indexes of the windows that contain the whole set.
    windows: Vec<usize>,
}

fn candidate_sets(
    rules: &[AssociationRule<Uuid>],
    windows: &[Window],
    cfg: &WorkflowConfig,
) -> Vec<Candidate> {
    let mut by_set: BTreeMap<Vec<Uuid>, Vec<usize>> = BTreeMap::new();
    for (i, r) in rules.iter().enumerate() {
        let mut set: Vec<Uuid> = r
            .antecedent
            .iter()
            .chain(r.consequent.iter())
            .copied()
            .collect();
        set.sort();
        set.dedup();
        if set.len() < 2 || set.len() > cfg.max_steps {
            continue;
        }
        by_set.entry(set).or_default().push(i);
    }

    by_set
        .into_iter()
        .filter_map(|(set, rules)| {
            let idx: Vec<usize> = windows
                .iter()
                .enumerate()
                .filter(|(_, w)| set.iter().all(|a| w.first_open.contains_key(a)))
                .map(|(i, _)| i)
                .collect();
            if idx.len() < cfg.min_windows {
                None
            } else {
                Some(Candidate {
                    set,
                    rules,
                    windows: idx,
                })
            }
        })
        .collect()
}

/// "Figma + Zoom" adds nothing next to "Slack + Figma + Zoom" when they nearly always occur
/// together, but a smaller set with its own independent history is kept.
fn prune_nested(cands: Vec<Candidate>, ratio: f64) -> Vec<Candidate> {
    let keep: Vec<bool> = cands
        .iter()
        .map(|small| {
            !cands.iter().any(|big| {
                big.set.len() > small.set.len()
                    && small.set.iter().all(|a| big.set.contains(a))
                    && big.windows.len() as f64 >= ratio * small.windows.len() as f64
            })
        })
        .collect();
    cands
        .into_iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(c, _)| c)
        .collect()
}

// ---------------------------------------------------------------------------------------
// Step 3: launch order and spacing
// ---------------------------------------------------------------------------------------

fn median(v: &mut Vec<i64>) -> i64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// The order the apps of `set` were opened in one window (earliest first, ties by id).
fn sequence_in(w: &Window, set: &[Uuid]) -> Vec<Uuid> {
    let mut seq: Vec<(DateTime<Utc>, Uuid)> = set.iter().map(|a| (w.first_open[a], *a)).collect();
    seq.sort();
    seq.into_iter().map(|(_, a)| a).collect()
}

struct Ordered {
    /// (app, seconds to wait after the previous step)
    steps: Vec<(Uuid, u64)>,
    consistency: f64,
}

/// Chooses the launch order by the average position each app held across the windows
/// (robust against one odd day), and the gaps from the median time between first opens.
fn order_steps(set: &[Uuid], windows: &[&Window], cfg: &WorkflowConfig) -> Ordered {
    let mut rank_sum: HashMap<Uuid, f64> = set.iter().map(|a| (*a, 0.0)).collect();
    let mut offsets: HashMap<Uuid, Vec<i64>> = set.iter().map(|a| (*a, Vec::new())).collect();

    for w in windows {
        let seq = sequence_in(w, set);
        let t0 = w.first_open[&seq[0]];
        for (rank, a) in seq.iter().enumerate() {
            *rank_sum.get_mut(a).expect("app of the set") += rank as f64;
            offsets
                .get_mut(a)
                .expect("app of the set")
                .push((w.first_open[a] - t0).num_seconds());
        }
    }

    let n = windows.len().max(1) as f64;
    let mut keyed: Vec<(f64, i64, Uuid)> = set
        .iter()
        .map(|a| {
            let off = median(offsets.get_mut(a).expect("app of the set"));
            (rank_sum[a] / n, off, *a)
        })
        .collect();
    keyed.sort_by(|x, y| {
        x.0.partial_cmp(&y.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(x.1.cmp(&y.1))
            .then(x.2.cmp(&y.2))
    });

    let mut steps = Vec::with_capacity(keyed.len());
    let mut prev_off = 0_i64;
    for (i, (_, off, a)) in keyed.iter().enumerate() {
        let off = (*off).max(prev_off); // keep the offsets rising
        let delay = if i == 0 {
            0
        } else {
            ((off - prev_off).max(0) as u64)
                .clamp(cfg.min_step_delay_secs, cfg.max_step_delay_secs)
        };
        prev_off = off;
        steps.push((*a, delay));
    }

    let order: Vec<Uuid> = steps.iter().map(|(a, _)| *a).collect();
    let same = windows
        .iter()
        .filter(|w| sequence_in(w, set) == order)
        .count();
    Ordered {
        steps,
        consistency: same as f64 / n,
    }
}

// ---------------------------------------------------------------------------------------
// Step 4: when does the habit happen?
// ---------------------------------------------------------------------------------------

/// Looks for the narrowest run of local hours (up to `max_band_hours`, wrapping midnight)
/// that holds most of the window starts, and the weekdays they fall on.
fn find_time_trigger(windows: &[&Window], cfg: &WorkflowConfig) -> Option<TimeTrigger> {
    let n = windows.len();
    if n < cfg.min_windows_for_time {
        return None;
    }
    let mut hours = [0_usize; 24];
    let mut days = [0_usize; 7];
    for w in windows {
        let Some(start) = w.started_at() else {
            continue;
        };
        let local = to_local(start, w.tz_offset_min);
        hours[chrono::Timelike::hour(&local) as usize] += 1;
        days[local.weekday().num_days_from_monday() as usize] += 1;
    }

    for len in 1..=cfg.max_band_hours.min(23) {
        let mut best_start = 0;
        let mut best = 0;
        for s in 0..24 {
            let c: usize = (0..len).map(|k| hours[(s + k) % 24]).sum();
            if c > best {
                best = c;
                best_start = s;
            }
        }
        let share = best as f64 / n as f64;
        if share < cfg.time_peak_share {
            continue; // widen the band
        }
        let concentration = share / (len as f64 / 24.0);
        if concentration < cfg.min_time_concentration {
            return None; // wider bands only make this worse
        }
        let mut weekdays: Vec<u8> = (0..7)
            .filter(|d| days[*d] as f64 >= cfg.weekday_min_share * n as f64)
            .map(|d| d as u8)
            .collect();
        if weekdays.len() >= 6 {
            weekdays.clear(); // effectively every day
        }
        return Some(TimeTrigger {
            start_hour: best_start as u8,
            end_hour: ((best_start + len) % 24) as u8,
            share,
            concentration,
            weekdays,
        });
    }
    None
}

fn hour_in_band(hour: usize, start: u8, end: u8) -> bool {
    let (h, s, e) = (hour as u8, start, end);
    if s < e { h >= s && h < e } else { h >= s || h < e }
}

// ---------------------------------------------------------------------------------------
// Step 5: "when X is open, start the rest"
// ---------------------------------------------------------------------------------------

/// The strongest rule that splits this set. The smaller the left side, the earlier it can
/// fire, so ties on confidence go to the shorter antecedent.
fn find_context_trigger(
    cand: &Candidate,
    rules: &[AssociationRule<Uuid>],
    metas: &HashMap<Uuid, AppMeta>,
    cfg: &WorkflowConfig,
) -> Option<ContextTrigger> {
    let best = cand.rules.iter().map(|i| &rules[*i]).max_by(|a, b| {
        a.confidence
            .partial_cmp(&b.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(b.antecedent.len().cmp(&a.antecedent.len()))
            .then(
                a.lift
                    .partial_cmp(&b.lift)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(b.antecedent.cmp(&a.antecedent))
    })?;
    if best.confidence < cfg.min_trigger_confidence {
        return None;
    }
    Some(ContextTrigger {
        when_open: best.antecedent.clone(),
        when_open_names: best.antecedent.iter().map(|a| name_of(metas, a)).collect(),
        confidence: best.confidence,
        lift: best.lift,
    })
}

// ---------------------------------------------------------------------------------------
// Step 6: put it together
// ---------------------------------------------------------------------------------------

fn name_of(metas: &HashMap<Uuid, AppMeta>, id: &Uuid) -> String {
    metas
        .get(id)
        .map(|m| m.name.clone())
        .unwrap_or_else(|| "Unknown app".into())
}

fn category_of(metas: &HashMap<Uuid, AppMeta>, id: &Uuid) -> String {
    metas
        .get(id)
        .map(|m| m.category.clone())
        .unwrap_or_else(|| "Other".into())
}

/// FNV-1a over the sorted app ids: the same apps always give the same id.
pub fn workflow_id(sorted_set: &[Uuid]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for id in sorted_set {
        for b in id.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("wf-{h:016x}")
}

fn dominant_category(steps: &[WorkflowStep]) -> Option<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for s in steps.iter().filter(|s| s.category != "Other") {
        *counts.entry(s.category.as_str()).or_insert(0) += 1;
    }
    // BTreeMap order makes the tie-break alphabetical.
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))
        .map(|(c, _)| c.to_string())
}

fn join_names(steps: &[WorkflowStep], max: usize) -> String {
    let mut names: Vec<String> = steps.iter().take(max).map(|s| s.name.clone()).collect();
    if steps.len() > max {
        names.push(format!("{} more", steps.len() - max));
    }
    names.join(" + ")
}

fn hh(h: u8) -> String {
    format!("{:02}:00", h)
}

/// Builds the ranked list of workflows from the windows and the mined rules.
pub fn generate_workflows(
    windows: &[Window],
    rules: &[AssociationRule<Uuid>],
    metas: &HashMap<Uuid, AppMeta>,
    cfg: &WorkflowConfig,
) -> Vec<Workflow> {
    let cands = prune_nested(candidate_sets(rules, windows, cfg), cfg.subset_keep_ratio);
    let max_windows = cands.iter().map(|c| c.windows.len()).max().unwrap_or(1).max(1);
    let n_windows = windows.len().max(1);

    let mut out: Vec<Workflow> = Vec::new();
    for cand in &cands {
        let members: Vec<&Window> = cand.windows.iter().map(|i| &windows[*i]).collect();
        let ordered = order_steps(&cand.set, &members, cfg);
        let steps: Vec<WorkflowStep> = ordered
            .steps
            .iter()
            .map(|(a, d)| WorkflowStep {
                app_id: *a,
                name: name_of(metas, a),
                category: category_of(metas, a),
                delay_secs: *d,
            })
            .collect();

        let time_trigger = find_time_trigger(&members, cfg);
        let context_trigger = find_context_trigger(cand, rules, metas, cfg);

        let best_rule = cand
            .rules
            .iter()
            .map(|i| &rules[*i])
            .max_by(|a, b| {
                a.confidence
                    .partial_cmp(&b.confidence)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.lift.partial_cmp(&b.lift).unwrap_or(std::cmp::Ordering::Equal))
            })
            .expect("a candidate has at least one rule");

        let count = cand.windows.len();
        let support = count as f64 / n_windows as f64;
        let lift_part = (1.0 - 1.0 / best_rule.lift.max(1.0)).clamp(0.0, 1.0);
        let time_part = time_trigger.as_ref().map(|t| t.share).unwrap_or(0.0);
        let score = (0.40 * best_rule.confidence
            + 0.25 * lift_part
            + 0.20 * (count as f64 / max_windows as f64)
            + 0.10 * ordered.consistency
            + 0.05 * time_part)
            .clamp(0.0, 1.0);

        let mut reasons = vec![format!(
            "Used together in {} of {} working sessions ({}%)",
            count,
            n_windows,
            (support * 100.0).round() as u32
        )];
        if let Some(t) = &time_trigger {
            reasons.push(format!(
                "Usually starts between {} and {} ({}% of the time)",
                hh(t.start_hour),
                hh(t.end_hour),
                (t.share * 100.0).round() as u32
            ));
        }
        if let Some(c) = &context_trigger {
            reasons.push(format!(
                "When {} is open, the rest follow {}% of the time",
                c.when_open_names.join(" + "),
                (c.confidence * 100.0).round() as u32
            ));
        }
        if ordered.consistency >= 0.6 {
            reasons.push(format!(
                "Opened in this order in {}% of sessions",
                (ordered.consistency * 100.0).round() as u32
            ));
        }

        let suggested_mode = if context_trigger.is_some() {
            "context"
        } else if time_trigger.is_some() {
            "time"
        } else {
            "manual"
        };
        let category = dominant_category(&steps);
        let name = match &category {
            Some(c) => format!("{c} workspace"),
            None => join_names(&steps, 2),
        };

        out.push(Workflow {
            id: workflow_id(&cand.set),
            name,
            category,
            steps,
            time_trigger,
            context_trigger,
            suggested_mode: suggested_mode.into(),
            stats: WorkflowStats {
                windows: count,
                support,
                confidence: best_rule.confidence,
                lift: best_rule.lift,
                order_consistency: ordered.consistency,
                score,
            },
            reasons,
            auto_run: false,
        });
    }

    out.sort_by(|a, b| {
        b.stats
            .score
            .partial_cmp(&a.stats.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.id.cmp(&b.id))
    });
    out.truncate(cfg.max_workflows);

    // Two workflows can share a category: tell them apart by their apps.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for w in out.iter_mut() {
        let n = seen.entry(w.name.clone()).or_insert(0);
        *n += 1;
        if *n > 1 && w.category.is_some() {
            w.name = format!("{} ({})", w.name, join_names(&w.steps, 2));
        }
    }
    let mut taken: HashMap<String, usize> = HashMap::new();
    for w in out.iter_mut() {
        let n = taken.entry(w.name.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            w.name = format!("{} #{}", w.name, n);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Run time: should it start, and what is left to open?
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum DueReason {
    /// Its usual time of day, and none of its apps is open yet.
    Time,
    /// The apps that usually come first are open and the rest are missing.
    Context,
}

/// The steps that still need opening, in order. Apps that are already open are skipped.
pub fn plan_run<'a>(w: &'a Workflow, running: &BTreeSet<Uuid>) -> Vec<&'a WorkflowStep> {
    w.steps
        .iter()
        .filter(|s| !running.contains(&s.app_id))
        .collect()
}

/// Whether `w` should start on its own right now.
///   * never within `cfg.cooldown` of its last start;
///   * never when everything is already open;
///   * context trigger: every app of `when_open` is open;
///   * time trigger: it is the usual hour on a usual weekday and none of its apps is open
///     (if some are, the person has already started and the context trigger decides).
pub fn is_due(
    w: &Workflow,
    running: &BTreeSet<Uuid>,
    local_hour: usize,
    weekday: usize,
    now: DateTime<Utc>,
    last_run: Option<DateTime<Utc>>,
    cfg: &WorkflowConfig,
) -> Option<DueReason> {
    if let Some(t) = last_run {
        if now - t < cfg.cooldown {
            return None;
        }
    }
    let missing = plan_run(w, running).len();
    if missing == 0 {
        return None;
    }
    if let Some(c) = &w.context_trigger {
        if c.when_open.iter().all(|a| running.contains(a)) {
            return Some(DueReason::Context);
        }
    }
    if let Some(t) = &w.time_trigger {
        let day_ok = t.weekdays.is_empty() || t.weekdays.contains(&(weekday as u8));
        let none_open = w.steps.iter().all(|s| !running.contains(&s.app_id));
        if day_ok && none_open && hour_in_band(local_hour % 24, t.start_hour, t.end_hour) {
            return Some(DueReason::Time);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------
// The whole analysis
// ---------------------------------------------------------------------------------------

pub fn metas_from(
    apps: &HashMap<Uuid, AppInfo>,
    cats: &HashMap<Uuid, &'static str>,
) -> HashMap<Uuid, AppMeta> {
    apps.iter()
        .map(|(id, info)| {
            (
                *id,
                AppMeta {
                    name: info.application_name.clone(),
                    category: cats.get(id).copied().unwrap_or("Other").to_string(),
                },
            )
        })
        .collect()
}

/// Runs the whole chain on a copy of the data: sessions -> filter -> rules -> workflows.
/// Uses the same filter, window gap and mining settings as the insights job, so a workflow
/// can never contain an app that insights would not show.
pub fn build_report(
    rows: &[AppRow],
    apps: &HashMap<Uuid, AppInfo>,
    now: DateTime<Utc>,
    pipe: &PipelineConfig,
    cfg: &WorkflowConfig,
) -> WorkflowReport {
    let (clean, _) = filter_sessions(rows, apps, &pipe.filter);
    if clean.is_empty() {
        return WorkflowReport {
            status: "no_data".into(),
            message: "No usable sessions yet. Use your computer normally and check back later."
                .into(),
            computed_at: Some(now),
            windows_analysed: 0,
            workflows: Vec::new(),
        };
    }
    let txs = build_transactions(&clean, pipe.gap);
    if txs.len() < pipe.min_transactions {
        return WorkflowReport {
            status: "learning".into(),
            message: format!(
                "Still learning: {} of the {} working sessions needed to build workflows.",
                txs.len(),
                pipe.min_transactions
            ),
            computed_at: Some(now),
            windows_analysed: txs.len(),
            workflows: Vec::new(),
        };
    }
    let mined = mine_rules(&txs, pipe);
    let windows = build_windows(&clean, pipe.gap);
    let metas = metas_from(apps, &categorize_all(apps, rows));
    let workflows = generate_workflows(&windows, &mined.rules, &metas, cfg);
    let (status, message) = if workflows.is_empty() {
        (
            "none_found",
            "No app combination is regular enough to automate yet.".to_string(),
        )
    } else {
        ("ready", String::new())
    };
    WorkflowReport {
        status: status.into(),
        message,
        computed_at: Some(now),
        windows_analysed: windows.len(),
        workflows,
    }
}

// ---------------------------------------------------------------------------------------
// Shared state, settings and the hourly job
// ---------------------------------------------------------------------------------------

/// Saved to workflows.json next to the other app data.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkflowSettings {
    /// Ids of the workflows the person allowed to start on their own.
    #[serde(default)]
    pub auto_run: BTreeSet<String>,
}

impl WorkflowSettings {
    fn load() -> Self {
        std::fs::read_to_string(Path::new(PATH).join(SETTINGS_FILE))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let result = serde_json::to_string_pretty(self)
            .map_err(|e| e.to_string())
            .and_then(|s| {
                std::fs::write(Path::new(PATH).join(SETTINGS_FILE), s).map_err(|e| e.to_string())
            });
        if let Err(e) = result {
            log_error(&format!("could not save workflow settings: {e}"));
        }
    }
}

/// One app to open, with everything the runner needs (the path is looked up at run time
/// so it is never sent to the UI).
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchJob {
    pub app_name: String,
    pub path: Option<String>,
    pub delay_secs: u64,
}

/// Managed by Tauri. Cheap to clone: everything inside is shared.
#[derive(Clone)]
pub struct WorkflowState {
    report: Arc<Mutex<WorkflowReport>>,
    settings: Arc<Mutex<WorkflowSettings>>,
    last_run: Arc<Mutex<HashMap<String, DateTime<Utc>>>>,
    refresh: Arc<Mutex<Sender<()>>>,
    cfg: Arc<WorkflowConfig>,
}

impl WorkflowState {
    /// Starts the background job: build workflows now, then every hour or whenever
    /// `request_refresh` is called.
    pub fn start(db: Db) -> Self {
        let report = Arc::new(Mutex::new(WorkflowReport::computing()));
        let (tx, rx) = mpsc::channel::<()>();
        let job_report = Arc::clone(&report);
        let cfg = Arc::new(WorkflowConfig::default());
        let job_cfg = Arc::clone(&cfg);

        std::thread::spawn(move || {
            loop {
                // Copy the data and release the lock before doing any work.
                let (rows, apps) = {
                    let d = db.lock().unwrap_or_else(|e| e.into_inner());
                    (d.app_usage.clone(), d.apps.clone())
                };
                let result = catch_unwind(AssertUnwindSafe(|| {
                    build_report(&rows, &apps, Utc::now(), &PipelineConfig::default(), &job_cfg)
                }));
                match result {
                    Ok(r) => *job_report.lock().unwrap_or_else(|e| e.into_inner()) = r,
                    Err(_) => log_error("workflow generation panicked; keeping the previous result"),
                }

                match rx.recv_timeout(REFRESH_EVERY) {
                    Ok(()) => while rx.try_recv().is_ok() {},
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        Self {
            report,
            settings: Arc::new(Mutex::new(WorkflowSettings::load())),
            last_run: Arc::new(Mutex::new(HashMap::new())),
            refresh: Arc::new(Mutex::new(tx)),
            cfg,
        }
    }

    pub fn config(&self) -> &WorkflowConfig {
        &self.cfg
    }

    /// The latest result with each workflow's saved auto-run choice filled in.
    pub fn snapshot(&self) -> WorkflowReport {
        let mut r = self
            .report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let s = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        for w in r.workflows.iter_mut() {
            w.auto_run = s.auto_run.contains(&w.id);
        }
        r
    }

    pub fn request_refresh(&self) {
        if let Ok(tx) = self.refresh.lock() {
            let _ = tx.send(());
        }
    }

    /// Turns "start on its own" on or off for one workflow. Unknown ids are refused so the
    /// settings file never fills up with workflows that no longer exist.
    pub fn set_auto_run(&self, id: &str, enabled: bool) -> Result<(), String> {
        let known = self
            .report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workflows
            .iter()
            .any(|w| w.id == id);
        let mut s = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        if enabled && !known {
            return Err("Unknown workflow".into());
        }
        let changed = if enabled {
            s.auto_run.insert(id.to_string())
        } else {
            s.auto_run.remove(id)
        };
        if changed {
            s.save();
        }
        Ok(())
    }

    pub fn has_auto(&self) -> bool {
        !self
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .auto_run
            .is_empty()
    }

    /// The apps to open for workflow `id`, skipping the ones in `running`.
    /// `None` when there is no such workflow.
    pub fn plan(
        &self,
        id: &str,
        running: &BTreeSet<Uuid>,
        apps: &HashMap<Uuid, AppInfo>,
    ) -> Option<Vec<LaunchJob>> {
        let r = self.report.lock().unwrap_or_else(|e| e.into_inner());
        let w = r.workflows.iter().find(|w| w.id == id)?;
        Some(jobs_for(w, running, apps))
    }

    /// Workflows the person allowed to run on their own that are due right now.
    pub fn due_now(
        &self,
        running: &BTreeSet<Uuid>,
        local_hour: usize,
        weekday: usize,
        now: DateTime<Utc>,
        apps: &HashMap<Uuid, AppInfo>,
    ) -> Vec<(String, String, Vec<LaunchJob>)> {
        let auto = self
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .auto_run
            .clone();
        if auto.is_empty() {
            return Vec::new();
        }
        let last = self.last_run.lock().unwrap_or_else(|e| e.into_inner());
        let r = self.report.lock().unwrap_or_else(|e| e.into_inner());
        r.workflows
            .iter()
            .filter(|w| auto.contains(&w.id))
            .filter(|w| {
                is_due(
                    w,
                    running,
                    local_hour,
                    weekday,
                    now,
                    last.get(&w.id).copied(),
                    &self.cfg,
                )
                .is_some()
            })
            .map(|w| (w.id.clone(), w.name.clone(), jobs_for(w, running, apps)))
            .collect()
    }

    /// Remembers that `id` has just started, for the cooldown.
    pub fn mark_ran(&self, id: &str, now: DateTime<Utc>) {
        self.last_run
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), now);
    }
}

fn jobs_for(
    w: &Workflow,
    running: &BTreeSet<Uuid>,
    apps: &HashMap<Uuid, AppInfo>,
) -> Vec<LaunchJob> {
    plan_run(w, running)
        .into_iter()
        .map(|s| LaunchJob {
            app_name: s.name.clone(),
            path: apps.get(&s.app_id).and_then(|a| a.executable_path.clone()),
            delay_secs: s.delay_secs,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::pipeline::testkit::*;
    use chrono::{TimeZone, Utc};

    fn report_for(days: i64, seed: u64) -> (Habits, WorkflowReport) {
        let h = habits(days, seed);
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        let r = build_report(
            &h.rows,
            &h.apps,
            now,
            &PipelineConfig::default(),
            &WorkflowConfig::default(),
        );
        (h, r)
    }

    fn find<'a>(r: &'a WorkflowReport, ids: &[Uuid]) -> Option<&'a Workflow> {
        let mut want: Vec<Uuid> = ids.to_vec();
        want.sort();
        let id = workflow_id(&want);
        r.workflows.iter().find(|w| w.id == id)
    }

    #[test]
    fn empty_history_reports_no_data() {
        let r = build_report(
            &[],
            &HashMap::new(),
            Utc::now(),
            &PipelineConfig::default(),
            &WorkflowConfig::default(),
        );
        assert_eq!(r.status, "no_data");
        assert!(r.workflows.is_empty());
    }

    #[test]
    fn too_little_history_reports_learning() {
        let h = habits(3, 1);
        let r = build_report(
            &h.rows,
            &h.apps,
            Utc::now(),
            &PipelineConfig::default(),
            &WorkflowConfig::default(),
        );
        assert_eq!(r.status, "learning");
        assert!(r.workflows.is_empty());
    }

    #[test]
    fn finds_the_planted_morning_workflow_in_the_right_order() {
        let (h, r) = report_for(28, 7);
        assert_eq!(r.status, "ready");
        let w = find(&r, &[h.code, h.term, h.chrome]).expect("morning workflow");
        let order: Vec<Uuid> = w.steps.iter().map(|s| s.app_id).collect();
        assert_eq!(order, vec![h.code, h.term, h.chrome]);
        assert_eq!(w.steps[0].delay_secs, 0);
        assert!(w.steps[1..].iter().all(|s| (2..=15).contains(&s.delay_secs)));
        assert!(w.stats.order_consistency > 0.99);
        assert!(w.stats.confidence > 0.99 && w.stats.lift > 1.0);
    }

    #[test]
    fn learns_the_time_of_day_and_weekdays() {
        let (h, r) = report_for(28, 7);
        let w = find(&r, &[h.code, h.term, h.chrome]).unwrap();
        let t = w.time_trigger.as_ref().expect("time trigger");
        assert_eq!((t.start_hour, t.end_hour), (9, 10));
        assert_eq!(t.weekdays, vec![0, 1, 2, 3, 4]); // Monday to Friday
        assert!(t.share > 0.99 && t.concentration > 10.0);

        // The evening habit happens every day, so it has no weekday list.
        let e = find(&r, &[h.obsidian, h.spotify]).expect("evening workflow");
        let t = e.time_trigger.as_ref().expect("time trigger");
        assert_eq!((t.start_hour, t.end_hour), (20, 21));
        assert!(t.weekdays.is_empty());
    }

    #[test]
    fn context_trigger_comes_from_the_rules() {
        let (h, r) = report_for(28, 7);
        let w = find(&r, &[h.code, h.term, h.chrome]).unwrap();
        let c = w.context_trigger.as_ref().expect("context trigger");
        assert!(c.confidence > 0.99);
        assert_eq!(c.when_open.len(), 1); // shortest left side wins the tie
        assert!(w.steps.iter().any(|s| s.app_id == c.when_open[0]));
        assert_eq!(w.suggested_mode, "context");
    }

    #[test]
    fn unrelated_habits_are_never_merged() {
        let (h, r) = report_for(28, 7);
        for w in &r.workflows {
            let ids: Vec<Uuid> = w.steps.iter().map(|s| s.app_id).collect();
            assert!(!(ids.contains(&h.code) && ids.contains(&h.spotify)));
            assert!(!(ids.contains(&h.slack) && ids.contains(&h.obsidian)));
        }
    }

    #[test]
    fn nested_sets_are_pruned_and_ids_are_stable() {
        let (h, r) = report_for(28, 7);
        // Code+Terminal always appears inside Code+Terminal+Chrome, so only the big one stays.
        assert!(find(&r, &[h.code, h.term]).is_none());
        assert!(find(&r, &[h.code, h.chrome]).is_none());
        let (h2, r2) = report_for(28, 7);
        let a: Vec<&String> = r.workflows.iter().map(|w| &w.id).collect();
        // Fresh random app ids per run, but the same data gives the same shapes.
        assert_eq!(a.len(), r2.workflows.len());
        assert_eq!(workflow_id(&[h.code]), workflow_id(&[h.code]));
        assert_ne!(workflow_id(&[h.code]), workflow_id(&[h2.code]));
    }

    #[test]
    fn ranking_names_and_caps() {
        let (_, r) = report_for(28, 7);
        assert!(r.workflows.len() <= WorkflowConfig::default().max_workflows);
        for pair in r.workflows.windows(2) {
            assert!(pair[0].stats.score >= pair[1].stats.score);
        }
        let mut names: Vec<&String> = r.workflows.iter().map(|w| &w.name).collect();
        let before = names.len();
        names.sort();
        names.dedup();
        assert_eq!(before, names.len(), "names are unique");
        for w in &r.workflows {
            assert!((0.0..=1.0).contains(&w.stats.score));
            assert!(!w.reasons.is_empty());
        }
    }

    #[test]
    fn plan_skips_apps_that_are_already_open() {
        let (h, r) = report_for(28, 7);
        let w = find(&r, &[h.code, h.term, h.chrome]).unwrap();
        let all = plan_run(w, &BTreeSet::new());
        assert_eq!(all.len(), 3);
        let some = plan_run(w, &set(&[h.code]));
        assert_eq!(
            some.iter().map(|s| s.app_id).collect::<Vec<_>>(),
            vec![h.term, h.chrome]
        );
        assert!(plan_run(w, &set(&[h.code, h.term, h.chrome])).is_empty());
    }

    #[test]
    fn due_rules_time_context_cooldown() {
        let (h, r) = report_for(28, 7);
        let w = find(&r, &[h.code, h.term, h.chrome]).unwrap();
        let cfg = WorkflowConfig::default();
        let now = Utc.with_ymd_and_hms(2026, 12, 21, 9, 5, 0).unwrap(); // a Monday
        let none = BTreeSet::new();
        let trigger_app = w.context_trigger.as_ref().unwrap().when_open[0];
        let started = set(&[trigger_app]);

        // 09:05 on a Monday with nothing open: the time trigger fires.
        assert_eq!(is_due(w, &none, 9, 0, now, None, &cfg), Some(DueReason::Time));
        // Same time on a Sunday: no.
        assert_eq!(is_due(w, &none, 9, 6, now, None, &cfg), None);
        // Wrong hour: no.
        assert_eq!(is_due(w, &none, 15, 0, now, None, &cfg), None);
        // The leading app is open (any hour): the context trigger fires.
        assert_eq!(
            is_due(w, &started, 15, 6, now, None, &cfg),
            Some(DueReason::Context)
        );
        // Everything open: nothing to do.
        assert_eq!(
            is_due(w, &set(&[h.code, h.term, h.chrome]), 9, 0, now, None, &cfg),
            None
        );
        // Just ran: cooldown holds it back, and releases after two hours.
        let recent = now - Duration::minutes(30);
        assert_eq!(is_due(w, &none, 9, 0, now, Some(recent), &cfg), None);
        let old = now - Duration::hours(3);
        assert_eq!(
            is_due(w, &none, 9, 0, now, Some(old), &cfg),
            Some(DueReason::Time)
        );
    }

    #[test]
    fn time_band_can_wrap_midnight() {
        assert!(hour_in_band(23, 23, 1));
        assert!(hour_in_band(0, 23, 1));
        assert!(!hour_in_band(1, 23, 1));
        assert!(hour_in_band(9, 9, 10) && !hour_in_band(10, 9, 10));
    }

    #[test]
    fn scattered_start_times_give_no_time_trigger() {
        let mut windows = Vec::new();
        let t0 = Utc.with_ymd_and_hms(2026, 11, 2, 0, 0, 0).unwrap();
        for i in 0..24 {
            let mut first_open = BTreeMap::new();
            first_open.insert(Uuid::nil(), t0 + Duration::hours(i));
            windows.push(Window {
                tz_offset_min: 0,
                first_open,
            });
        }
        let refs: Vec<&Window> = windows.iter().collect();
        assert!(find_time_trigger(&refs, &WorkflowConfig::default()).is_none());
    }

    #[test]
    fn habit_in_local_time_not_utc() {
        // 09:00 India time (UTC+5:30) is 03:30 UTC: the band must be reported as 9, not 3.
        let mut windows = Vec::new();
        let t0 = Utc.with_ymd_and_hms(2026, 11, 2, 3, 30, 0).unwrap();
        for i in 0..8 {
            let mut first_open = BTreeMap::new();
            first_open.insert(Uuid::nil(), t0 + Duration::days(i));
            windows.push(Window {
                tz_offset_min: 330,
                first_open,
            });
        }
        let refs: Vec<&Window> = windows.iter().collect();
        let t = find_time_trigger(&refs, &WorkflowConfig::default()).expect("trigger");
        assert_eq!(t.start_hour, 9);
    }

    #[test]
    fn sensitive_apps_never_reach_a_workflow() {
        let mut h = habits(28, 7);
        // Mark every Slack session as redacted, as the monitor does for messaging apps.
        for row in h.rows.iter_mut().filter(|r| r.app_id == h.slack) {
            row.redacted = true;
        }
        let r = build_report(
            &h.rows,
            &h.apps,
            Utc::now(),
            &PipelineConfig::default(),
            &WorkflowConfig::default(),
        );
        assert!(r.workflows.iter().all(|w| w.steps.iter().all(|s| s.app_id != h.slack)));
    }

    #[test]
    fn launch_jobs_carry_paths_from_the_app_list() {
        let (h, r) = report_for(28, 7);
        let w = find(&r, &[h.code, h.term, h.chrome]).unwrap();
        let mut apps = h.apps.clone();
        apps.get_mut(&h.term).unwrap().executable_path = Some("C:\\wt.exe".into());
        let jobs = jobs_for(w, &set(&[h.code]), &apps);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].path.as_deref(), Some("C:\\wt.exe"));
        assert_eq!(jobs[1].path, None); // no saved path: the runner reports it, never guesses
    }
}
