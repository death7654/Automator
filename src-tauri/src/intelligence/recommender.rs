// recommender.rs
//
// "Given what is open right now and the time of day, which app will you want next?"
//
// Each candidate app gets three scores between 0 and 1:
//   rules       confidence of the strongest mined rule whose left side is fully contained in
//               the apps currently in use and whose right side contains the candidate
//   time        how typical the candidate is for this hour of the day, from the user's own
//               history (smoothed over the neighbouring hours, relative to its busiest hour)
//   popularity  share of working windows the candidate appears in, relative to the most
//               common app
// and the final score is a weighted sum. The weights are per-user: evaluation.rs tunes them
// on the user's own history (see `tune_weights`), and these defaults are used until there is
// enough data to tune.
//
// Only apps that survived filtering (no noise processes, no redacted/sensitive apps) are
// ever candidates, so a recommendation can never name a sensitive app.
//
// Read-only and self-contained.

#![allow(dead_code)]

use crate::analytics::rules::AssociationRule;
use crate::analytics::timeslots::split_by_hour;
use crate::analytics::transactions::Transaction;
use crate::storage::database::AppRow;
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Weights {
    pub rules: f64,
    pub time: f64,
    pub popularity: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            rules: 0.6,
            time: 0.3,
            popularity: 0.1,
        }
    }
}

impl Weights {
    pub const fn new(rules: f64, time: f64, popularity: f64) -> Self {
        Self {
            rules,
            time,
            popularity,
        }
    }
}

/// Seconds of use per local hour for every app, built from session rows.
#[derive(Debug, Clone, Default)]
pub struct HourlyProfile {
    by_app: HashMap<Uuid, [f64; 24]>,
}

impl HourlyProfile {
    pub fn from_rows(rows: &[AppRow]) -> Self {
        let mut by_app: HashMap<Uuid, [f64; 24]> = HashMap::new();
        for r in rows {
            let v = by_app.entry(r.app_id).or_insert([0.0; 24]);
            for s in split_by_hour(r.started_at, r.ended_at, r.tz_offset_min) {
                v[s.hour] += s.secs;
            }
        }
        Self { by_app }
    }

    /// 0 to 1: how typical `hour` is for `app`. Uses the hour and half of each neighbour,
    /// so a habit at 09:50 still counts for 10:00. 0 if the app has no history.
    pub fn affinity(&self, app: &Uuid, hour: usize) -> f64 {
        let Some(v) = self.by_app.get(app) else {
            return 0.0;
        };
        let smooth = |h: usize| v[h] + 0.5 * (v[(h + 23) % 24] + v[(h + 1) % 24]);
        let peak = (0..24).map(smooth).fold(0.0_f64, f64::max);
        if peak <= 0.0 {
            0.0
        } else {
            (smooth(hour % 24) / peak).clamp(0.0, 1.0)
        }
    }
}

/// The rule that most strengthened a recommendation (shown to the user as the reason).
#[derive(Debug, Clone, PartialEq)]
pub struct RuleEvidence {
    pub antecedent: Vec<Uuid>,
    pub confidence: f64,
    pub lift: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recommendation {
    pub app_id: Uuid,
    /// Weighted total, the sort key.
    pub score: f64,
    pub rule_score: f64,
    pub time_score: f64,
    pub popularity_score: f64,
    pub rule: Option<RuleEvidence>,
}

#[derive(Debug, Clone)]
pub struct Recommender {
    rules: Vec<AssociationRule<Uuid>>,
    profile: HourlyProfile,
    popularity: HashMap<Uuid, f64>,
    /// Sorted, so results never depend on hash order.
    candidates: Vec<Uuid>,
    pub weights: Weights,
}

impl Recommender {
    /// `rows` are the cleaned sessions and `txs` the transactions built from them.
    pub fn fit(
        rows: &[AppRow],
        txs: &[Transaction],
        rules: Vec<AssociationRule<Uuid>>,
        weights: Weights,
    ) -> Self {
        let mut counts: HashMap<Uuid, usize> = HashMap::new();
        for t in txs {
            for a in &t.items {
                *counts.entry(*a).or_insert(0) += 1;
            }
        }
        let max = counts.values().copied().max().unwrap_or(0).max(1) as f64;
        let popularity: HashMap<Uuid, f64> =
            counts.iter().map(|(a, c)| (*a, *c as f64 / max)).collect();
        let mut candidates: Vec<Uuid> = counts.keys().copied().collect();
        candidates.sort();
        Self {
            rules,
            profile: HourlyProfile::from_rows(rows),
            popularity,
            candidates,
            weights,
        }
    }

