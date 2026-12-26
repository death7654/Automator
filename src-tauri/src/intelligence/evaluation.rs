// evaluation.rs
//
// Answers "is the recommender actually any good on MY history?" with a held-out test, and
// also tunes the recommender's weights (the learning step).
//
// Protocol (no peeking at the future):
//   1. Clean the sessions with filtering.rs and group them into working windows.
//   2. Sort the windows by time. The earliest 70% are the training set, the latest 30% the
//      test set. Everything the model learns (rules, hourly habits, popularity, weights)
//      comes from sessions that started before the first test window.
//   3. Leave-one-out on the test windows: for a window containing apps {A, B, C}, hide each
//      app in turn, show the model the rest as "currently open", and ask for its top picks.
//      It scores a hit when the hidden app is among them. (Windows store sets of apps, not
//      their order, so this measures "which app completes the group", not "which app comes
//      next".)
//   4. The same cases are scored for simple baselines, so the number means something:
//        Most popular apps   always suggests the apps used in most windows
//        Time of day only    suggests what is usually used at that hour
//        Mined rules only    uses only the association rules
//        Rules + time + popularity   the real model, with tuned weights
//   5. Separately, each mined rule is checked on the test windows: of the windows where its
//      left side occurred, how often did its right side occur too, compared with the
//      confidence it had in training?
//
// Weight tuning (`tune_weights`): a small grid search over the three weights, chosen by
// hit-rate on a time-ordered validation slice of the data it is given. If there are too few
// validation cases the defaults are kept and the report says the weights were not tuned.
//
// Apps never seen in training are skipped as targets (no model could suggest them) and
// the number skipped is reported. Read-only and self-contained.

#![allow(dead_code)]

use crate::analytics::filtering::filter_sessions;
use crate::analytics::pipeline::{MinedRules, PipelineConfig, mine_rules};
use crate::analytics::timeslots::local_hour;
use crate::analytics::transactions::{Transaction, build_transactions};
use crate::intelligence::recommender::{Recommender, Weights};
use crate::storage::database::{AppInfo, AppRow};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct EvalConfig {
    /// Fraction of windows (oldest first) used for training.
    pub train_fraction: f64,
    /// Recommendation list length that "hit@k" refers to.
    pub k: usize,
    /// Fewer training windows than this and no honest evaluation is possible.
    pub min_train_transactions: usize,
    /// Fewer held-out cases than this and the numbers are too noisy to show.
    pub min_cases: usize,
    /// A rule is only judged on the test set if its left side occurred this often there.
    pub min_rule_applicable: usize,
}

