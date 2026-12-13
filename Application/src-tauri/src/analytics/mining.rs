// mining.rs
//
// STEP 3 of the FP-Growth pipeline: find frequent itemsets (groups of apps that are used
// together often enough) in the transactions produced by steps 1 and 2.
//
// Algorithm (FP-Growth, Han et al. 2000), no external dependencies:
//   1. Count how many transactions contain each item and prune items below the minimum
//      support count.
//   2. Rank the surviving items from most to least frequent and insert every transaction
//      into an FP-tree in that order. A header table links together all tree nodes that
//      hold the same item.
//   3. Mine recursively: for each item (least frequent first) collect its conditional
//      pattern base (the prefix paths above each of its nodes), build a small conditional
//      FP-tree from it, and repeat until nothing frequent is left.
//
// The core (`fp_growth`) is generic over the item type, so it can be tested with plain
// numbers and used with `Uuid` app ids through `mine_transactions`.
//
// This module only finds frequent itemsets and their counts. Association rules, lift and
// ranking belong to step 4. Read-only and self-contained: it never touches the database
// or any CSV file, and it is not yet wired into lib.rs.

#![allow(dead_code)]

use crate::analytics::transactions::Transaction;
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use uuid::Uuid;

/// Default minimum support, as a fraction of all transactions.
pub const DEFAULT_MIN_SUPPORT: f64 = 0.05;

/// Default cap on itemset size. Rules with more than a handful of apps are rarely useful,
/// and the cap keeps one unusually long transaction from producing a huge number of
/// itemsets.
pub const DEFAULT_MAX_ITEMSET_LEN: usize = 5;

#[derive(Debug, Clone)]
pub struct MiningConfig {
    /// Minimum support as a fraction of transactions (0.05 = in at least 5% of them).
    pub min_support: f64,
    /// Largest itemset to report. 0 returns nothing.
    pub max_itemset_len: usize,
}

impl Default for MiningConfig {
    fn default() -> Self {
        Self {
            min_support: DEFAULT_MIN_SUPPORT,
            max_itemset_len: DEFAULT_MAX_ITEMSET_LEN,
        }
    }
}

/// A set of items that appears together in `count` transactions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrequentItemset<T> {
    /// Sorted ascending, no duplicates.
    pub items: Vec<T>,
    /// Number of transactions that contain every item.
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiningResult<T> {
    /// Sorted by count (highest first), then by items, so output is deterministic.
    /// Includes single-item sets; step 4 needs them for confidence and lift.
    pub itemsets: Vec<FrequentItemset<T>>,
    pub n_transactions: usize,
    /// The absolute count threshold that `min_support` turned into.
    pub min_count: usize,
}

/// Converts a fractional minimum support into an absolute transaction count (at least 1).
/// Rounds up, with a tiny tolerance so that 0.3 of 10 transactions is 3, not 4.
/// A zero, negative or NaN support is treated as "at least one transaction".
pub fn min_count_for(n_transactions: usize, min_support: f64) -> usize {
    if n_transactions == 0 || !(min_support > 0.0) {
        return 1;
    }
    let raw = (min_support * n_transactions as f64 - 1e-9).ceil();
    if raw < 1.0 { 1 } else { raw as usize }
}

// ---------------------------------------------------------------------------------------
// FP-tree
// ---------------------------------------------------------------------------------------

const ROOT: usize = 0;
const NONE: usize = usize::MAX;

struct Node {
    /// Item rank (0 = most frequent). The root uses NONE.
    item: usize,
    count: usize,
    parent: usize,
}

/// Prefix tree of transactions plus a header table.
/// Nodes live in one Vec and refer to each other by index.
struct FpTree {
    nodes: Vec<Node>,
    /// (parent node, item) -> child node.
    children: HashMap<(usize, usize), usize>,
    /// Header table: item -> every node that holds it. BTreeMap keeps the mining order
    /// deterministic.
    header: BTreeMap<usize, Vec<usize>>,
}

impl FpTree {
    fn new() -> Self {
        Self {
            nodes: vec![Node {
                item: NONE,
                count: 0,
                parent: NONE,
            }],
            children: HashMap::new(),
            header: BTreeMap::new(),
        }
    }

