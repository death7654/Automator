// settings.rs
//
// Small user settings kept in settings.json next to the data. Read from anywhere through
// `get()`, changed through `update()`, which also saves the file.

use crate::storage::database::PATH;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::{OnceLock, RwLock};

const SETTINGS_FILE: &str = "settings.json";
const MAX_LIST: usize = 200;
const MAX_ITEM_LEN: usize = 260;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// When the user accepted the consent screen. Nothing is recorded until this is set.
    pub consent_at: Option<String>,
    /// Records older than this many days are deleted. None keeps everything.
    pub retention_days: Option<u32>,
    /// Extra executables (lower case, for example "notepad.exe") whose window titles are
    /// never recorded. These add to the built-in list in policy.rs.
    pub excluded_exes: Vec<String>,
    /// Executables that are not tracked at all, on top of the built-in Windows list.
    pub untracked_exes: Vec<String>,
    /// Extra folders the launcher may start programs from, on top of Program Files etc.
    pub extra_launch_roots: Vec<String>,
    /// Allow occasional "Open these apps?" notifications.
    pub suggestions_enabled: bool,
    /// Most apps one suggestion may offer to open together (1 to 8).
    pub suggestion_max_apps: u32,
    /// Days of full-detail records kept in the CSV files. Older sessions are moved into the
    /// compact warehouse files (see warehouse.rs).
    pub hot_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            consent_at: None,
            retention_days: None,
            excluded_exes: Vec::new(),
            extra_launch_roots: Vec::new(),
            untracked_exes: Vec::new(),
            suggestions_enabled: true,
            suggestion_max_apps: 4,
            hot_days: 14,
        }
    }
}

static SETTINGS: OnceLock<RwLock<Settings>> = OnceLock::new();

fn cell() -> &'static RwLock<Settings> {
    SETTINGS.get_or_init(|| {
        let loaded = fs::read_to_string(Path::new(PATH).join(SETTINGS_FILE))
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .unwrap_or_default();
        RwLock::new(loaded)
    })
}

pub fn get() -> Settings {
    cell().read().map(|s| s.clone()).unwrap_or_default()
}

fn save(s: &Settings) -> Result<(), String> {
    let dir = Path::new(PATH);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join("settings.json.tmp");
    let json = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, dir.join(SETTINGS_FILE)).map_err(|e| e.to_string())
}

/// Applies a change, cleans the lists, and saves. Returns the new settings.
pub fn update<F: FnOnce(&mut Settings)>(change: F) -> Result<Settings, String> {
    let mut guard = cell().write().map_err(|_| "settings are locked".to_string())?;
    let mut next = guard.clone();
    change(&mut next);

    next.excluded_exes = clean_list(&next.excluded_exes, true);
    next.extra_launch_roots = clean_list(&next.extra_launch_roots, false);
    next.untracked_exes = clean_list(&next.untracked_exes, true);
    next.hot_days = next.hot_days.clamp(3, 120);
    next.suggestion_max_apps = next.suggestion_max_apps.clamp(1, 8);
    if let Some(d) = next.retention_days {
        next.retention_days = if d == 0 { None } else { Some(d.min(3650)) };
    }

    save(&next)?;
    *guard = next.clone();
    Ok(next)
}

fn clean_list(items: &[String], lowercase: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in items {
        let mut s = raw.trim().to_string();
        if s.is_empty() || s.len() > MAX_ITEM_LEN {
            continue;
        }
        if lowercase {
            s = s.to_ascii_lowercase();
        }
        if !out.contains(&s) {
            out.push(s);
        }
        if out.len() >= MAX_LIST {
            break;
        }
    }
    out
}