    pub fn n_candidates(&self) -> usize {
        self.candidates.len()
    }
    pub fn knows(&self, app: &Uuid) -> bool {
        self.popularity.contains_key(app)
    }

    pub fn recommend(
        &self,
        context: &BTreeSet<Uuid>,
        hour: usize,
        k: usize,
    ) -> Vec<Recommendation> {
        self.recommend_with(&self.weights, context, hour, k)
    }

    /// Same as `recommend`, but with explicit weights. Used to compare variants (rules only,
    /// time only, ...) on one fitted model without refitting.
    pub fn recommend_with(
        &self,
        w: &Weights,
        context: &BTreeSet<Uuid>,
        hour: usize,
        k: usize,
    ) -> Vec<Recommendation> {
        // strongest applicable rule per candidate (higher confidence, then higher lift)
        let mut best: HashMap<Uuid, &AssociationRule<Uuid>> = HashMap::new();
        if w.rules > 0.0 && !context.is_empty() {
            for r in &self.rules {
                if !r.antecedent.iter().all(|a| context.contains(a)) {
                    continue;
                }
                for c in &r.consequent {
                    if context.contains(c) {
                        continue;
                    }
                    let better = match best.get(c) {
                        None => true,
                        Some(cur) => {
                            r.confidence > cur.confidence
                                || (r.confidence == cur.confidence && r.lift > cur.lift)
                        }
                    };
                    if better {
                        best.insert(*c, r);
                    }
                }
            }
        }

        let mut out: Vec<Recommendation> = Vec::new();
        for c in &self.candidates {
            if context.contains(c) {
                continue;
            }
            let rule = best.get(c).copied();
            let rule_score = rule.map(|r| r.confidence).unwrap_or(0.0);
            let time_score = if w.time > 0.0 {
                self.profile.affinity(c, hour)
            } else {
                0.0
            };
            let popularity_score = self.popularity.get(c).copied().unwrap_or(0.0);
            let score =
                w.rules * rule_score + w.time * time_score + w.popularity * popularity_score;
            if score > 0.0 {
                out.push(Recommendation {
                    app_id: *c,
                    score,
                    rule_score,
                    time_score,
                    popularity_score,
                    rule: rule.map(|r| RuleEvidence {
                        antecedent: r.antecedent.clone(),
                        confidence: r.confidence,
                        lift: r.lift,
                    }),
                });
            }
        }
        out.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.app_id.cmp(&b.app_id))
        });
        out.truncate(k);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::filtering::prepare_transactions;
    use crate::analytics::pipeline::testkit::*;
    use crate::analytics::pipeline::{PipelineConfig, mine_rules};
    use chrono::{TimeZone, Utc};

    fn fitted(days: i64, w: Weights) -> (Habits, Recommender) {
        let h = habits(days, 11);
        let cfg = PipelineConfig::default();
        let (tx, _) = prepare_transactions(&h.rows, &h.apps, &cfg.filter, cfg.gap);
        let mined = mine_rules(&tx, &cfg);
        let rec = Recommender::fit(&h.rows, &tx, mined.rules, w);
        (h, rec)
    }

    #[test]
    fn affinity_peaks_at_the_habit_hour_and_is_zero_elsewhere() {
        let a = Uuid::new_v4();
        let t = Utc.with_ymd_and_hms(2026, 12, 10, 9, 0, 0).unwrap();
        let rows = vec![row(a, t, 3000, 0)];
        let p = HourlyProfile::from_rows(&rows);
        assert!((p.affinity(&a, 9) - 1.0).abs() < 1e-9);
        assert!(p.affinity(&a, 10) < 1.0 && p.affinity(&a, 10) > 0.0); // smoothing
        assert_eq!(p.affinity(&a, 15), 0.0);
        assert_eq!(p.affinity(&Uuid::new_v4(), 9), 0.0); // unknown app
    }

    #[test]
    fn affinity_wraps_around_midnight() {
        let a = Uuid::new_v4();
        let t = Utc.with_ymd_and_hms(2026, 12, 10, 23, 0, 0).unwrap();
        let p = HourlyProfile::from_rows(&[row(a, t, 3000, 0)]);
        assert!(p.affinity(&a, 0) > 0.0); // hour 0 neighbours hour 23
    }

    #[test]
    fn open_apps_pull_in_their_usual_companions() {
        let (h, rec) = fitted(28, Weights::default());
        let ctx = set(&[h.code]);
        let top = rec.recommend(&ctx, 9, 2);
        let ids: Vec<Uuid> = top.iter().map(|r| r.app_id).collect();
        assert!(
            ids.contains(&h.term) && ids.contains(&h.chrome),
            "got {ids:?}"
        );
        let r = &top[0];
        assert!(r.rule.is_some());
        assert_eq!(r.rule.as_ref().unwrap().antecedent, vec![h.code]);
    }

    #[test]
    fn apps_already_open_are_never_recommended() {
        let (h, rec) = fitted(28, Weights::default());
        let ctx = set(&[h.code, h.term]);
        let top = rec.recommend(&ctx, 9, 10);
        assert!(top.iter().all(|r| r.app_id != h.code && r.app_id != h.term));
    }

    #[test]
    fn with_nothing_open_the_hour_decides() {
        let (h, rec) = fitted(28, Weights::default());
        let morning = rec.recommend(&BTreeSet::new(), 9, 1);
        assert!([h.code, h.term, h.chrome].contains(&morning[0].app_id));
        let night = rec.recommend(&BTreeSet::new(), 20, 2);
        let ids: Vec<Uuid> = night.iter().map(|r| r.app_id).collect();
        assert!(
            ids.contains(&h.obsidian) && ids.contains(&h.spotify),
            "got {ids:?}"
        );
    }

    #[test]
    fn weights_switch_components_on_and_off() {
        let (h, rec) = fitted(28, Weights::default());
        let ctx = set(&[h.slack]);
        let only_time = rec.recommend_with(&Weights::new(0.0, 1.0, 0.0), &ctx, 20, 1);
        assert!([h.obsidian, h.spotify].contains(&only_time[0].app_id)); // ignores slack
        assert!(only_time[0].rule.is_none());
        let only_rules = rec.recommend_with(&Weights::new(1.0, 0.0, 0.0), &ctx, 20, 1);
        assert_eq!(only_rules[0].app_id, h.figma); // follows slack regardless of the hour
    }

    #[test]
    fn output_is_deterministic_and_sorted() {
        let (h, rec) = fitted(28, Weights::default());
        let ctx = set(&[h.code]);
        let a = rec.recommend(&ctx, 9, 10);
        let b = rec.recommend(&ctx, 9, 10);
        assert_eq!(a, b);
        assert!(a.windows(2).all(|w| w[0].score >= w[1].score));
        assert!(rec.recommend(&ctx, 9, 0).is_empty());
    }

    #[test]
    fn empty_model_recommends_nothing() {
        let rec = Recommender::fit(&[], &[], Vec::new(), Weights::default());
        assert!(rec.recommend(&BTreeSet::new(), 9, 5).is_empty());
        assert_eq!(rec.n_candidates(), 0);
    }
}
