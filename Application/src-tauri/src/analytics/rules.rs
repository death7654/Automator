// rules.rs
//
// STEP 4 of the FP-Growth pipeline: turn the frequent itemsets from step 3 into
// association rules "if A is used, B is usually used too".
//
// For every frequent itemset with two or more apps, every way of splitting it into a
// non-empty antecedent A and a non-empty consequent B (A and B disjoint, A + B = the set)
// is a candidate rule. For each candidate:
//
//   support    = count(A + B) / N                  how often the whole group occurs
//   confidence = count(A + B) / count(A)           how often B follows when A is present
//   lift       = confidence / (count(B) / N)       how much more often than chance
//
// Candidates are kept only if confidence >= min_confidence and lift > min_lift (the
// default drops lift <= 1, i.e. rules no better than chance). The survivors are ranked
// and cut to a per-run cap.
//
// No extra mining pass is needed: a subset of a frequent itemset is itself frequent, so
// step 3 has already counted every antecedent and consequent we need.
//
// Generic over the item type (Uuid app ids in the real pipeline). Read-only and
// self-contained: it never touches the database or any CSV file, and it is not yet wired
// into lib.rs.

#![allow(dead_code)]

use crate::analytics::mining::MiningResult;
use serde::Serialize;
use std::collections::HashMap;
use std::hash::Hash;

pub const DEFAULT_MIN_CONFIDENCE: f64 = 0.5;
/// Rules need a lift strictly above this value. 1.0 means "better than chance".
pub const DEFAULT_MIN_LIFT: f64 = 1.0;
pub const DEFAULT_MAX_RULES: usize = 50;

/// Itemsets larger than this are skipped, because the number of splits doubles with every
/// extra item. Step 3 caps itemsets at 5 by default, so this is only a safety net.
const MAX_RULE_ITEMSET_LEN: usize = 12;

/// Tolerance for float comparisons, so that a rule at exactly lift 1.0 or exactly the
/// minimum confidence is judged on its true value and not on rounding noise.
const EPS: f64 = 1e-9;

#[derive(Debug, Clone)]
pub struct RuleConfig {
    /// Keep rules with confidence at or above this (0.0 to 1.0).
    pub min_confidence: f64,
    /// Keep rules with lift strictly above this.
    pub min_lift: f64,
    /// At most this many rules are returned per run. 0 returns none.
    pub max_rules: usize,
}

impl Default for RuleConfig {
    fn default() -> Self {
        Self {
            min_confidence: DEFAULT_MIN_CONFIDENCE,
            min_lift: DEFAULT_MIN_LIFT,
            max_rules: DEFAULT_MAX_RULES,
        }
    }
}

/// One rule "antecedent -> consequent" with its quality measures and the raw counts
/// behind them (so they can be saved and audited).
#[derive(Debug, Clone, PartialEq)]
pub struct AssociationRule<T> {
    /// Sorted ascending, non-empty.
    pub antecedent: Vec<T>,
    /// Sorted ascending, non-empty, disjoint from the antecedent.
    pub consequent: Vec<T>,
    /// Fraction of all transactions that contain antecedent + consequent.
    pub support: f64,
    /// Fraction of transactions containing the antecedent that also contain the consequent.
    pub confidence: f64,
    /// Confidence divided by the consequent's own frequency. Above 1 means a positive link.
    pub lift: f64,
    /// Transactions containing antecedent + consequent.
    pub rule_count: usize,
    /// Transactions containing the antecedent.
    pub antecedent_count: usize,
    /// Transactions containing the consequent.
    pub consequent_count: usize,
    /// Total transactions in the run.
    pub n_transactions: usize,
}

/// How many candidate rules each filter removed. Useful for logging each hourly run.
/// Each candidate is removed for the first rule it fails, so
/// `candidates = dropped_low_confidence + dropped_low_lift + kept_before_cap`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct RuleStats {
    pub candidates: usize,
    pub dropped_low_confidence: usize,
    pub dropped_low_lift: usize,
    pub kept_before_cap: usize,
    pub returned: usize,
}