    /// Inserts one path (item ranks in ascending order) with the given count.
    fn insert(&mut self, path: &[usize], count: usize) {
        let mut current = ROOT;
        for &item in path {
            let existing = self.children.get(&(current, item)).copied();
            current = match existing {
                Some(child) => {
                    self.nodes[child].count += count;
                    child
                }
                None => {
                    let child = self.nodes.len();
                    self.nodes.push(Node {
                        item,
                        count,
                        parent: current,
                    });
                    self.children.insert((current, item), child);
                    self.header.entry(item).or_default().push(child);
                    child
                }
            };
        }
    }

    fn is_empty(&self) -> bool {
        self.header.is_empty()
    }
}

/// Recursively mines `tree`. `suffix` holds the items already fixed by the callers above
/// (highest rank first). Every frequent itemset found is pushed to `out` as
/// (item ranks, count).
fn mine_tree(
    tree: &FpTree,
    suffix: &mut Vec<usize>,
    min_count: usize,
    max_len: usize,
    out: &mut Vec<(Vec<usize>, usize)>,
) {
    // Least frequent item (highest rank) first. Every itemset is then produced exactly
    // once, because a conditional tree only ever contains items of lower rank.
    for (&item, nodes) in tree.header.iter().rev() {
        let support: usize = nodes.iter().map(|&n| tree.nodes[n].count).sum();
        if support < min_count {
            continue;
        }

        suffix.push(item);
        out.push((suffix.clone(), support));

        if suffix.len() < max_len {
            // Conditional pattern base: the path above each node of `item`, weighted by
            // that node's count.
            let mut base: Vec<(Vec<usize>, usize)> = Vec::new();
            let mut counts: HashMap<usize, usize> = HashMap::new();
            for &n in nodes {
                let node_count = tree.nodes[n].count;
                let mut path: Vec<usize> = Vec::new();
                let mut p = tree.nodes[n].parent;
                while p != ROOT && p != NONE {
                    path.push(tree.nodes[p].item);
                    p = tree.nodes[p].parent;
                }
                if path.is_empty() {
                    continue;
                }
                path.reverse(); // root -> leaf, i.e. ascending rank
                for &i in &path {
                    *counts.entry(i).or_insert(0) += node_count;
                }
                base.push((path, node_count));
            }

            // Conditional FP-tree: same paths without the items that are not frequent
            // in this context.
            let mut conditional = FpTree::new();
            for (path, node_count) in &base {
                let kept: Vec<usize> = path
                    .iter()
                    .copied()
                    .filter(|i| counts.get(i).copied().unwrap_or(0) >= min_count)
                    .collect();
                if !kept.is_empty() {
                    conditional.insert(&kept, *node_count);
                }
            }

            if !conditional.is_empty() {
                mine_tree(&conditional, suffix, min_count, max_len, out);
            }
        }

        suffix.pop();
    }
}

// ---------------------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------------------

/// Finds every itemset (up to `cfg.max_itemset_len` items) that appears in at least
/// `min_count_for(transactions.len(), cfg.min_support)` transactions.
///
/// An item that appears twice in one transaction is counted once.
pub fn fp_growth<T>(transactions: &[Vec<T>], cfg: &MiningConfig) -> MiningResult<T>
where
    T: Ord + Hash + Clone,
{
    let n_transactions = transactions.len();
    let min_count = min_count_for(n_transactions, cfg.min_support);
    let empty = MiningResult {
        itemsets: Vec::new(),
        n_transactions,
        min_count,
    };
    if n_transactions == 0 || cfg.max_itemset_len == 0 {
        return empty;
    }

    // Pass 1: in how many transactions does each item appear?
    let mut freq: HashMap<&T, usize> = HashMap::new();
    for t in transactions {
        let mut unique: Vec<&T> = t.iter().collect();
        unique.sort();
        unique.dedup();
        for item in unique {
            *freq.entry(item).or_insert(0) += 1;
        }
    }

    // Keep frequent items, most frequent first (ties broken by item order so the result
    // does not depend on HashMap iteration order).
    let mut ranked: Vec<(&T, usize)> = freq.into_iter().filter(|&(_, c)| c >= min_count).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    if ranked.is_empty() {
        return empty;
    }

    let item_of: Vec<T> = ranked.iter().map(|&(t, _)| t.clone()).collect();
    let rank_of: HashMap<T, usize> = item_of
        .iter()
        .enumerate()
        .map(|(rank, t)| (t.clone(), rank))
        .collect();

    // Pass 2: build the FP-tree from the transactions, infrequent items removed.
    let mut tree = FpTree::new();
    for t in transactions {
        let mut ranks: Vec<usize> = t.iter().filter_map(|x| rank_of.get(x).copied()).collect();
        ranks.sort_unstable();
        ranks.dedup();
        if !ranks.is_empty() {
            tree.insert(&ranks, 1);
        }
    }

    // Mine.
    let mut raw: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut suffix: Vec<usize> = Vec::new();
    mine_tree(&tree, &mut suffix, min_count, cfg.max_itemset_len, &mut raw);

    let mut itemsets: Vec<FrequentItemset<T>> = raw
        .into_iter()
        .map(|(ranks, count)| {
            let mut items: Vec<T> = ranks.iter().map(|&r| item_of[r].clone()).collect();
            items.sort();
            FrequentItemset { items, count }
        })
        .collect();
    itemsets.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.items.cmp(&b.items)));

    MiningResult {
        itemsets,
        n_transactions,
        min_count,
    }
}

