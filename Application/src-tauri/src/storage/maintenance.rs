use crate::storage::database::{self, AppDatabase, PATH, log_error};
use crate::storage::settings;
use crate::storage::warehouse;
use chrono::{DateTime, Local, Utc};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;

pub const AGENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const SCHEMA_VERSION: u32 = 1; // bump only if the CSV columns ever change

const BACKUP_INTERVAL_DAYS: i64 = 7;
const BACKUPS_TO_KEEP: usize = 8;
const LAST_BACKUP_FILE: &str = "last_backup.txt";
// Optional: put a folder path in this file (another drive, or your OneDrive folder)
const BACKUP_DIR_FILE: &str = "backup_dir.txt";

const BACKUP_FILES: &[&str] = &[
    "app_usage.csv",
    "apps.csv",
    "titles.csv",
    "integrity.csv",
    "audit.csv",
    "settings.json",
    "device_id.txt",
    "meta.txt",
];
const EXPORT_FILES: &[&str] = &[
    "app_usage.csv",
    "apps.csv",
    "titles.csv",
    "integrity.csv",
    "audit.csv",
    "meta.txt",
];

// ---------- agent version ----------

/// Appends one line per start, so you can tell which build produced which rows.
pub fn write_meta(device_id: Uuid) {
    let line = format!(
        "{}, agent={}, schema={}, device={}\n",
        Utc::now().to_rfc3339(),
        AGENT_VERSION,
        SCHEMA_VERSION,
        device_id
    );
    let result = OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(PATH).join("meta.txt"))
        .and_then(|mut f| f.write_all(line.as_bytes()));
    if let Err(e) = result {
        log_error(&format!("could not write meta.txt: {}", e));
    }
}

// ---------- copying ----------

