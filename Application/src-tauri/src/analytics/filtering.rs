// filtering.rs
//
// STEP 2 of the FP-Growth pipeline: remove noisy sessions BEFORE transactions are built,
// so the mined rules reflect real, deliberate app usage.
//
// Read-only: this module never modifies app_usage.csv, apps.csv or any in-memory
// database. It takes slices/maps by reference and returns new Vecs.
//
// Not yet wired into lib.rs.

#![allow(dead_code)]

use crate::analytics::transactions::{Transaction, build_transactions};
use crate::storage::database::{AppInfo, AppRow};
use chrono::Duration;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Background/shell processes that are not deliberate user activity, plus this app itself.
/// Matched case-insensitively against executable_name.
pub const DEFAULT_NOISE_EXECUTABLES: &[&str] = &[
    "automator.exe",
    "lockapp.exe",
    "searchhost.exe",
    "searchapp.exe",
    "startmenuexperiencehost.exe",
    "shellexperiencehost.exe",
    "shellhost.exe",
    "textinputhost.exe",
];

#[derive(Debug, Clone)]
pub struct FilterConfig {
    /// Sessions shorter than this are flicker (alt-tab, notifications).
    pub min_duration_secs: u64,
    /// Sessions with less keyboard/mouse-active time than this are treated as idle-only.
    /// Note: passive use with no input (for example watching a video) counts as idle.
    /// Set to 0 to disable.
    pub min_active_secs: u64,
    /// Skip sessions whose window title was redacted by policy.rs (sensitive apps), so
    /// sensitive apps never appear in generated rules.
    pub exclude_redacted: bool,
    /// Lower-case executable names to ignore.
    pub noise_executables: HashSet<String>,
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            min_duration_secs: 10,
            min_active_secs: 5,
            exclude_redacted: true,
            noise_executables: DEFAULT_NOISE_EXECUTABLES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

/// How many sessions each rule removed. Useful for logging each hourly run.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct FilterStats {
    pub total: usize,
    pub kept: usize,
    pub dropped_unknown_app: usize,
    pub dropped_noise_app: usize,
    pub dropped_redacted: usize,
    pub dropped_too_short: usize,
    pub dropped_idle: usize,
}

/// Returns the sessions worth mining, plus counts of what was removed.
/// Each session is removed for the first rule it fails, so the counts add up to `total`.
pub fn filter_sessions(
    rows: &[AppRow],
    apps: &HashMap<Uuid, AppInfo>,
    cfg: &FilterConfig,
) -> (Vec<AppRow>, FilterStats) {
    let mut stats = FilterStats {
        total: rows.len(),
        ..Default::default()
    };
    let mut kept = Vec::with_capacity(rows.len());

    for r in rows {
        // A rule must be showable by name, so sessions of unknown apps are dropped.
        let Some(info) = apps.get(&r.app_id) else {
            stats.dropped_unknown_app += 1;
            continue;
        };
        if cfg
            .noise_executables
            .contains(&info.executable_name.to_lowercase())
        {
            stats.dropped_noise_app += 1;
            continue;
        }
        if cfg.exclude_redacted && r.redacted {
            stats.dropped_redacted += 1;
            continue;
        }
        if r.duration_secs < cfg.min_duration_secs {
            stats.dropped_too_short += 1;
            continue;
        }
        if r.active_secs < cfg.min_active_secs {
            stats.dropped_idle += 1;
            continue;
        }
        kept.push(r.clone());
    }

    stats.kept = kept.len();
    (kept, stats)
}