/// Convenience wrapper for the real pipeline: mines the output of
/// `filtering::prepare_transactions`. Items are `app_id` values only.
pub fn mine_transactions(transactions: &[Transaction], cfg: &MiningConfig) -> MiningResult<Uuid> {
    let baskets: Vec<Vec<Uuid>> = transactions
        .iter()
        .map(|t| t.items.iter().copied().collect())
        .collect();
    fp_growth(&baskets, cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use std::collections::BTreeSet;

    fn cfg(min_support: f64, max_len: usize) -> MiningConfig {
        MiningConfig {
            min_support,
            max_itemset_len: max_len,
        }
    }

    /// Reference implementation: test every subset of 0..n_items directly.
    fn brute_force(
        txs: &[Vec<u32>],
        n_items: u32,
        min_count: usize,
        max_len: usize,
    ) -> BTreeMap<Vec<u32>, usize> {
        let mut out = BTreeMap::new();
        for mask in 1u32..(1u32 << n_items) {
            let set: Vec<u32> = (0..n_items)
                .filter(|i| (mask & (1u32 << *i)) != 0)
                .collect();
            if set.len() > max_len {
                continue;
            }
            let count = txs
                .iter()
                .filter(|t| set.iter().all(|i| t.contains(i)))
                .count();
            if count >= min_count {
                out.insert(set, count);
            }
        }
        out
    }

    /// Tiny deterministic random generator so the tests need no `rand` dependency.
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

    fn as_map(result: &MiningResult<u32>) -> BTreeMap<Vec<u32>, usize> {
        result
            .itemsets
            .iter()
            .map(|s| (s.items.clone(), s.count))
            .collect()
    }

    #[test]
    fn min_count_rounds_up_and_is_at_least_one() {
        assert_eq!(min_count_for(10, 0.3), 3);
        assert_eq!(min_count_for(10, 0.25), 3);
        assert_eq!(min_count_for(10, 0.05), 1);
        assert_eq!(min_count_for(10, 0.0), 1);
        assert_eq!(min_count_for(10, f64::NAN), 1);
        assert_eq!(min_count_for(0, 0.5), 1);
        assert_eq!(min_count_for(10, 1.0), 10);
    }

    #[test]
    fn empty_input_gives_nothing() {
        let r = fp_growth::<u32>(&[], &cfg(0.1, 5));
        assert!(r.itemsets.is_empty());
        assert_eq!(r.n_transactions, 0);
    }

    #[test]
    fn known_small_dataset() {
        // Classic market-basket example; minimum count 3 of 5 transactions.
        let txs = vec![
            vec!["bread", "milk"],
            vec!["bread", "diaper", "beer", "eggs"],
            vec!["milk", "diaper", "beer", "cola"],
            vec!["bread", "milk", "diaper", "beer"],
            vec!["bread", "milk", "diaper", "cola"],
        ];
        let r = fp_growth(&txs, &cfg(0.6, 5));
        assert_eq!(r.min_count, 3);

        let got: BTreeMap<Vec<&str>, usize> = r
            .itemsets
            .iter()
            .map(|s| (s.items.clone(), s.count))
            .collect();
        let mut want: BTreeMap<Vec<&str>, usize> = BTreeMap::new();
        want.insert(vec!["bread"], 4);
        want.insert(vec!["milk"], 4);
        want.insert(vec!["diaper"], 4);
        want.insert(vec!["beer"], 3);
        want.insert(vec!["bread", "milk"], 3);
        want.insert(vec!["bread", "diaper"], 3);
        want.insert(vec!["diaper", "milk"], 3);
        want.insert(vec!["beer", "diaper"], 3);
        assert_eq!(got, want);
    }

    #[test]
    fn nothing_frequent_gives_empty_result() {
        let txs = vec![vec![1u32], vec![2], vec![3]];
        let r = fp_growth(&txs, &cfg(0.9, 5));
        assert!(r.itemsets.is_empty());
    }

    #[test]
    fn duplicate_items_in_one_transaction_count_once() {
        let txs = vec![vec![1u32, 1, 1, 2], vec![1, 2], vec![3]];
        let r = fp_growth(&txs, &cfg(0.6, 5)); // min count 2
        let got = as_map(&r);
        assert_eq!(got.get(&vec![1u32]), Some(&2));
        assert_eq!(got.get(&vec![2u32]), Some(&2));
        assert_eq!(got.get(&vec![1u32, 2]), Some(&2));
        assert!(!got.contains_key(&vec![3u32]));
    }

    #[test]
    fn max_itemset_len_limits_size() {
        let txs = vec![vec![1u32, 2, 3]; 4];
        let singles = fp_growth(&txs, &cfg(0.5, 1));
        assert_eq!(singles.itemsets.len(), 3);
        assert!(singles.itemsets.iter().all(|s| s.items.len() == 1));

        let pairs = fp_growth(&txs, &cfg(0.5, 2));
        assert_eq!(pairs.itemsets.len(), 6); // 3 singles + 3 pairs

        let all = fp_growth(&txs, &cfg(0.5, 5));
        assert_eq!(all.itemsets.len(), 7); // every non-empty subset of {1,2,3}

        assert!(fp_growth(&txs, &cfg(0.5, 0)).itemsets.is_empty());
    }

    #[test]
    fn output_is_sorted_by_count_then_items() {
        let txs = vec![vec![1u32, 2], vec![1, 2], vec![1, 3], vec![1, 3], vec![1]];
        let r = fp_growth(&txs, &cfg(0.4, 5));
        let counts: Vec<usize> = r.itemsets.iter().map(|s| s.count).collect();
        let mut sorted = counts.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        assert_eq!(counts, sorted);
        assert_eq!(r.itemsets[0].items, vec![1]); // count 5
    }

    #[test]
    fn matches_brute_force_on_random_data() {
        let n_items = 9u32;
        let mut rng = Lcg(42);
        for round in 0..20 {
            let n_tx = 20 + (rng.next() % 60) as usize;
            let txs: Vec<Vec<u32>> = (0..n_tx)
                .map(|_| {
                    let len = 1 + (rng.next() % 6) as usize;
                    (0..len)
                        .map(|_| (rng.next() % n_items as u64) as u32)
                        .collect()
                })
                .collect();

            for &support in &[0.05, 0.1, 0.2, 0.35] {
                for &max_len in &[2usize, 3, 9] {
                    let r = fp_growth(&txs, &cfg(support, max_len));
                    let want = brute_force(&txs, n_items, r.min_count, max_len);
                    assert_eq!(
                        as_map(&r),
                        want,
                        "mismatch (round {round}, support {support}, max_len {max_len})"
                    );
                }
            }
        }
    }

    #[test]
    fn mines_real_transactions_by_app_id() {
        let (code, chrome, term) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let device = Uuid::nil();
        let t0 = Utc.with_ymd_and_hms(2026, 12, 10, 9, 0, 0).unwrap();
        let tx = |items: &[Uuid]| Transaction {
            device_id: device,
            started_at: t0,
            ended_at: t0,
            items: items.iter().copied().collect::<BTreeSet<Uuid>>(),
        };
        let txs = vec![
            tx(&[code, chrome, term]),
            tx(&[code, chrome, term]),
            tx(&[code, chrome]),
            tx(&[chrome]),
        ];
        let r = mine_transactions(&txs, &cfg(0.5, 5)); // min count 2
        assert_eq!(r.n_transactions, 4);

        let mut want_items = vec![code, chrome, term];
        want_items.sort();
        let triple = r
            .itemsets
            .iter()
            .find(|s| s.items.len() == 3)
            .expect("3-app set");
        assert_eq!(triple.items, want_items);
        assert_eq!(triple.count, 2);
    }
}
