// insights.rs
//
// Ties the AI modules together and hands the result to the dashboard.
//
//   every hour (and on request), on a background thread:
//     sessions -> filter -> windows -> FP-Growth -> rules          (filtering/transactions/mining/rules)
//     sessions -> app categories                                   (nlp)
//     sessions -> persona                                          (persona)
//     windows + rules + hourly habits -> recommender, weights tuned on the user's history
//     held-out test of all of the above                            (evaluation)
//   and the finished result is cached, so the Tauri commands only copy a small struct.
//
// The app database is locked only long enough to copy the rows; all the work happens on the
// copy, so tracking is never blocked by mining.
//
// Privacy: rules, groups and recommendations are built from sessions that passed
// filtering.rs, which drops every session of a redacted (sensitive) app. The persona
// reports categories and hours only. Window titles never leave this process, and only
// non-redacted titles are used at all (to categorise unfamiliar apps, see nlp.rs).
//
// The Tauri commands that expose this live in lib.rs.

#![allow(dead_code)]

use crate::analytics::filtering::{FilterConfig, FilterStats, filter_sessions};
use crate::analytics::pipeline::{PipelineConfig, mine_rules};
use crate::analytics::rules::RuleStats;
use crate::analytics::transactions::build_transactions;
use crate::intelligence::evaluation::{EvalConfig, EvaluationReport, evaluate, tune_weights};
use crate::intelligence::nlp::categorize_all;
use crate::intelligence::persona::{Persona, build_persona};
use crate::intelligence::recommender::{Recommendation, Recommender, Weights};
use crate::storage::database::{AppDatabase, AppInfo, AppRow, log_error};
use crate::storage::policy::is_title_redacted;
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;

const REFRESH_EVERY: Duration = Duration::from_secs(3600);
const MAX_GROUPS: usize = 5;
const MAX_GROUP_SIZE: usize = 4;
const MAX_CONTEXT_ROWS: usize = 2000;