impl Default for EvalConfig {
    fn default() -> Self {
        Self {
            train_fraction: 0.7,
            k: 3,
            min_train_transactions: 20,
            min_cases: 15,
            min_rule_applicable: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelScore {
    pub name: String,
    /// Share of cases where the hidden app was the top suggestion (0 to 1).
    pub hit_at_1: f64,
    /// Share of cases where it was among the top `k` suggestions.
    pub hit_at_k: f64,
    /// Mean reciprocal rank: 1 for rank 1, 0.5 for rank 2, ..., 0 if not suggested at all.
    pub mrr: f64,
    /// Share of cases where the model had anything to suggest.
    pub answered_share: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RuleCheck {
    pub rules_checked: usize,
    pub avg_train_confidence: f64,
    pub avg_heldout_confidence: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EvaluationReport {
    /// "ready" or "not_enough_data".
    pub status: String,
    /// Human-readable explanation, filled in when status is not "ready".
    pub message: String,
    pub k: usize,
    pub n_train_transactions: usize,
    pub n_test_transactions: usize,
    pub n_cases: usize,
    pub n_skipped_unseen: usize,
    pub models: Vec<ModelScore>,
    pub rule_check: Option<RuleCheck>,
    pub weights: Weights,
    pub weights_tuned: bool,
}

impl EvaluationReport {
    fn not_enough(message: String, k: usize, n_train: usize, n_test: usize) -> Self {
        Self {
            status: "not_enough_data".into(),
            message,
            k,
            n_train_transactions: n_train,
            n_test_transactions: n_test,
            n_cases: 0,
            n_skipped_unseen: 0,
            models: Vec::new(),
            rule_check: None,
            weights: Weights::default(),
            weights_tuned: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuneInfo {
    pub weights: Weights,
    pub tuned: bool,
    pub validation_cases: usize,
}

struct Case {
    context: BTreeSet<Uuid>,
    target: Uuid,
    hour: usize,
}

/// Timezone of the most recent session, used to put window start times on the local clock.
fn local_tz(rows: &[AppRow]) -> i16 {
    rows.iter()
        .max_by_key(|r| r.started_at)
        .map(|r| r.tz_offset_min)
        .unwrap_or(0)
}

fn sorted_by_start(mut txs: Vec<Transaction>) -> Vec<Transaction> {
    txs.sort_by(|a, b| {
        a.started_at
            .cmp(&b.started_at)
            .then_with(|| a.device_id.cmp(&b.device_id))
    });
    txs
}

/// (train, test) split by time. The first `fraction` of windows train, the rest test.
fn split_time(txs: &[Transaction], fraction: f64) -> (&[Transaction], &[Transaction]) {
    let cut = ((txs.len() as f64) * fraction).floor() as usize;
    txs.split_at(cut.min(txs.len()))
}

fn rows_before<'a>(rows: &'a [AppRow], cutoff: chrono::DateTime<chrono::Utc>) -> Vec<AppRow> {
    rows.iter()
        .filter(|r| r.started_at < cutoff)
        .cloned()
        .collect()
}

fn fit_on(
    rows: &[AppRow],
    txs: &[Transaction],
    cfg: &PipelineConfig,
    w: Weights,
) -> (Recommender, MinedRules) {
    let mined = mine_rules(txs, cfg);
    let rec = Recommender::fit(rows, txs, mined.rules.clone(), w);
    (rec, mined)
}

/// Leave-one-out cases from `test`. Returns (cases, number skipped because the hidden app
/// was never seen in training).
fn make_cases(test: &[Transaction], rec: &Recommender, tz: i16) -> (Vec<Case>, usize) {
    let mut cases = Vec::new();
    let mut skipped = 0;
    for t in test {
        if t.items.len() < 2 {
            continue;
        }
        let hour = local_hour(t.started_at, tz);
        for target in &t.items {
            if !rec.knows(target) {
                skipped += 1;
                continue;
            }
            let mut context = t.items.clone();
            context.remove(target);
            cases.push(Case {
                context,
                target: *target,
                hour,
            });
        }
    }
    (cases, skipped)
}

#[derive(Default)]
struct Tally {
    n: usize,
    hit1: usize,
    hitk: usize,
    rr: f64,
    answered: usize,
}

fn score(rec: &Recommender, w: &Weights, cases: &[Case], k: usize) -> Tally {
    let mut t = Tally::default();
    let depth = rec.n_candidates().max(k);
    for c in cases {
        t.n += 1;
        let ranked = rec.recommend_with(w, &c.context, c.hour, depth);
        if !ranked.is_empty() {
            t.answered += 1;
        }
        if let Some(pos) = ranked.iter().position(|r| r.app_id == c.target) {
            t.rr += 1.0 / (pos as f64 + 1.0);
            if pos == 0 {
                t.hit1 += 1;
            }
            if pos < k {
                t.hitk += 1;
            }
        }
    }
    t
}

fn to_score(name: &str, t: &Tally) -> ModelScore {
    let n = t.n.max(1) as f64;
    ModelScore {
        name: name.to_string(),
        hit_at_1: t.hit1 as f64 / n,
        hit_at_k: t.hitk as f64 / n,
        mrr: t.rr / n,
        answered_share: t.answered as f64 / n,
    }
}

/// Every weight triple on a 0.25 grid that sums to 1.
fn weight_grid() -> Vec<Weights> {
    let mut out = Vec::new();
    for r in 0..=4 {
        for t in 0..=(4 - r) {
            out.push(Weights::new(
                r as f64 / 4.0,
                t as f64 / 4.0,
                (4 - r - t) as f64 / 4.0,
            ));
        }
    }
    out
}

fn dist_to_default(w: &Weights) -> f64 {
    let d = Weights::default();
    (w.rules - d.rules).powi(2) + (w.time - d.time).powi(2) + (w.popularity - d.popularity).powi(2)
}

/// Picks recommender weights using only `clean_rows`: fit on the older 80% of their
/// windows, choose the weights that do best on the newer 20%.
pub fn tune_weights(clean_rows: &[AppRow], cfg: &PipelineConfig, ec: &EvalConfig) -> TuneInfo {
    let untuned = |cases| TuneInfo {
        weights: Weights::default(),
        tuned: false,
        validation_cases: cases,
    };

    let txs = sorted_by_start(build_transactions(clean_rows, cfg.gap));
    let (fit_txs, val_txs) = split_time(&txs, 0.8);
    if fit_txs.len() < ec.min_train_transactions || val_txs.is_empty() {
        return untuned(0);
    }
    let cutoff = val_txs[0].started_at;
    let fit_rows = rows_before(clean_rows, cutoff);
    let (rec, _) = fit_on(&fit_rows, fit_txs, cfg, Weights::default());
    let (cases, _) = make_cases(val_txs, &rec, local_tz(clean_rows));
    if cases.len() < ec.min_cases {
        return untuned(cases.len());
    }

    let mut best: Option<(Weights, f64, f64)> = None; // weights, hit@k, mrr
    for w in weight_grid() {
        let t = score(&rec, &w, &cases, ec.k);
        let n = t.n as f64;
        let (hk, mrr) = (t.hitk as f64 / n, t.rr / n);
        let better = match &best {
            None => true,
            Some((bw, bh, bm)) => {
                if (hk - bh).abs() > 1e-12 {
                    hk > *bh
                } else if (mrr - bm).abs() > 1e-12 {
                    mrr > *bm
                } else {
                    dist_to_default(&w) < dist_to_default(bw) - 1e-12
                }
            }
        };
        if better {
            best = Some((w, hk, mrr));
        }
    }
    let weights = best.map(|b| b.0).unwrap_or_default();
    TuneInfo {
        weights,
        tuned: true,
        validation_cases: cases.len(),
    }
}

fn check_rules(
    mined: &MinedRules,
    test: &[Transaction],
    min_applicable: usize,
) -> Option<RuleCheck> {
    let mut checked = 0usize;
    let (mut train_sum, mut held_sum) = (0.0, 0.0);
    for r in &mined.rules {
        let (mut applicable, mut followed) = (0usize, 0usize);
        for t in test {
            if r.antecedent.iter().all(|a| t.items.contains(a)) {
                applicable += 1;
                if r.consequent.iter().all(|c| t.items.contains(c)) {
                    followed += 1;
                }
            }
        }
        if applicable >= min_applicable {
            checked += 1;
            train_sum += r.confidence;
            held_sum += followed as f64 / applicable as f64;
        }
    }
    if checked == 0 {
        None
    } else {
        Some(RuleCheck {
            rules_checked: checked,
            avg_train_confidence: train_sum / checked as f64,
            avg_heldout_confidence: held_sum / checked as f64,
        })
    }
}

/// Runs the whole held-out evaluation on raw session rows.
pub fn evaluate(
    rows: &[AppRow],
    apps: &HashMap<Uuid, AppInfo>,
    cfg: &PipelineConfig,
    ec: &EvalConfig,
) -> EvaluationReport {
    let (clean, _) = filter_sessions(rows, apps, &cfg.filter);
    let txs = sorted_by_start(build_transactions(&clean, cfg.gap));
    let (train, test) = split_time(&txs, ec.train_fraction);

    if train.len() < ec.min_train_transactions || test.is_empty() {
        return EvaluationReport::not_enough(
            format!(
                "Needs at least {} working windows to train and some more to test; found {} in total.",
                ec.min_train_transactions,
                txs.len()
            ),
            ec.k,
            train.len(),
            test.len(),
        );
    }

    let cutoff = test[0].started_at;
    let train_rows = rows_before(&clean, cutoff);
    let tune = tune_weights(&train_rows, cfg, ec);
    let (rec, mined) = fit_on(&train_rows, train, cfg, tune.weights);
    let (cases, skipped) = make_cases(test, &rec, local_tz(&clean));

    if cases.len() < ec.min_cases {
        let mut r = EvaluationReport::not_enough(
            format!(
                "Only {} test examples so far; at least {} are needed for a trustworthy score.",
                cases.len(),
                ec.min_cases
            ),
            ec.k,
            train.len(),
            test.len(),
        );
        r.n_cases = cases.len();
        r.n_skipped_unseen = skipped;
        return r;
    }

    let variants: [(&str, Weights); 4] = [
        ("Most popular apps", Weights::new(0.0, 0.0, 1.0)),
        ("Time of day only", Weights::new(0.0, 1.0, 0.0)),
        ("Mined rules only", Weights::new(1.0, 0.0, 0.0)),
        ("Rules + time + popularity", tune.weights),
    ];
    let models = variants
        .iter()
        .map(|(name, w)| to_score(name, &score(&rec, w, &cases, ec.k)))
        .collect();

    EvaluationReport {
        status: "ready".into(),
        message: String::new(),
        k: ec.k,
        n_train_transactions: train.len(),
        n_test_transactions: test.len(),
        n_cases: cases.len(),
        n_skipped_unseen: skipped,
        models,
        rule_check: check_rules(&mined, test, ec.min_rule_applicable),
        weights: tune.weights,
        weights_tuned: tune.tuned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::pipeline::testkit::*;
    use chrono::{Duration, TimeZone};

    fn run(days: i64, seed: u64) -> (Habits, EvaluationReport) {
        let h = habits(days, seed);
        let r = evaluate(
            &h.rows,
            &h.apps,
            &PipelineConfig::default(),
            &EvalConfig::default(),
        );
        (h, r)
    }

    fn model<'a>(r: &'a EvaluationReport, name: &str) -> &'a ModelScore {
        r.models
            .iter()
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("no model {name}"))
    }

    #[test]
    fn tiny_history_is_reported_honestly() {
        let (_, r) = run(3, 1);
        assert_eq!(r.status, "not_enough_data");
        assert!(r.models.is_empty() && !r.message.is_empty());
    }

    #[test]
    fn no_rows_is_not_a_crash() {
        let r = evaluate(
            &[],
            &HashMap::new(),
            &PipelineConfig::default(),
            &EvalConfig::default(),
        );
        assert_eq!(r.status, "not_enough_data");
    }

    #[test]
    fn model_beats_the_popularity_baseline_on_habitual_data() {
        let (_, r) = run(60, 21);
        assert_eq!(r.status, "ready", "{}", r.message);
        assert!(r.n_cases >= 15);
        let full = model(&r, "Rules + time + popularity");
        let pop = model(&r, "Most popular apps");
        assert!(
            full.hit_at_k > pop.hit_at_k + 0.15,
            "full {full:?} vs pop {pop:?}"
        );
        assert!(full.hit_at_k > 0.8);
        for m in &r.models {
            assert!((0.0..=1.0).contains(&m.hit_at_1) && (0.0..=1.0).contains(&m.hit_at_k));
            assert!(m.hit_at_1 <= m.hit_at_k + 1e-12);
            assert!(m.mrr >= m.hit_at_1 - 1e-12 && m.mrr <= 1.0);
            assert!((0.0..=1.0).contains(&m.answered_share));
        }
        // popularity always has something to say; rules alone do not always
        assert_eq!(model(&r, "Most popular apps").answered_share, 1.0);
    }

    #[test]
    fn planted_rules_hold_up_on_unseen_windows() {
        let (_, r) = run(60, 21);
        let c = r.rule_check.expect("rule check");
        assert!(c.rules_checked >= 1);
        assert!(c.avg_heldout_confidence > 0.7, "{c:?}");
        assert!((0.0..=1.0).contains(&c.avg_train_confidence));
    }

    #[test]
    fn weights_are_a_valid_distribution() {
        let (_, r) = run(60, 21);
        let w = r.weights;
        assert!((w.rules + w.time + w.popularity - 1.0).abs() < 1e-9);
        assert!(w.rules >= 0.0 && w.time >= 0.0 && w.popularity >= 0.0);
        assert!(r.weights_tuned);
    }

    #[test]
    fn evaluation_is_deterministic() {
        let h = habits(45, 8);
        let a = evaluate(
            &h.rows,
            &h.apps,
            &PipelineConfig::default(),
            &EvalConfig::default(),
        );
        let b = evaluate(
            &h.rows,
            &h.apps,
            &PipelineConfig::default(),
            &EvalConfig::default(),
        );
        assert_eq!(a, b);
    }

    #[test]
    fn training_never_sees_the_test_period() {
        let h = habits(45, 8);
        let cfg = PipelineConfig::default();
        let (clean, _) = filter_sessions(&h.rows, &h.apps, &cfg.filter);
        let txs = sorted_by_start(build_transactions(&clean, cfg.gap));
        let (train, test) = split_time(&txs, 0.7);
        assert!(train.iter().all(|t| t.started_at <= test[0].started_at));
        assert_eq!(train.len() + test.len(), txs.len());
        let train_rows = rows_before(&clean, test[0].started_at);
        assert!(train_rows.iter().all(|r| r.started_at < test[0].started_at));
    }

    #[test]
    fn unseen_apps_are_skipped_and_counted() {
        // A brand-new app appears only in the test period.
        let mut h = habits(45, 8);
        let newcomer = app("Newcomer", "newcomer.exe");
        let last = h.rows.iter().map(|r| r.started_at).max().unwrap();
        for i in 0..6 {
            let t = last - Duration::hours(30 * i + 1);
            h.rows.push(row(newcomer.app_id, t, 300, 0));
            h.rows.push(row(h.code, t + Duration::seconds(320), 300, 0));
        }
        h.apps.insert(newcomer.app_id, newcomer);
        let r = evaluate(
            &h.rows,
            &h.apps,
            &PipelineConfig::default(),
            &EvalConfig::default(),
        );
        assert_eq!(r.status, "ready");
        assert!(r.n_skipped_unseen >= 1);
    }

    #[test]
    fn redacted_apps_never_take_part() {
        let mut h = habits(45, 8);
        let secret = app("Signal", "signal.exe");
        for (i, r) in h.rows.clone().iter().enumerate() {
            if i % 3 == 0 {
                let mut x = row(secret.app_id, r.started_at + Duration::seconds(10), 60, 0);
                x.redacted = true;
                x.window_title = Some("Redacted".into());
                h.rows.push(x);
            }
        }
        h.apps.insert(secret.app_id, secret.clone());
        let cfg = PipelineConfig::default();
        let (clean, stats) = filter_sessions(&h.rows, &h.apps, &cfg.filter);
        assert!(stats.dropped_redacted > 0);
        assert!(clean.iter().all(|r| r.app_id != secret.app_id));
        let r = evaluate(&h.rows, &h.apps, &cfg, &EvalConfig::default());
        assert_eq!(r.status, "ready");
    }

    #[test]
    fn too_few_validation_cases_keep_default_weights() {
        let h = habits(9, 2);
        let cfg = PipelineConfig::default();
        let (clean, _) = filter_sessions(&h.rows, &h.apps, &cfg.filter);
        let t = tune_weights(&clean, &cfg, &EvalConfig::default());
        assert!(!t.tuned);
        assert_eq!(t.weights, Weights::default());
    }

    #[test]
    fn pure_noise_gets_no_credit() {
        // Eight apps used at random times with no habits: nothing to learn, so the model
        // must not look much better than just suggesting the popular apps.
        let list: Vec<_> = (0..8)
            .map(|i| app(&format!("Tool {i}"), &format!("tool{i}.exe")))
            .collect();
        let apps = apps_of(&list.iter().collect::<Vec<_>>());
        let mut rng = Lcg(99);
        let day0 = chrono::Utc.with_ymd_and_hms(2026, 11, 2, 0, 0, 0).unwrap();
        let mut rows = Vec::new();
        for d in 0..60 {
            for _ in 0..3 {
                let mut t =
                    day0 + Duration::days(d) + Duration::minutes((rng.next() % 1200) as i64);
                for _ in 0..(2 + rng.next() % 3) {
                    let a = &list[(rng.next() % 8) as usize];
                    rows.push(row(a.app_id, t, 240, 0));
                    t = t + Duration::seconds(260);
                }
            }
        }
        let r = evaluate(
            &rows,
            &apps,
            &PipelineConfig::default(),
            &EvalConfig::default(),
        );
        assert_eq!(r.status, "ready", "{}", r.message);
        let full = model(&r, "Rules + time + popularity");
        let pop = model(&r, "Most popular apps");
        assert!(
            full.hit_at_k < pop.hit_at_k + 0.2,
            "noise looked learnable: {full:?} vs {pop:?}"
        );
        assert!(full.hit_at_k < 0.75, "{full:?}");
    }

    #[test]
    fn grid_covers_the_simplex() {
        let g = weight_grid();
        assert_eq!(g.len(), 15);
        assert!(
            g.iter()
                .all(|w| (w.rules + w.time + w.popularity - 1.0).abs() < 1e-12)
        );
        assert!(
            g.contains(&Weights::new(0.0, 0.0, 1.0)) && g.contains(&Weights::new(1.0, 0.0, 0.0))
        );
    }
}
