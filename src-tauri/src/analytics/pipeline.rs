// pipeline.rs
//
// One place for the settings and the mining call that the insights job, the recommender
// tuning and the evaluation all share, so they can never disagree about what "a rule" is.
//
//   sessions -> filter (filtering.rs) -> transactions (transactions.rs)
//            -> frequent itemsets (mining.rs) -> association rules (rules.rs)
//
// Two safeguards sit on top of the plain algorithms, because a person's first few days of
// data would otherwise produce confident-looking nonsense:
//   * fewer than `min_transactions` working windows: no rules at all;
//   * an itemset must occur in at least `min_absolute_count` windows, whatever the
//     percentage says. With 12 windows, 5% would be "1 window", and a single coincidence
//     has confidence 100%.
//
// Read-only and self-contained.

#![allow(dead_code)]

use crate::analytics::filtering::FilterConfig;
use crate::analytics::mining::{MiningConfig, fp_growth};
use crate::analytics::rules::{AssociationRule, RuleConfig, RuleStats, generate_rules};
use crate::analytics::transactions::{Transaction, default_gap};
use chrono::Duration;
use uuid::Uuid;

pub const MIN_TRANSACTIONS: usize = 10;
pub const MIN_ABSOLUTE_COUNT: usize = 3;

#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub filter: FilterConfig,
    pub gap: Duration,
    pub mining: MiningConfig,
    pub rules: RuleConfig,
    pub min_transactions: usize,
    pub min_absolute_count: usize,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            filter: FilterConfig::default(),
            gap: default_gap(),
            mining: MiningConfig::default(),
            rules: RuleConfig::default(),
            min_transactions: MIN_TRANSACTIONS,
            min_absolute_count: MIN_ABSOLUTE_COUNT,
        }
    }
}

/// The mining settings actually used for `n_transactions` windows: the configured support,
/// raised if needed so that the absolute count floor holds.
pub fn effective_mining(n_transactions: usize, cfg: &PipelineConfig) -> MiningConfig {
    let mut m = cfg.mining.clone();
    if n_transactions > 0 {
        let floor = cfg.min_absolute_count as f64 / n_transactions as f64;
        if floor > m.min_support {
            m.min_support = floor;
        }
    }
    m
}

#[derive(Debug, Clone, Default)]
pub struct MinedRules {
    pub rules: Vec<AssociationRule<Uuid>>,
    pub rule_stats: RuleStats,
    pub n_transactions: usize,
    /// Absolute number of windows an itemset needed to count as frequent.
    pub min_count: usize,
    pub n_itemsets: usize,
}

/// Mines rules from transactions. Returns an empty result (with `n_transactions` filled in)
/// when there is too little data to say anything honest.
pub fn mine_rules(txs: &[Transaction], cfg: &PipelineConfig) -> MinedRules {
    let n = txs.len();
    if n < cfg.min_transactions {
        return MinedRules {
            n_transactions: n,
            ..Default::default()
        };
    }
    let baskets: Vec<Vec<Uuid>> = txs
        .iter()
        .map(|t| t.items.iter().copied().collect())
        .collect();
    let mined = fp_growth(&baskets, &effective_mining(n, cfg));
    let (rules, rule_stats) = generate_rules(&mined, &cfg.rules);
    MinedRules {
        rules,
        rule_stats,
        n_transactions: n,
        min_count: mined.min_count,
        n_itemsets: mined.itemsets.len(),
    }
}

#[cfg(test)]
pub(crate) mod testkit {
    //! Synthetic usage data shared by the tests of the AI modules.
    use crate::storage::database::{AppInfo, AppRow};
    use chrono::{DateTime, Duration, TimeZone, Utc};
    use std::collections::{BTreeSet, HashMap};
    use uuid::Uuid;

    pub fn app(name: &str, exe: &str) -> AppInfo {
        AppInfo {
            app_id: Uuid::new_v4(),
            application_name: name.to_string(),
            executable_name: exe.to_string(),
            executable_path: None,
            category: None,
            first_seen: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap(),
            last_seen: Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap(),
        }
    }

    pub fn apps_of(list: &[&AppInfo]) -> HashMap<Uuid, AppInfo> {
        list.iter().map(|a| (a.app_id, (*a).clone())).collect()
    }

    pub fn row(app_id: Uuid, start: DateTime<Utc>, secs: i64, tz: i16) -> AppRow {
        AppRow {
            id: Uuid::new_v4(),
            device_id: Uuid::nil(),
            app_id,
            window_title: None,
            started_at: start,
            ended_at: start + Duration::seconds(secs),
            duration_secs: secs as u64,
            active_secs: secs as u64,
            tz_offset_min: tz,
            redacted: false,
        }
    }

    pub fn set(ids: &[Uuid]) -> BTreeSet<Uuid> {
        ids.iter().copied().collect()
    }

    /// Tiny deterministic random generator (no `rand` dependency).
    pub struct Lcg(pub u64);
    impl Lcg {
        pub fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        pub fn unit(&mut self) -> f64 {
            (self.next() % 1_000_000) as f64 / 1_000_000.0
        }
    }