/// Generates, filters, ranks and caps association rules from mined itemsets.
///
/// Ranking: highest lift first, then confidence, then support, then item order, so the
/// output is deterministic and the cap keeps the strongest rules.
pub fn generate_rules<T>(
    mined: &MiningResult<T>,
    cfg: &RuleConfig,
) -> (Vec<AssociationRule<T>>, RuleStats)
where
    T: Ord + Hash + Clone,
{
    let mut stats = RuleStats::default();
    let n = mined.n_transactions;
    if n == 0 {
        return (Vec::new(), stats);
    }

    // itemset -> number of transactions containing it
    let counts: HashMap<&[T], usize> = mined
        .itemsets
        .iter()
        .map(|s| (s.items.as_slice(), s.count))
        .collect();

    let mut rules: Vec<AssociationRule<T>> = Vec::new();

    for set in &mined.itemsets {
        let k = set.items.len();
        if k < 2 || k > MAX_RULE_ITEMSET_LEN {
            continue;
        }

        // Every bit pattern except all-zeros and all-ones is one split: the set bits go
        // to the antecedent, the rest to the consequent. Items stay in sorted order.
        let all = 1u32 << k;
        for mask in 1..(all - 1) {
            let mut antecedent: Vec<T> = Vec::new();
            let mut consequent: Vec<T> = Vec::new();
            for (i, item) in set.items.iter().enumerate() {
                if (mask & (1u32 << i)) != 0 {
                    antecedent.push(item.clone());
                } else {
                    consequent.push(item.clone());
                }
            }

            // Both parts are subsets of a frequent itemset, so they are always present.
            // If an input is malformed and one is missing, skip the split.
            let (Some(&antecedent_count), Some(&consequent_count)) = (
                counts.get(&antecedent.as_slice()),
                counts.get(&consequent.as_slice()),
            ) else {
                continue;
            };
            if antecedent_count == 0 || consequent_count == 0 {
                continue;
            }
            stats.candidates += 1;

            let rule_count = set.count;
            let support = rule_count as f64 / n as f64;
            let confidence = rule_count as f64 / antecedent_count as f64;
            let lift = (rule_count as f64 * n as f64)
                / (antecedent_count as f64 * consequent_count as f64);

            if confidence + EPS < cfg.min_confidence {
                stats.dropped_low_confidence += 1;
                continue;
            }
            if lift <= cfg.min_lift + EPS {
                stats.dropped_low_lift += 1;
                continue;
            }

            rules.push(AssociationRule {
                antecedent,
                consequent,
                support,
                confidence,
                lift,
                rule_count,
                antecedent_count,
                consequent_count,
                n_transactions: n,
            });
        }
    }

    stats.kept_before_cap = rules.len();

    rules.sort_by(|a, b| {
        b.lift
            .total_cmp(&a.lift)
            .then_with(|| b.confidence.total_cmp(&a.confidence))
            .then_with(|| b.support.total_cmp(&a.support))
            .then_with(|| a.antecedent.cmp(&b.antecedent))
            .then_with(|| a.consequent.cmp(&b.consequent))
    });
    rules.truncate(cfg.max_rules);
    stats.returned = rules.len();

    (rules, stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::mining::{FrequentItemset, MiningConfig, fp_growth};
    use std::collections::BTreeMap;

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn mine(txs: &[Vec<u32>], min_support: f64, max_len: usize) -> MiningResult<u32> {
        fp_growth(
            txs,
            &MiningConfig {
                min_support,
                max_itemset_len: max_len,
            },
        )
    }

    fn open_cfg(min_confidence: f64) -> RuleConfig {
        RuleConfig {
            min_confidence,
            min_lift: DEFAULT_MIN_LIFT,
            max_rules: usize::MAX,
        }
    }

    /// Reference implementation: counts everything straight from the transactions,
    /// without using any mined itemsets. Key = (antecedent, consequent).
    fn brute_rules(
        txs: &[Vec<u32>],
        n_items: u32,
        min_count: usize,
        max_len: usize,
        cfg: &RuleConfig,
    ) -> BTreeMap<(Vec<u32>, Vec<u32>), (usize, f64, f64)> {
        let masks: Vec<u32> = txs
            .iter()
            .map(|t| t.iter().fold(0u32, |m, i| m | (1u32 << *i)))
            .collect();
        let n = masks.len();
        let count = |m: u32| masks.iter().filter(|&&t| (t & m) == m).count();
        let items_of =
            |m: u32| -> Vec<u32> { (0..n_items).filter(|i| (m & (1u32 << *i)) != 0).collect() };

        let mut out = BTreeMap::new();
        for mask in 1u32..(1u32 << n_items) {
            let size = mask.count_ones() as usize;
            if size < 2 || size > max_len {
                continue;
            }
            let c = count(mask);
            if c < min_count {
                continue;
            }
            for sub in 1..mask {
                if (sub & mask) != sub {
                    continue;
                }
                let (ca, cb) = (count(sub), count(mask ^ sub));
                let confidence = c as f64 / ca as f64;
                let lift = (c as f64 * n as f64) / (ca as f64 * cb as f64);
                if confidence + EPS < cfg.min_confidence || lift <= cfg.min_lift + EPS {
                    continue;
                }
                out.insert((items_of(sub), items_of(mask ^ sub)), (c, confidence, lift));
            }
        }
        out
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    #[test]
    fn known_dataset_has_exact_metrics_and_order() {
        // Items: 1 bread, 2 milk, 3 diaper, 4 beer, 5 eggs, 6 cola. Minimum count 3 of 5.
        let txs: Vec<Vec<u32>> = vec![
            vec![1, 2],
            vec![1, 3, 4, 5],
            vec![2, 3, 4, 6],
            vec![1, 2, 3, 4],
            vec![1, 2, 3, 6],
        ];
        let mined = mine(&txs, 0.6, 5);
        let (rules, stats) = generate_rules(&mined, &open_cfg(0.6));

        // beer -> diaper: confidence 3/3, lift 1.0 / (4/5) = 1.25
        // diaper -> beer: confidence 3/4, lift 0.75 / (3/5) = 1.25
        // The bread/milk/diaper pairs have lift 0.9375 and are dropped.
        assert_eq!(rules.len(), 2);

        let r = &rules[0];
        assert_eq!(
            (r.antecedent.clone(), r.consequent.clone()),
            (vec![4], vec![3])
        );
        assert!(approx(r.support, 0.6));
        assert!(approx(r.confidence, 1.0));
        assert!(approx(r.lift, 1.25));
        assert_eq!(
            (
                r.rule_count,
                r.antecedent_count,
                r.consequent_count,
                r.n_transactions
            ),
            (3, 3, 4, 5)
        );

        let r = &rules[1];
        assert_eq!(
            (r.antecedent.clone(), r.consequent.clone()),
            (vec![3], vec![4])
        );
        assert!(approx(r.confidence, 0.75));
        assert!(approx(r.lift, 1.25));

        assert_eq!(stats.candidates, 8); // 4 pairs, 2 splits each
        assert_eq!(stats.dropped_low_lift, 6);
        assert_eq!(stats.kept_before_cap, 2);
        assert_eq!(stats.returned, 2);
    }

    #[test]
    fn min_confidence_filters_rules() {
        let txs: Vec<Vec<u32>> = vec![
            vec![1, 2],
            vec![1, 3, 4, 5],
            vec![2, 3, 4, 6],
            vec![1, 2, 3, 4],
            vec![1, 2, 3, 6],
        ];
        let mined = mine(&txs, 0.6, 5);
        let (rules, stats) = generate_rules(&mined, &open_cfg(0.9));
        assert_eq!(rules.len(), 1); // only beer -> diaper has confidence 1.0
        assert_eq!(rules[0].antecedent, vec![4]);
        assert!(stats.dropped_low_confidence > 0);
    }

    #[test]
    fn independent_items_are_dropped_at_lift_one() {
        // 1 and 2 are statistically independent: each in half, together in a quarter.
        let txs: Vec<Vec<u32>> = vec![vec![1, 2], vec![1], vec![2], vec![3]];
        let mined = mine(&txs, 0.25, 5);
        let (rules, _) = generate_rules(&mined, &open_cfg(0.0));
        assert!(rules.iter().all(|r| r.lift > 1.0));
        assert!(
            !rules
                .iter()
                .any(|r| r.antecedent == vec![1] && r.consequent == vec![2])
        );
    }

    #[test]
    fn multi_app_rules_are_generated() {
        // 1 and 2 together always bring 3; 3 appears in nothing else.
        let mut txs: Vec<Vec<u32>> = vec![vec![1, 2, 3]; 4];
        txs.extend(vec![vec![1], vec![2], vec![4], vec![5], vec![6], vec![7]]);
        let mined = mine(&txs, 0.3, 5);
        let (rules, _) = generate_rules(&mined, &open_cfg(0.9));
        let found = rules
            .iter()
            .find(|r| r.antecedent == vec![1, 2] && r.consequent == vec![3])
            .expect("{1,2} -> {3}");
        assert!(approx(found.confidence, 1.0));
        assert_eq!(found.rule_count, 4);
        // consequent with two items also appears: {3} -> {1,2}
        assert!(
            rules
                .iter()
                .any(|r| r.antecedent == vec![3] && r.consequent == vec![1, 2])
        );
    }

    #[test]
    fn cap_keeps_the_strongest_rules() {
        let txs: Vec<Vec<u32>> = vec![vec![1, 2, 3]; 5];
        let mined = mine(&txs, 0.2, 5);
        let all = generate_rules(
            &mined,
            &RuleConfig {
                min_confidence: 0.0,
                min_lift: 0.0,
                max_rules: usize::MAX,
            },
        )
        .0;
        assert_eq!(all.len(), 12); // 3 pairs x 2 splits + 1 triple x 6 splits

        let (capped, stats) = generate_rules(
            &mined,
            &RuleConfig {
                min_confidence: 0.0,
                min_lift: 0.0,
                max_rules: 4,
            },
        );
        assert_eq!(capped.len(), 4);
        assert_eq!(capped, all[..4].to_vec());
        assert_eq!(stats.kept_before_cap, 12);
        assert_eq!(stats.returned, 4);

        let none = generate_rules(
            &mined,
            &RuleConfig {
                min_confidence: 0.0,
                min_lift: 0.0,
                max_rules: 0,
            },
        )
        .0;
        assert!(none.is_empty());
    }

    #[test]
    fn rules_are_ranked_by_lift_then_confidence() {
        let mut rng = Lcg(7);
        let txs: Vec<Vec<u32>> = (0..80)
            .map(|_| {
                let len = 1 + (rng.next() % 5) as usize;
                (0..len).map(|_| (rng.next() % 6) as u32).collect()
            })
            .collect();
        let mined = mine(&txs, 0.1, 4);
        let (rules, _) = generate_rules(&mined, &open_cfg(0.2));
        for w in rules.windows(2) {
            let ordered = w[0].lift > w[1].lift + 1e-12
                || (approx(w[0].lift, w[1].lift) && w[0].confidence >= w[1].confidence - 1e-12);
            assert!(ordered, "rules out of order: {:?} then {:?}", w[0], w[1]);
        }
    }

    #[test]
    fn rule_parts_are_valid() {
        let txs: Vec<Vec<u32>> = vec![vec![1, 2, 3, 4]; 3];
        let mined = mine(&txs, 0.5, 5);
        // Identical transactions give every rule lift exactly 1.0, which the default
        // filter (lift > 1) correctly drops, so lower the lift floor for this check.
        let cfg = RuleConfig {
            min_confidence: 0.0,
            min_lift: 0.0,
            max_rules: usize::MAX,
        };
        let (rules, _) = generate_rules(&mined, &cfg);
        assert!(!rules.is_empty());
        for r in &rules {
            assert!(!r.antecedent.is_empty() && !r.consequent.is_empty());
            assert!(r.antecedent.iter().all(|x| !r.consequent.contains(x)));
            assert!(r.antecedent.windows(2).all(|w| w[0] < w[1]));
            assert!(r.consequent.windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[test]
    fn nothing_to_do_for_empty_or_single_item_input() {
        let empty = MiningResult::<u32> {
            itemsets: Vec::new(),
            n_transactions: 0,
            min_count: 1,
        };
        let (rules, stats) = generate_rules(&empty, &RuleConfig::default());
        assert!(rules.is_empty());
        assert_eq!(stats, RuleStats::default());

        let singles = MiningResult::<u32> {
            itemsets: vec![FrequentItemset {
                items: vec![1],
                count: 3,
            }],
            n_transactions: 3,
            min_count: 1,
        };
        assert!(
            generate_rules(&singles, &RuleConfig::default())
                .0
                .is_empty()
        );
    }

    #[test]
    fn stats_add_up() {
        let mut rng = Lcg(99);
        let txs: Vec<Vec<u32>> = (0..60)
            .map(|_| {
                let len = 1 + (rng.next() % 5) as usize;
                (0..len).map(|_| (rng.next() % 7) as u32).collect()
            })
            .collect();
        let mined = mine(&txs, 0.1, 4);
        let (_, s) = generate_rules(&mined, &RuleConfig::default());
        assert_eq!(
            s.candidates,
            s.dropped_low_confidence + s.dropped_low_lift + s.kept_before_cap
        );
        assert!(s.returned <= s.kept_before_cap);
    }

    #[test]
    fn matches_brute_force_on_random_data() {
        let n_items = 7u32;
        let mut rng = Lcg(2026);
        for round in 0..15 {
            let n_tx = 25 + (rng.next() % 50) as usize;
            let txs: Vec<Vec<u32>> = (0..n_tx)
                .map(|_| {
                    let len = 1 + (rng.next() % 5) as usize;
                    (0..len)
                        .map(|_| (rng.next() % n_items as u64) as u32)
                        .collect()
                })
                .collect();

            for &support in &[0.1, 0.2, 0.3] {
                for &max_len in &[2usize, 3, 7] {
                    for &conf in &[0.0, 0.4, 0.7] {
                        let mined = mine(&txs, support, max_len);
                        let cfg = open_cfg(conf);
                        let (rules, _) = generate_rules(&mined, &cfg);
                        let want = brute_rules(&txs, n_items, mined.min_count, max_len, &cfg);

                        let got: BTreeMap<(Vec<u32>, Vec<u32>), (usize, f64, f64)> = rules
                            .iter()
                            .map(|r| {
                                (
                                    (r.antecedent.clone(), r.consequent.clone()),
                                    (r.rule_count, r.confidence, r.lift),
                                )
                            })
                            .collect();

                        let ctx = format!(
                            "round {round}, support {support}, max_len {max_len}, conf {conf}"
                        );
                        assert_eq!(got.len(), want.len(), "rule count differs ({ctx})");
                        for (key, (c, conf_w, lift_w)) in &want {
                            let (c_g, conf_g, lift_g) = got
                                .get(key)
                                .unwrap_or_else(|| panic!("missing {key:?} ({ctx})"));
                            assert_eq!(c_g, c, "count for {key:?} ({ctx})");
                            assert!(approx(*conf_g, *conf_w), "confidence for {key:?} ({ctx})");
                            assert!(approx(*lift_g, *lift_w), "lift for {key:?} ({ctx})");
                        }
                    }
                }
            }
        }
    }
}