/// Step 2 then step 1: clean sessions, then group them into transactions.
/// This is the single call the hourly job will use.
pub fn prepare_transactions(
    rows: &[AppRow],
    apps: &HashMap<Uuid, AppInfo>,
    cfg: &FilterConfig,
    gap: Duration,
) -> (Vec<Transaction>, FilterStats) {
    let (clean, stats) = filter_sessions(rows, apps, cfg);
    (build_transactions(&clean, gap), stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::transactions::default_gap;
    use chrono::{DateTime, TimeZone, Utc};

    fn t(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 10, h, m, 0).unwrap()
    }

    fn app(exe: &str) -> AppInfo {
        AppInfo {
            app_id: Uuid::new_v4(),
            application_name: exe.to_string(),
            executable_name: exe.to_string(),
            executable_path: None,
            category: None,
            first_seen: t(8, 0),
            last_seen: t(8, 0),
        }
    }

    fn row(app_id: Uuid, start: DateTime<Utc>, dur: u64, active: u64, redacted: bool) -> AppRow {
        AppRow {
            id: Uuid::new_v4(),
            device_id: Uuid::nil(),
            app_id,
            window_title: None,
            started_at: start,
            ended_at: start + Duration::seconds(dur as i64),
            duration_secs: dur,
            active_secs: active,
            tz_offset_min: 330,
            redacted,
        }
    }

    fn apps_of(list: &[&AppInfo]) -> HashMap<Uuid, AppInfo> {
        list.iter().map(|a| (a.app_id, (*a).clone())).collect()
    }

    #[test]
    fn keeps_a_normal_session() {
        let code = app("Code.exe");
        let rows = vec![row(code.app_id, t(9, 0), 600, 400, false)];
        let (kept, s) = filter_sessions(&rows, &apps_of(&[&code]), &FilterConfig::default());
        assert_eq!(kept.len(), 1);
        assert_eq!(s.kept, 1);
        assert_eq!(s.total, 1);
    }

    #[test]
    fn drops_flicker_and_idle_only() {
        let code = app("Code.exe");
        let rows = vec![
            row(code.app_id, t(9, 0), 3, 3, false),      // too short
            row(code.app_id, t(9, 5), 600, 2, false),    // idle only
            row(code.app_id, t(9, 20), 600, 300, false), // good
        ];
        let (kept, s) = filter_sessions(&rows, &apps_of(&[&code]), &FilterConfig::default());
        assert_eq!(kept.len(), 1);
        assert_eq!(s.dropped_too_short, 1);
        assert_eq!(s.dropped_idle, 1);
    }

    #[test]
    fn drops_redacted_noise_and_unknown_apps() {
        let bank = app("bank.exe");
        let lock = app("LockApp.exe"); // mixed case must still match
        let code = app("Code.exe");
        let rows = vec![
            row(bank.app_id, t(9, 0), 600, 300, true),
            row(lock.app_id, t(9, 15), 600, 300, false),
            row(Uuid::new_v4(), t(9, 30), 600, 300, false), // not in apps map
            row(code.app_id, t(9, 45), 600, 300, false),
        ];
        let map = apps_of(&[&bank, &lock, &code]);
        let (kept, s) = filter_sessions(&rows, &map, &FilterConfig::default());
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].app_id, code.app_id);
        assert_eq!(s.dropped_redacted, 1);
        assert_eq!(s.dropped_noise_app, 1);
        assert_eq!(s.dropped_unknown_app, 1);
        assert_eq!(
            s.kept
                + s.dropped_redacted
                + s.dropped_noise_app
                + s.dropped_unknown_app
                + s.dropped_too_short
                + s.dropped_idle,
            s.total
        );
    }

    #[test]
    fn redacted_can_be_allowed_and_idle_check_disabled() {
        let bank = app("bank.exe");
        let rows = vec![row(bank.app_id, t(9, 0), 600, 0, true)];
        let cfg = FilterConfig {
            exclude_redacted: false,
            min_active_secs: 0,
            ..FilterConfig::default()
        };
        let (kept, _) = filter_sessions(&rows, &apps_of(&[&bank]), &cfg);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn input_is_not_modified_and_pipeline_builds_transactions() {
        let code = app("Code.exe");
        let chrome = app("chrome.exe");
        let rows = vec![
            row(code.app_id, t(9, 0), 600, 300, false),
            row(chrome.app_id, t(9, 12), 600, 300, false),
            row(chrome.app_id, t(9, 25), 2, 2, false), // flicker, removed
            row(code.app_id, t(13, 0), 600, 300, false),
        ];
        let before = rows.len();
        let map = apps_of(&[&code, &chrome]);
        let (tx, s) = prepare_transactions(&rows, &map, &FilterConfig::default(), default_gap());
        assert_eq!(rows.len(), before);
        assert_eq!(s.dropped_too_short, 1);
        assert_eq!(tx.len(), 2);
        assert_eq!(tx[0].items.len(), 2);
        assert_eq!(tx[1].items.len(), 1);
    }
}
