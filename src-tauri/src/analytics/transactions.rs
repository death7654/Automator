// transactions.rs
//
// STEP 1 of the FP-Growth pipeline: turn the raw session log (app_usage.csv rows)
// into "transactions" (baskets of apps used together).
//
// A transaction is one working window: consecutive sessions on the same device are
// grouped together until there is a quiet gap longer than `gap`. Each app is counted
// once per transaction, because FP-Growth works on sets of items, not counts.
//
// Items are app_id values only. Window titles are never read here, so the redaction
// policy in policy.rs cannot be bypassed by the mining code.
//
// This file is self-contained and not yet wired into lib.rs.

#![allow(dead_code)]

use crate::storage::database::AppRow;
use chrono::{DateTime, Duration, Utc};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Default quiet gap that closes a transaction.
pub const DEFAULT_GAP_MINUTES: i64 = 30;

/// One basket of apps used within a single working window.
#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    pub device_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    /// Unique apps in this window. BTreeSet removes duplicates and keeps a stable order.
    pub items: BTreeSet<Uuid>,
}

pub fn default_gap() -> Duration {
    Duration::minutes(DEFAULT_GAP_MINUTES)
}

/// Groups session rows into transactions.
///
/// - Rows may arrive in any order; they are sorted by device, then start time.
/// - A new transaction starts when the device changes, or when the next session begins
///   more than `gap` after the latest end time seen in the current transaction.
/// - Overlapping sessions are handled by tracking the latest `ended_at`.
pub fn build_transactions(rows: &[AppRow], gap: Duration) -> Vec<Transaction> {
    let mut sorted: Vec<&AppRow> = rows.iter().collect();
    sorted.sort_by(|a, b| {
        a.device_id
            .cmp(&b.device_id)
            .then(a.started_at.cmp(&b.started_at))
    });

    let mut out: Vec<Transaction> = Vec::new();
    let mut current: Option<Transaction> = None;

    for r in sorted {
        match current.as_mut() {
            Some(t) if t.device_id == r.device_id && r.started_at - t.ended_at <= gap => {
                t.items.insert(r.app_id);
                if r.ended_at > t.ended_at {
                    t.ended_at = r.ended_at;
                }
            }
            _ => {
                if let Some(done) = current.take() {
                    out.push(done);
                }
                let mut items = BTreeSet::new();
                items.insert(r.app_id);
                current = Some(Transaction {
                    device_id: r.device_id,
                    started_at: r.started_at,
                    ended_at: r.ended_at,
                    items,
                });
            }
        }
    }
    if let Some(done) = current {
        out.push(done);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 10, h, m, 0).unwrap()
    }

    fn row(device: Uuid, app: Uuid, start: DateTime<Utc>, mins: i64) -> AppRow {
        AppRow {
            id: Uuid::new_v4(),
            device_id: device,
            app_id: app,
            window_title: None,
            started_at: start,
            ended_at: start + Duration::minutes(mins),
            duration_secs: (mins * 60) as u64,
            active_secs: (mins * 60) as u64,
            tz_offset_min: 330,
            redacted: false,
        }
    }

    #[test]
    fn empty_input_gives_no_transactions() {
        assert!(build_transactions(&[], default_gap()).is_empty());
    }

    #[test]
    fn close_sessions_share_one_transaction_and_duplicates_collapse() {
        let d = Uuid::new_v4();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let rows = vec![
            row(d, a, t(9, 0), 10),
            row(d, b, t(9, 15), 10),
            row(d, a, t(9, 30), 5), // a again: still one item
        ];
        let tx = build_transactions(&rows, default_gap());
        assert_eq!(tx.len(), 1);
        assert_eq!(tx[0].items.len(), 2);
        assert_eq!(tx[0].started_at, t(9, 0));
        assert_eq!(tx[0].ended_at, t(9, 35));
    }

    #[test]
    fn long_gap_splits_transactions() {
        let d = Uuid::new_v4();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let rows = vec![row(d, a, t(9, 0), 10), row(d, b, t(11, 0), 10)];
        let tx = build_transactions(&rows, default_gap());
        assert_eq!(tx.len(), 2);
        assert!(tx[0].items.contains(&a) && !tx[0].items.contains(&b));
        assert!(tx[1].items.contains(&b));
    }

    #[test]
    fn gap_exactly_at_limit_stays_together() {
        let d = Uuid::new_v4();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        // a ends 09:10, b starts 09:40 -> gap is exactly 30 min
        let rows = vec![row(d, a, t(9, 0), 10), row(d, b, t(9, 40), 5)];
        assert_eq!(build_transactions(&rows, default_gap()).len(), 1);
    }

    #[test]
    fn unsorted_input_is_handled() {
        let d = Uuid::new_v4();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let rows = vec![row(d, b, t(9, 20), 5), row(d, a, t(9, 0), 10)];
        let tx = build_transactions(&rows, default_gap());
        assert_eq!(tx.len(), 1);
        assert_eq!(tx[0].started_at, t(9, 0));
    }

    #[test]
    fn long_session_keeps_window_open_for_overlapping_rows() {
        let d = Uuid::new_v4();
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        // a runs 09:00-11:00; b starts inside it; c starts 20 min after a ends
        let rows = vec![
            row(d, a, t(9, 0), 120),
            row(d, b, t(9, 30), 5),
            row(d, c, t(11, 20), 5),
        ];
        assert_eq!(build_transactions(&rows, default_gap()).len(), 1);
    }

    #[test]
    fn different_devices_never_mix() {
        let (d1, d2) = (Uuid::new_v4(), Uuid::new_v4());
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let rows = vec![row(d1, a, t(9, 0), 10), row(d2, b, t(9, 5), 10)];
        assert_eq!(build_transactions(&rows, default_gap()).len(), 2);
    }
}