/// Copies the warehouse folder (archive files, manifest and keyword totals).
fn copy_warehouse(dest: &Path) -> Result<(), String> {
    let src = warehouse::dir();
    if !src.exists() {
        return Ok(());
    }
    let target = dest.join("warehouse");
    fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    for e in fs::read_dir(&src).map_err(|e| e.to_string())?.flatten() {
        if e.path().is_file() {
            fs::copy(e.path(), target.join(e.file_name())).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn copy_files(dest: &Path, files: &[&str]) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("create {}: {}", dest.display(), e))?;
    let mut errors = Vec::new();
    for name in files {
        let src = Path::new(PATH).join(name);
        if !src.exists() {
            continue;
        }
        if let Err(e) = fs::copy(&src, dest.join(name)) {
            errors.push(format!("{}: {}", name, e));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

// ---------- weekly backup ----------

pub fn backup_root() -> PathBuf {
    if let Ok(s) = fs::read_to_string(Path::new(PATH).join(BACKUP_DIR_FILE)) {
        let p = s.trim();
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    Path::new(PATH).join("backups")
}

fn prune_old_backups(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("backup_"))
                    .unwrap_or(false)
        })
        .collect();
    dirs.sort(); // folder names contain a sortable timestamp
    while dirs.len() > BACKUPS_TO_KEEP {
        let old = dirs.remove(0);
        let _ = fs::remove_dir_all(old);
    }
}

fn run_backup_if_due(db: &Db) {
    if !crate::storage::crypto::unlocked() {
        return;
    }
    let now = Utc::now();
    let stamp_path = Path::new(PATH).join(LAST_BACKUP_FILE);

    let due = match fs::read_to_string(&stamp_path)
        .ok()
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
    {
        Some(last) => (now - last.with_timezone(&Utc)).num_days() >= BACKUP_INTERVAL_DAYS,
        None => true,
    };
    if !due {
        return;
    }

    let root = backup_root();
    let dest = root.join(format!("backup_{}", Local::now().format("%Y-%m-%d_%H%M")));

    // Holding the lock means no append can happen mid-copy, so the copy is a clean snapshot
    let result = {
        let _guard = db.lock();
        copy_files(&dest, BACKUP_FILES).and_then(|_| copy_warehouse(&dest))
    };

    match result {
        Ok(()) => {
            let _ = fs::write(&stamp_path, now.to_rfc3339());
            prune_old_backups(&root);
        }
        // not marked as done, so it is retried an hour later
        Err(e) => log_error(&format!("weekly backup failed: {}", e)),
    }
}

/// Checks once an hour. A backup only runs once 7 days have passed since the last one,
/// so a PC that was off on the exact day still backs up the next time it is on.
pub fn start_backup_thread(db: Db) {
    std::thread::spawn(move || {
        loop {
            if !crate::storage::crypto::unlocked() {
                std::thread::sleep(Duration::from_secs(60));
                continue;
            }
            // retention: drop anything older than the limit the user chose
            if let Some(days) = settings::get().retention_days {
                if let Ok(mut d) = db.lock() {
                    if let Err(e) = d.prune_older_than(days) {
                        log_error(&format!("retention failed: {e}"));
                    }
                }
            }
            // move old sessions out of the CSV files into the warehouse
            if let Ok(mut d) = db.lock() {
                if let Err(e) = d.compact(false) {
                    log_error(&format!("archiving failed: {e}"));
                }
            }
            run_backup_if_due(&db);
            std::thread::sleep(Duration::from_secs(3600));
        }
    });
}

// ---------- export for analysis (so nobody opens the live file in Excel) ----------

pub fn export_for_analysis(db: &Db, encrypted: bool) -> Result<PathBuf, String> {
    if !crate::storage::crypto::unlocked() {
        return Err("unlock first".into());
    }
    let dest = Path::new(PATH)
        .join("exports")
        .join(format!("export_{}", Local::now().format("%Y-%m-%d_%H%M%S")));
    {
        let guard = db.lock().unwrap_or_else(|e| e.into_inner());
        copy_files(&dest, EXPORT_FILES)?;
        copy_warehouse(&dest)?;
        // one CSV with every session, archived ones included, for analysis outside the app
        database::write_rows_csv(&dest.join("app_usage_full.csv"), &guard.app_usage, encrypted)?;
        crate::storage::crypto::convert(&dest, encrypted)?;
        if encrypted {
            copy_files(&dest, &["keystore.json"])?;
        }
    }
    Ok(dest)
}

// ---------- delete my data ----------

/// Removes every export and every backup folder this app made. Returns how many were removed.
pub fn delete_exports_and_backups() -> usize {
    let mut removed = 0;

    let exports = Path::new(PATH).join("exports");
    if exports.exists() && fs::remove_dir_all(&exports).is_ok() {
        removed += 1;
    }

    if let Ok(entries) = fs::read_dir(backup_root()) {
        for e in entries.flatten() {
            let p = e.path();
            let is_backup = p.is_dir()
                && p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("backup_"))
                    .unwrap_or(false);
            if is_backup && fs::remove_dir_all(&p).is_ok() {
                removed += 1;
            }
        }
    }
    let _ = fs::remove_file(Path::new(PATH).join(LAST_BACKUP_FILE));
    removed
}

// ---------- clean up ----------

#[derive(serde::Serialize, Default)]
pub struct Cleanup {
    pub items: Vec<String>,
    pub bytes: u64,
    pub failed: Vec<String>,
}

fn size_of(p: &Path) -> u64 {
    if p.is_file() {
        return fs::metadata(p).map_or(0, |m| m.len());
    }
    fs::read_dir(p).map_or(0, |d| d.flatten().map(|e| size_of(&e.path())).sum())
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir).map_or(Vec::new(), |d| d.flatten().map(|e| e.path()).collect());
    v.sort();
    v
}

/// Removes only files known to be disposable: leftover temp files, the pre-prune copy, the
/// error log, all backups but the newest and, if asked, exports. Anything else stays.
/// With `apply` false nothing is deleted; the result lists what would be.
pub fn clean_up(root: &Path, backups: &Path, include_exports: bool, apply: bool) -> Cleanup {
    let mut doomed: Vec<PathBuf> = entries(root)
        .into_iter()
        .chain(entries(&root.join("warehouse")))
        .filter(|p| {
            let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            p.is_file() && (n.ends_with(".tmp") || n == "app_usage.csv.before-prune" || n == "errors.log")
        })
        .collect();

    let mut old: Vec<PathBuf> = entries(backups)
        .into_iter()
        .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("backup_")))
        .collect();
    old.pop(); // names are timestamps, so the last one is the newest
    doomed.extend(old);

    if include_exports {
        doomed.extend(entries(&root.join("exports")));
    }

    let mut out = Cleanup::default();
    for p in doomed {
        let size = size_of(&p);
        let name = p.strip_prefix(root).unwrap_or(&p).display().to_string();
        if apply {
            let result = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
            if result.is_err() {
                out.failed.push(name);
                continue;
            }
        }
        out.bytes += size;
        out.items.push(name);
    }
    out
}
