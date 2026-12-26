// health.rs
//
// A short summary of whether collection is working: how much data there is, when it was
// last written, whether backups run, and whether anything has gone wrong.

use crate::storage::audit;
use crate::storage::database::{self, AppDatabase, ERROR_LOGS, PATH};
use crate::storage::{maintenance, settings};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct DataHealth {
    pub collecting_since: Option<DateTime<Utc>>,
    pub last_session_end: Option<DateTime<Utc>>,
    pub sessions: usize,
    pub titles: usize,
    pub queued_rows: usize,
    pub last_backup: Option<String>,
    pub backup_folder: String,
    pub errors_total: usize,
    pub errors_recent: Vec<String>,
    pub data_bytes: u64,
    pub retention_days: Option<u32>,
    pub audit_entries: usize,
}

fn dir_size(path: &Path, depth: usize) -> u64 {
    let Ok(entries) = fs::read_dir(path) else { return 0 };
    let mut total = 0;
    for e in entries.flatten() {
        let p = e.path();
        match e.metadata() {
            Ok(m) if m.is_file() => total += m.len(),
            Ok(m) if m.is_dir() && depth > 0 => total += dir_size(&p, depth - 1),
            _ => {}
        }
    }
    total
}

pub fn collect(d: &AppDatabase) -> DataHealth {
    let errors_text = fs::read_to_string(Path::new(PATH).join(ERROR_LOGS)).unwrap_or_default();
    let error_lines: Vec<&str> = errors_text.lines().filter(|l| !l.trim().is_empty()).collect();
    let recent: Vec<String> = error_lines.iter().rev().take(5).map(|l| l.to_string()).collect();

    DataHealth {
        collecting_since: d.app_usage.first().map(|r| r.started_at),
        last_session_end: d.app_usage.last().map(|r| r.ended_at),
        sessions: d.app_usage.len(),
        titles: database::count_titles(),
        queued_rows: d.unsaved_rows.len(),
        last_backup: fs::read_to_string(Path::new(PATH).join("last_backup.txt"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        backup_folder: maintenance::backup_root().to_string_lossy().into_owned(),
        errors_total: error_lines.len(),
        errors_recent: recent,
        data_bytes: dir_size(Path::new(PATH), 3),
        retention_days: settings::get().retention_days,
        audit_entries: audit::count(),
    }
}