// ---------------------------------------------------------------------------------------
// What the dashboard receives
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AppView {
    pub app_id: Uuid,
    pub name: String,
    pub category: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RuleView {
    pub antecedent: Vec<AppView>,
    pub consequent: Vec<AppView>,
    pub support: f64,
    pub confidence: f64,
    pub lift: f64,
    pub rule_count: usize,
    pub antecedent_count: usize,
}

/// A set of apps that are used together, suggested as a workspace.
#[derive(Debug, Clone, Serialize)]
pub struct GroupView {
    pub apps: Vec<AppView>,
    /// Strongest rule inside the group.
    pub confidence: f64,
    pub lift: f64,
    /// Working windows in which the whole group appeared.
    pub count: usize,
    pub support: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DataSummary {
    pub sessions_total: usize,
    pub sessions_kept: usize,
    pub transactions: usize,
    /// Windows an app group needed to appear in to count as frequent.
    pub min_count: usize,
    pub frequent_itemsets: usize,
    pub filter: FilterStats,
    pub rule_stats: RuleStats,
}

#[derive(Debug, Clone, Serialize)]
pub struct Insights {
    /// "computing" (first run not finished), "no_data", "learning" (too little data for
    /// rules) or "ready".
    pub status: String,
    pub message: String,
    pub computed_at: Option<DateTime<Utc>>,
    pub summary: DataSummary,
    pub rules: Vec<RuleView>,
    pub groups: Vec<GroupView>,
    pub persona: Option<Persona>,
    pub evaluation: EvaluationReport,
    pub weights: Weights,
    pub weights_tuned: bool,
}

impl Insights {
    fn computing() -> Self {
        Self {
            status: "computing".into(),
            message: "Analysing your history for the first time.".into(),
            computed_at: None,
            summary: DataSummary::default(),
            rules: Vec::new(),
            groups: Vec::new(),
            persona: None,
            evaluation: EvaluationReport {
                status: "not_enough_data".into(),
                message: String::new(),
                k: EvalConfig::default().k,
                n_train_transactions: 0,
                n_test_transactions: 0,
                n_cases: 0,
                n_skipped_unseen: 0,
                models: Vec::new(),
                rule_check: None,
                weights: Weights::default(),
                weights_tuned: false,
            },
            weights: Weights::default(),
            weights_tuned: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecommendationView {
    pub app: AppView,
    pub score: f64,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recommendations {
    pub ready: bool,
    pub hour: u8,
    /// Apps taken to be in use right now.
    pub context: Vec<AppView>,
    pub items: Vec<RecommendationView>,
}

// ---------------------------------------------------------------------------------------
// The computation
// ---------------------------------------------------------------------------------------

pub struct ModelCache {
    pub insights: Insights,
    recommender: Option<Recommender>,
    names: HashMap<Uuid, AppView>,
}

impl Default for ModelCache {
    fn default() -> Self {
        Self {
            insights: Insights::computing(),
            recommender: None,
            names: HashMap::new(),
        }
    }
}

fn app_views(
    apps: &HashMap<Uuid, AppInfo>,
    cats: &HashMap<Uuid, &'static str>,
) -> HashMap<Uuid, AppView> {
    apps.iter()
        .map(|(id, info)| {
            (
                *id,
                AppView {
                    app_id: *id,
                    name: info.application_name.clone(),
                    category: cats.get(id).copied().unwrap_or("Other").to_string(),
                },
            )
        })
        .collect()
}

fn view_of(names: &HashMap<Uuid, AppView>, id: &Uuid) -> AppView {
    names.get(id).cloned().unwrap_or_else(|| AppView {
        app_id: *id,
        name: "Unknown app".into(),
        category: "Other".into(),
    })
}

/// Runs the whole analysis on a copy of the data.
pub fn compute(rows: &[AppRow], apps: &HashMap<Uuid, AppInfo>, now: DateTime<Utc>) -> ModelCache {
    let cfg = PipelineConfig::default();
    let ec = EvalConfig::default();

    let (clean, filter_stats) = filter_sessions(rows, apps, &cfg.filter);
    let cats = categorize_all(apps, rows);
    let names = app_views(apps, &cats);
    let txs = build_transactions(&clean, cfg.gap);
    let mined = mine_rules(&txs, &cfg);

    // The persona may count time in sensitive apps (it only reports categories and hours),
    // so it uses the noise filter but keeps redacted sessions.
    let persona_cfg = FilterConfig {
        exclude_redacted: false,
        ..cfg.filter.clone()
    };
    let (persona_rows, _) = filter_sessions(rows, apps, &persona_cfg);
    let persona = build_persona(&persona_rows, &cats);

    let tune = tune_weights(&clean, &cfg, &ec);
    let recommender = if txs.is_empty() {
        None
    } else {
        Some(Recommender::fit(
            &clean,
            &txs,
            mined.rules.clone(),
            tune.weights,
        ))
    };
    let evaluation = evaluate(rows, apps, &cfg, &ec);

    let rules: Vec<RuleView> = mined
        .rules
        .iter()
        .map(|r| RuleView {
            antecedent: r.antecedent.iter().map(|i| view_of(&names, i)).collect(),
            consequent: r.consequent.iter().map(|i| view_of(&names, i)).collect(),
            support: r.support,
            confidence: r.confidence,
            lift: r.lift,
            rule_count: r.rule_count,
            antecedent_count: r.antecedent_count,
        })
        .collect();

    let groups = suggest_groups(&mined.rules, &names);

    let (status, message) = if clean.is_empty() {
        (
            "no_data",
            "No usable sessions yet. Use your computer normally and check back later.".to_string(),
        )
    } else if txs.len() < cfg.min_transactions {
        (
            "learning",
            format!(
                "Still learning: {} of the {} working sessions needed to find app combinations.",
                txs.len(),
                cfg.min_transactions
            ),
        )
    } else {
        ("ready", String::new())
    };

    let insights = Insights {
        status: status.into(),
        message,
        computed_at: Some(now),
        summary: DataSummary {
            sessions_total: rows.len(),
            sessions_kept: clean.len(),
            transactions: txs.len(),
            min_count: mined.min_count,
            frequent_itemsets: mined.n_itemsets,
            filter: filter_stats,
            rule_stats: mined.rule_stats.clone(),
        },
        rules,
        groups,
        persona,
        evaluation,
        weights: tune.weights,
        weights_tuned: tune.tuned,
    };
    ModelCache {
        insights,
        recommender,
        names,
    }
}

/// A subset is dropped when a larger group appeared in at least this share of its windows:
/// "Figma + Zoom" adds nothing next to "Slack + Figma + Zoom" if they nearly always occur
/// together, but a pair with its own independent history is kept.
const SUBSET_KEEP_RATIO: f64 = 0.75;

/// Suggested workspaces: the app sets of the strongest rules, each listed once, keeping only
/// the largest of any nested family (see SUBSET_KEEP_RATIO). Order follows rule strength.
fn suggest_groups(
    rules: &[crate::analytics::rules::AssociationRule<Uuid>],
    names: &HashMap<Uuid, AppView>,
) -> Vec<GroupView> {
    struct Cand {
        set: Vec<Uuid>,
        confidence: f64,
        lift: f64,
        count: usize,
        support: f64,
    }
    let mut seen: HashSet<Vec<Uuid>> = HashSet::new();
    let mut cands: Vec<Cand> = Vec::new();
    for r in rules {
        let mut set: Vec<Uuid> = r
            .antecedent
            .iter()
            .chain(r.consequent.iter())
            .copied()
            .collect();
        set.sort();
        set.dedup();
        if set.len() < 2 || set.len() > MAX_GROUP_SIZE || !seen.insert(set.clone()) {
            continue;
        }
        cands.push(Cand {
            set,
            confidence: r.confidence,
            lift: r.lift,
            count: r.rule_count,
            support: r.support,
        });
    }
    let covered = |small: &Cand| {
        cands.iter().any(|big| {
            big.set.len() > small.set.len()
                && small.set.iter().all(|i| big.set.contains(i))
                && big.count as f64 >= SUBSET_KEEP_RATIO * small.count as f64
        })
    };
    cands
        .iter()
        .filter(|c| !covered(c))
        .take(MAX_GROUPS)
        .map(|c| GroupView {
            apps: c.set.iter().map(|i| view_of(names, i)).collect(),
            confidence: c.confidence,
            lift: c.lift,
            count: c.count,
            support: c.support,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// "What is open right now?"
// ---------------------------------------------------------------------------------------

/// The apps in the current working window: every session in the unbroken chain that ends at
/// the present (no quiet gap longer than `cfg.gap`), plus the app in focus right now, after
/// the same cleaning as the training data (noise apps, flicker and redacted apps removed).
pub fn current_context(
    d: &AppDatabase,
    cfg: &PipelineConfig,
    now: DateTime<Utc>,
) -> BTreeSet<Uuid> {
    let mut frontier = d.current.as_ref().map(|c| c.started_at).unwrap_or(now);
    let mut recent: Vec<AppRow> = Vec::new();
    for r in d.app_usage.iter().rev() {
        if recent.len() >= MAX_CONTEXT_ROWS || r.ended_at + cfg.gap < frontier {
            break;
        }
        if r.started_at < frontier {
            frontier = r.started_at;
        }
        recent.push(r.clone());
    }
    if let Some(c) = &d.current {
        let secs = (now - c.started_at).num_seconds().max(0) as u64;
        recent.push(AppRow {
            id: Uuid::nil(),
            device_id: Uuid::nil(),
            app_id: c.app_id,
            window_title: None,
            started_at: c.started_at,
            ended_at: now,
            duration_secs: secs,
            active_secs: c.active_secs.min(secs),
            tz_offset_min: 0,
            redacted: d
                .apps
                .get(&c.app_id)
                .map(|a| is_title_redacted(&a.executable_name))
                .unwrap_or(false),
        });
    }
    let (kept, _) = filter_sessions(&recent, &d.apps, &cfg.filter);
    kept.into_iter().map(|r| r.app_id).collect()
}

/// Convenience for the Tauri command: context at this moment with default settings.
pub fn current_context_now(d: &AppDatabase) -> BTreeSet<Uuid> {
    current_context(d, &PipelineConfig::default(), Utc::now())
}

fn reasons_for(rec: &Recommendation, hour: usize, names: &HashMap<Uuid, AppView>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(r) = &rec.rule {
        let with: Vec<String> = r
            .antecedent
            .iter()
            .map(|i| view_of(names, i).name)
            .collect();
        out.push(format!(
            "Opened in {}% of the work sessions that include {} ({:.1}x more often than chance)",
            (r.confidence * 100.0).round() as u32,
            with.join(" + "),
            r.lift
        ));
    }
    if rec.time_score >= 0.5 {
        out.push(format!("Usually active around {:02}:00", hour % 24));
    }
    if out.is_empty() && rec.popularity_score >= 0.5 {
        out.push("One of your most-used apps".to_string());
    }
    if out.is_empty() {
        out.push("Matches your overall habits".to_string());
    }
    out
}

// ---------------------------------------------------------------------------------------
// Shared state and the hourly job
// ---------------------------------------------------------------------------------------

/// Managed by Tauri. Holds the latest result and a way to ask for a fresh one.
pub struct InsightsState {
    cache: Arc<Mutex<ModelCache>>,
    refresh: Mutex<Sender<()>>,
}

impl InsightsState {
    /// Starts the background job: analyse now, then again every hour or whenever
    /// `request_refresh` is called, whichever comes first.
    pub fn start(db: Db) -> Self {
        let cache = Arc::new(Mutex::new(ModelCache::default()));
        let (tx, rx) = mpsc::channel::<()>();
        let job_cache = Arc::clone(&cache);

        std::thread::spawn(move || {
            loop {
                // Copy the data and release the lock before doing any work.
                let (rows, apps) = {
                    let d = db.lock().unwrap_or_else(|e| e.into_inner());
                    (d.app_usage.clone(), d.apps.clone())
                };
                match catch_unwind(AssertUnwindSafe(|| compute(&rows, &apps, Utc::now()))) {
                    Ok(model) => {
                        let mut c = job_cache.lock().unwrap_or_else(|e| e.into_inner());
                        *c = model;
                    }
                    Err(_) => log_error("insights analysis panicked; keeping the previous result"),
                }

                match rx.recv_timeout(REFRESH_EVERY) {
                    Ok(()) => while rx.try_recv().is_ok() {}, // merge queued requests into one run
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        Self {
            cache,
            refresh: Mutex::new(tx),
        }
    }

    pub fn snapshot(&self) -> Insights {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insights
            .clone()
    }

    pub fn request_refresh(&self) {
        if let Ok(tx) = self.refresh.lock() {
            let _ = tx.send(());
        }
    }

    pub fn recommend(&self, context: BTreeSet<Uuid>, hour: usize, k: usize) -> Recommendations {
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        recommend_from(&c, context, hour, k)
    }
}

pub fn recommend_from(
    c: &ModelCache,
    context: BTreeSet<Uuid>,
    hour: usize,
    k: usize,
) -> Recommendations {
    let hour = hour % 24;
    let context_views: Vec<AppView> = context
        .iter()
        .filter(|i| c.names.contains_key(i))
        .map(|i| view_of(&c.names, i))
        .collect();
    let Some(rec) = &c.recommender else {
        return Recommendations {
            ready: false,
            hour: hour as u8,
            context: context_views,
            items: Vec::new(),
        };
    };
    let items = rec
        .recommend(&context, hour, k)
        .iter()
        .map(|r| RecommendationView {
            app: view_of(&c.names, &r.app_id),
            score: r.score,
            reasons: reasons_for(r, hour, &c.names),
        })
        .collect();
    Recommendations {
        ready: true,
        hour: hour as u8,
        context: context_views,
        items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::pipeline::testkit::*;
    use crate::storage::database::Session;
    use chrono::{Duration as Dur, TimeZone};

    fn model(days: i64) -> (Habits, ModelCache) {
        let h = habits(days, 5);
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        let m = compute(&h.rows, &h.apps, now);
        (h, m)
    }

    #[test]
    fn empty_database_reports_no_data() {
        let m = compute(&[], &HashMap::new(), Utc::now());
        assert_eq!(m.insights.status, "no_data");
        assert!(m.insights.rules.is_empty() && m.insights.persona.is_none());
        assert!(m.recommender.is_none());
        let r = recommend_from(&m, BTreeSet::new(), 9, 5);
        assert!(!r.ready && r.items.is_empty());
    }

    #[test]
    fn short_history_is_learning_and_has_no_rules() {
        let (_, m) = model(3);
        assert_eq!(m.insights.status, "learning");
        assert!(m.insights.rules.is_empty());
        assert!(m.insights.message.contains("Still learning"));
        assert!(m.insights.persona.is_some()); // a persona needs far less data than rules
    }

    #[test]
    fn full_pipeline_on_planted_habits() {
        let (h, m) = model(60);
        let i = &m.insights;
        assert_eq!(i.status, "ready");
        assert!(i.summary.sessions_kept > 0 && i.summary.transactions >= 10);
        assert!(i.summary.filter.total == i.summary.sessions_total);
        assert!(!i.rules.is_empty());
        // names and categories are resolved
        let r = i
            .rules
            .iter()
            .find(|r| {
                r.antecedent.len() == 1
                    && r.consequent.len() == 1
                    && r.antecedent[0].app_id == h.code
                    && r.consequent[0].app_id == h.term
            })
            .expect("code -> terminal");
        assert_eq!(r.antecedent[0].name, "Visual Studio Code");
        assert_eq!(r.antecedent[0].category, "Engineering");
        assert!((r.confidence - 1.0).abs() < 1e-9);
        // a suggested workspace holds the morning trio
        let trio: HashSet<Uuid> = [h.code, h.term, h.chrome].into();
        assert!(
            i.groups
                .iter()
                .any(|g| g.apps.iter().map(|a| a.app_id).collect::<HashSet<_>>() == trio)
        );
        assert!(i.groups.len() <= MAX_GROUPS);
        assert!(
            i.groups
                .iter()
                .all(|g| g.apps.len() >= 2 && g.apps.len() <= MAX_GROUP_SIZE)
        );
        // persona, evaluation, tuned weights
        assert!(i.persona.is_some());
        assert_eq!(i.evaluation.status, "ready");
        assert!(i.weights_tuned);
        assert!(i.computed_at.is_some());
    }

    #[test]
    fn nested_groups_collapse_to_the_largest() {
        let (a, b, c, d) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let names: HashMap<Uuid, AppView> = [a, b, c, d]
            .iter()
            .map(|i| {
                (
                    *i,
                    AppView {
                        app_id: *i,
                        name: i.to_string(),
                        category: "Other".into(),
                    },
                )
            })
            .collect();
        let rule = |ante: &[Uuid], cons: &[Uuid], count: usize, lift: f64| {
            crate::analytics::rules::AssociationRule {
                antecedent: ante.to_vec(),
                consequent: cons.to_vec(),
                support: 0.1,
                confidence: 1.0,
                lift,
                rule_count: count,
                antecedent_count: count,
                consequent_count: count,
                n_transactions: 100,
            }
        };
        let rules = vec![
            rule(&[a], &[b], 20, 5.0),    // {a,b} in 20 windows
            rule(&[a, b], &[c], 18, 4.0), // {a,b,c} in 18 windows: 18 >= 0.75 * 20, so {a,b} is absorbed
            rule(&[c], &[d], 10, 3.0),    // {c,d} in 10 windows, never in a bigger group: kept
        ];
        let g = suggest_groups(&rules, &names);
        let sizes: Vec<usize> = g.iter().map(|x| x.apps.len()).collect();
        assert_eq!(sizes, vec![3, 2]);
        // a smaller pair with much more history than the trio is kept next to it
        let rules2 = vec![rule(&[a], &[b], 40, 5.0), rule(&[a, b], &[c], 10, 4.0)];
        assert_eq!(suggest_groups(&rules2, &names).len(), 2);
    }

    #[test]
    fn recommendations_come_with_reasons() {
        let (h, m) = model(60);
        let r = recommend_from(&m, set(&[h.code]), 9, 3);
        assert!(r.ready);
        assert_eq!(r.hour, 9);
        assert_eq!(r.context.len(), 1);
        assert_eq!(r.context[0].name, "Visual Studio Code");
        let ids: Vec<Uuid> = r.items.iter().map(|x| x.app.app_id).collect();
        assert!(ids.contains(&h.term) && ids.contains(&h.chrome), "{ids:?}");
        assert!(r.items.iter().all(|x| !x.reasons.is_empty()));
        assert!(r.items[0].reasons[0].contains("Visual Studio Code"));
        // asking for hour 33 wraps instead of panicking
        assert_eq!(recommend_from(&m, BTreeSet::new(), 33, 3).hour, 9);
    }

    #[test]
    fn sensitive_apps_never_appear_anywhere() {
        let mut h = habits(60, 5);
        let secret = app("Signal", "signal.exe");
        let mut extra = Vec::new();
        for r in h.rows.iter().filter(|r| r.app_id == h.code) {
            let mut x = row(secret.app_id, r.started_at + Dur::seconds(5), 120, 0);
            x.redacted = true;
            x.window_title = Some("Redacted".into());
            extra.push(x);
        }
        h.rows.extend(extra);
        h.apps.insert(secret.app_id, secret);
        let m = compute(&h.rows, &h.apps, Utc::now());
        let i = &m.insights;
        let mentions = |s: &str| s.contains("Signal");
        assert!(i.rules.iter().all(|r| {
            r.antecedent
                .iter()
                .chain(&r.consequent)
                .all(|a| !mentions(&a.name))
        }));
        assert!(
            i.groups
                .iter()
                .all(|g| g.apps.iter().all(|a| !mentions(&a.name)))
        );
        let rec = recommend_from(&m, set(&[h.code]), 9, 20);
        assert!(rec.items.iter().all(|x| !mentions(&x.app.name)));
        // but its time still counts towards the persona's category totals, unnamed
        assert!(!format!("{:?}", i.persona).contains("Signal"));
    }

    #[test]
    fn current_context_follows_the_chain_and_the_open_app() {
        let h = habits(2, 5);
        let mut d = AppDatabase::default();
        d.apps = h.apps.clone();
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();
        let cfg = PipelineConfig::default();
        let at = |mins: i64| now - Dur::minutes(mins);

        // old session (3 hours ago), then a connected chain: terminal 25-15 min ago, chrome 14-10
        d.app_usage.push(row(h.slack, at(180), 600, 0));
        d.app_usage.push(row(h.term, at(25), 600, 0));
        d.app_usage.push(row(h.chrome, at(14), 240, 0));
        // code has been in focus for the last 9 minutes
        d.current = Some(Session {
            app_id: h.code,
            title: None,
            started_at: at(9),
            last_tick: now,
            active_secs: 300,
        });

        let ctx = current_context(&d, &cfg, now);
        assert_eq!(ctx, set(&[h.term, h.chrome, h.code])); // slack is out of the window
        // with nothing open and nothing recent, the context is empty
        d.current = None;
        assert!(current_context(&d, &cfg, now + Dur::hours(2)).is_empty());
    }

    #[test]
    fn current_context_drops_redacted_and_flicker() {
        let h = habits(2, 5);
        let mut d = AppDatabase::default();
        d.apps = h.apps.clone();
        let secret = app("Signal", "signal.exe");
        d.apps.insert(secret.app_id, secret.clone());
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();
        d.app_usage
            .push(row(h.term, now - Dur::minutes(20), 600, 0));
        // 3-second flicker of chrome
        d.app_usage.push(row(h.chrome, now - Dur::minutes(8), 3, 0));
        // currently in Signal
        d.current = Some(Session {
            app_id: secret.app_id,
            title: None,
            started_at: now - Dur::minutes(5),
            last_tick: now,
            active_secs: 200,
        });
        let ctx = current_context(&d, &PipelineConfig::default(), now);
        assert_eq!(ctx, set(&[h.term]));
    }

    #[test]
    fn background_job_publishes_a_result() {
        let h = habits(40, 5);
        let mut d = AppDatabase::default();
        d.apps = h.apps.clone();
        d.app_usage = h.rows.clone();
        let db: Db = Arc::new(Mutex::new(d));
        let state = InsightsState::start(Arc::clone(&db));
        let mut got = None;
        for _ in 0..100 {
            let s = state.snapshot();
            if s.status != "computing" {
                got = Some(s);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let s = got.expect("job finished");
        assert_eq!(s.status, "ready");
        // a refresh request recomputes without hanging
        state.request_refresh();
        state.request_refresh();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(state.snapshot().status, "ready");
        let r = state.recommend(set(&[h.code]), 9, 3);
        assert!(r.ready && !r.items.is_empty());
    }
}