    /// Several weeks of a person with three habits (all times UTC, tz offset 0):
    ///   weekday mornings  09-12: Code + Terminal + Chrome (always together)
    ///   weekday afternoons 14-16: Slack + Figma (mostly together)
    ///   evenings 20-22: Obsidian + Spotify
    /// Windows are separated by long gaps, so each block is one transaction.
    pub struct Habits {
        pub apps: HashMap<Uuid, AppInfo>,
        pub rows: Vec<AppRow>,
        pub code: Uuid,
        pub term: Uuid,
        pub chrome: Uuid,
        pub slack: Uuid,
        pub figma: Uuid,
        pub obsidian: Uuid,
        pub spotify: Uuid,
    }

    pub fn habits(days: i64, seed: u64) -> Habits {
        let code = app("Visual Studio Code", "Code.exe");
        let term = app("Windows Terminal", "WindowsTerminal.exe");
        let chrome = app("Google Chrome", "chrome.exe");
        let slack = app("Slack", "slack.exe");
        let figma = app("Figma", "Figma.exe");
        let obsidian = app("Obsidian", "Obsidian.exe");
        let spotify = app("Spotify", "Spotify.exe");
        let all = [&code, &term, &chrome, &slack, &figma, &obsidian, &spotify];
        let apps = apps_of(&all);

        let mut rng = Lcg(seed);
        let mut rows = Vec::new();
        // 2026-11-02 is a Monday
        let day0 = Utc.with_ymd_and_hms(2026, 11, 2, 0, 0, 0).unwrap();
        for d in 0..days {
            let day = day0 + Duration::days(d);
            let weekend = d % 7 >= 5;
            let block = |rng: &mut Lcg, from_h: i64, apps: &[Uuid], rows: &mut Vec<AppRow>| {
                let mut t =
                    day + Duration::hours(from_h) + Duration::minutes((rng.next() % 10) as i64);
                for a in apps {
                    let secs = 240 + (rng.next() % 300) as i64;
                    rows.push(row(*a, t, secs, 0));
                    t = t + Duration::seconds(secs + 20);
                }
            };
            if !weekend {
                block(
                    &mut rng,
                    9,
                    &[code.app_id, term.app_id, chrome.app_id, code.app_id],
                    &mut rows,
                );
                if rng.unit() < 0.85 {
                    block(
                        &mut rng,
                        14,
                        &[slack.app_id, figma.app_id, slack.app_id],
                        &mut rows,
                    );
                } else {
                    block(&mut rng, 14, &[slack.app_id], &mut rows);
                }
            }
            block(&mut rng, 20, &[obsidian.app_id, spotify.app_id], &mut rows);
        }
        Habits {
            apps,
            rows,
            code: code.app_id,
            term: term.app_id,
            chrome: chrome.app_id,
            slack: slack.app_id,
            figma: figma.app_id,
            obsidian: obsidian.app_id,
            spotify: spotify.app_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;
    use crate::analytics::filtering::prepare_transactions;

    #[test]
    fn absolute_floor_raises_support_for_small_histories() {
        let cfg = PipelineConfig::default();
        // 12 windows: 5% would be 0.6 windows, the floor of 3 windows is 25%
        let m = effective_mining(12, &cfg);
        assert!((m.min_support - 0.25).abs() < 1e-12);
        // 1000 windows: the configured 5% is already above 3 windows
        assert!((effective_mining(1000, &cfg).min_support - 0.05).abs() < 1e-12);
        assert!((effective_mining(0, &cfg).min_support - 0.05).abs() < 1e-12);
    }

    #[test]
    fn too_little_data_gives_no_rules() {
        let h = habits(3, 1); // about 9 windows
        let (tx, _) =
            prepare_transactions(&h.rows, &h.apps, &FilterConfig::default(), default_gap());
        assert!(tx.len() < MIN_TRANSACTIONS);
        let m = mine_rules(&tx, &PipelineConfig::default());
        assert!(m.rules.is_empty());
        assert_eq!(m.n_transactions, tx.len());
    }

    #[test]
    fn finds_the_planted_habits() {
        let h = habits(28, 7);
        let cfg = PipelineConfig::default();
        let (tx, _) = prepare_transactions(&h.rows, &h.apps, &cfg.filter, cfg.gap);
        let m = mine_rules(&tx, &cfg);
        assert!(!m.rules.is_empty());
        // Code -> Terminal must be present with confidence 1.0
        let r = m
            .rules
            .iter()
            .find(|r| r.antecedent == vec![h.code] && r.consequent == vec![h.term])
            .expect("code -> terminal");
        assert!((r.confidence - 1.0).abs() < 1e-9);
        assert!(r.lift > 1.0);
        // The unrelated morning and evening groups never mix
        assert!(!m.rules.iter().any(|r| {
            let all: Vec<_> = r.antecedent.iter().chain(r.consequent.iter()).collect();
            all.contains(&&h.code) && all.contains(&&h.spotify)
        }));
    }
}
