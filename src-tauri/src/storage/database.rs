use chrono::{DateTime, Local, Utc};
use csv::{Reader, Writer, WriterBuilder};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

use crate::storage::audit;
use crate::storage::integrity;
use crate::storage::policy::is_title_redacted;
use crate::storage::settings;
use crate::storage::warehouse;
use crate::system::appname;
use crate::intelligence::topics;

pub const PATH: &str = "C:\\Automater_Database";
const APP_USAGE_CSV_FILE: &str = "app_usage.csv";
const APP_DATABASE: &str = "apps.csv";
pub const ERROR_LOGS: &str = "errors.log";
pub const TITLES_CSV_FILE: &str = "titles.csv";

/// A title is only written again after this many seconds, so a title that changes every
/// second (a clock, a loading spinner) cannot flood the file.
const TITLE_MIN_GAP_SECS: i64 = 3;
const TITLE_MAX_CHARS: usize = 200;

/// Seconds without keyboard or mouse input before time stops counting as active.
const IDLE_THRESHOLD_SECS: u64 = 60;

const APP_USAGE_HEADERS: [&str; 10] = [
    "id",
    "device_id",
    "app_id",
    "window_title",
    "started_at",
    "ended_at",
    "duration_secs",
    "active_secs",
    "tz_offset_min",
    "redacted",
];
const TITLES_HEADERS: [&str; 3] = ["at", "app_id", "title"];
const APP_HEADERS: [&str; 7] = [
    "app_id",
    "application_name",
    "executable_name",
    "executable_path",
    "category",
    "first_seen",
    "last_seen",
];

/// app_usage.csv
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRow {
    pub id: Uuid,
    pub device_id: Uuid,
    pub app_id: Uuid,
    pub window_title: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_secs: u64,
    pub active_secs: u64,
    pub tz_offset_min: i16,
    pub redacted: bool,
}

/// apps.csv
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub app_id: Uuid,
    pub application_name: String,
    pub executable_name: String, // unique key
    pub executable_path: Option<String>,
    pub category: Option<String>,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
}

/// titles.csv: one line each time the title of the focused window changes, so a long
/// browser session keeps every page title and not only the first one.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleRow {
    pub at: DateTime<Utc>,
    pub app_id: Uuid,
    pub title: String,
}

/// Remembers what was last written to titles.csv for the session in progress.
#[derive(Debug, Clone)]
pub struct TitleTrack {
    pub app_id: Uuid,
    pub redact: bool,
    pub last_title: String,
    pub last_at: DateTime<Utc>,
}

/// What the monitor thread reads from the OS each second.
pub struct WindowInfo {
    pub app_name: String,
    pub exe_name: String,
    pub exe_path: String,
    pub title: String,
}

/// The usage session currently in progress (not written to CSV until it ends).
#[derive(Debug, Clone)]
pub struct Session {
    pub app_id: Uuid,
    pub title: Option<String>,
    pub started_at: DateTime<Utc>,
    pub last_tick: DateTime<Utc>,
    pub active_secs: u64,
}

#[derive(Debug, Default, Clone)]
pub struct AppDatabase {
    pub app_usage: Vec<AppRow>,
    pub apps: HashMap<Uuid, AppInfo>,
    pub current: Option<Session>,
    /// Rows waiting for app_usage.csv to become writable (for example while Excel has it open).
    pub unsaved_rows: Vec<AppRow>,
    flush_failing: bool,
    /// Hash of the newest line in integrity.csv (see integrity.rs).
    pub chain_tip: String,
    title_track: Option<TitleTrack>,
    /// How many rows at the start of `app_usage` come from the warehouse (older than the
    /// CSV files). The rest of the list is what app_usage.csv holds.
    pub cold_len: usize,
    /// The CSV files still contain rows that were already archived; clean up when possible.
    hot_dirty: bool,
}

/// What one compaction moved into the warehouse.
#[derive(Debug, Clone)]
pub struct CompactSummary {
    pub rows: usize,
    pub bytes: u64,
    pub file: String,
    pub titles_folded: usize,
}

/// Compaction waits until at least this many old rows, or a week of them, have piled up.
const COMPACT_MIN_ROWS: usize = 1500;
const COMPACT_MIN_SPAN_DAYS: i64 = 7;

/// Used so a locked apps.csv is logged once, not every 10 seconds.
static APPS_REWRITE_FAILING: AtomicBool = AtomicBool::new(false);
static TITLES_FAILING: AtomicBool = AtomicBool::new(false);

fn clean_title(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ")
        .trim()
        .chars()
        .take(TITLE_MAX_CHARS)
        .collect()
}

fn append_title(at: DateTime<Utc>, app_id: Uuid, title: &str) {
    let row = TitleRow {
        at,
        app_id,
        title: title.to_string(),
    };
    match append_csv(TITLES_CSV_FILE, &row) {
        Ok(_) => TITLES_FAILING.store(false, Ordering::Relaxed),
        Err(e) => {
            if !TITLES_FAILING.swap(true, Ordering::Relaxed) {
                log_error(&format!("could not write titles.csv: {}", e));
            }
        }
    }
}

/// Writes rows to a CSV file with the usual header (used for the full export).
pub fn write_rows_csv(path: &Path, rows: &[AppRow], encrypted: bool) -> Result<(), String> {
    let mut w = WriterBuilder::new()
        .has_headers(false)
        .from_writer(Vec::new());
    w.write_record(APP_USAGE_HEADERS).map_err(|e| e.to_string())?;
    for r in rows {
        w.serialize(r).map_err(|e| e.to_string())?;
    }
    let bytes = w.into_inner().map_err(|e| e.to_string())?;
    crate::storage::crypto::write_as(path, &bytes, encrypted).map_err(|e| e.to_string())
}

/// Replaces the usage file with exactly these rows. Written to a temp file and renamed.
pub fn rewrite_usage_file(rows: &[AppRow]) -> Result<(), String> {
    let dir = Path::new(PATH);
    let tmp = dir.join("app_usage.csv.tmp");
    {
        let mut w = crate::storage::crypto::writer(&tmp)
            .map_err(|e| e.to_string())?;
        w.write_record(APP_USAGE_HEADERS).map_err(|e| e.to_string())?;
        for r in rows {
            w.serialize(r).map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, dir.join(APP_USAGE_CSV_FILE)).map_err(|e| e.to_string())
}

/// Reads the usage file from disk, skipping lines that cannot be parsed.
pub fn read_usage_from_disk() -> Vec<AppRow> {
    let Ok(mut rdr) = crate::storage::crypto::csv_reader(&Path::new(PATH).join(APP_USAGE_CSV_FILE), false) else {
        return Vec::new();
    };
    rdr.deserialize::<AppRow>().filter_map(|r| r.ok()).collect()
}

fn rewrite_titles_file(rows: &[TitleRow]) -> Result<(), String> {
    let dir = Path::new(PATH);
    let tmp = dir.join("titles.csv.tmp");
    {
        let mut w = crate::storage::crypto::writer(&tmp)
            .map_err(|e| e.to_string())?;
        w.write_record(TITLES_HEADERS).map_err(|e| e.to_string())?;
        for r in rows {
            w.serialize(r).map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, dir.join(TITLES_CSV_FILE)).map_err(|e| e.to_string())
}

/// Changes whenever titles.csv does, so readers can tell when to parse it again.
pub fn titles_stamp() -> Option<(std::time::SystemTime, u64)> {
    let meta = fs::metadata(Path::new(PATH).join(TITLES_CSV_FILE)).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

pub fn read_titles_from_disk() -> Vec<TitleRow> {
    let Ok(mut rdr) = crate::storage::crypto::csv_reader(&Path::new(PATH).join(TITLES_CSV_FILE), false) else {
        return Vec::new();
    };
    rdr.deserialize::<TitleRow>().filter_map(|r| r.ok()).collect()
}

pub fn count_titles() -> usize {
    read_titles_from_disk().len()
}

fn append_csv<T: Serialize>(file: &str, row: &T) -> Result<(), Box<dyn Error>> {
    let f = OpenOptions::new()
        .append(true)
        .open(Path::new(PATH).join(file))?;
    let mut w = WriterBuilder::new().has_headers(false).from_writer(crate::storage::crypto::Sealed::new(f));
    w.serialize(row)?;
    w.flush()?;
    Ok(())
}

fn create_with_header(path: &Path, headers: &[&str]) {
    if let Ok(mut wtr) = crate::storage::crypto::writer(&path) {
        let _ = wtr.write_record(headers);
        let _ = wtr.flush();
    }
}

pub fn log_error(e: &str) {
    let file_path = Path::new(PATH).join(ERROR_LOGS);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file_path);

    match file {
        Ok(mut f) => {
            let _ = writeln!(f, "{}, {}", Utc::now(), e);
        }
        Err(e) => {
            eprintln!("Error, {e}");
        }
    }
}

impl AppDatabase {
    pub fn create_or_load_database() -> Self {
        let mut database = Self::default();
        let directory = Path::new(PATH);
        let _ = fs::create_dir_all(directory);
        if !crate::storage::crypto::unlocked() {
            return database; // touch nothing until the key is available
        }

        match crate::storage::crypto::csv_reader(&directory.join(APP_DATABASE), false) {
            Ok(mut rdr) => {
                for result in rdr.deserialize::<AppInfo>() {
                    match result {
                        Ok(info) => {
                            database.apps.insert(info.app_id, info);
                        }
                        Err(e) => {
                            println!("Error reading app row: {}", e);
                            log_error(&e.to_string());
                        }
                    }
                }
            }
            Err(e) => {
                println!("apps file not found. Creating....");
                create_with_header(&directory.join(APP_DATABASE), &APP_HEADERS);
                let msg = "Cannot Find App Session File. Creating File... Error Msg: ".to_owned()
                    + &e.to_string();
                log_error(&msg);
            }
        }

        // apps recorded under a framework name such as "Electron" get a proper name
        for a in database.apps.values_mut() {
            if appname::is_generic(&a.application_name) {
                a.application_name = appname::better_name(&a.executable_name, a.executable_path.as_deref());
            }
        }

        let mut hot_rows: Vec<AppRow> = Vec::new();
        match crate::storage::crypto::csv_reader(&directory.join(APP_USAGE_CSV_FILE), false) {
            Ok(mut rdr) => {
                for result in rdr.deserialize::<AppRow>() {
                    match result {
                        Ok(row) => hot_rows.push(row),
                        Err(e) => {
                            println!("Error reading app usage row: {}", e);
                            let msg = "Error Reading App Usage Rows: ".to_owned() + &e.to_string();
                            log_error(&msg);
                        }
                    }
                }
            }
            Err(e) => {
                println!("app usage file not found. Creating....");
                create_with_header(&directory.join(APP_USAGE_CSV_FILE), &APP_USAGE_HEADERS);
                let msg = "Cannot Find App Usage File. Creating File... Error Msg: ".to_owned()
                    + &e.to_string();
                log_error(&msg);
            }
        }

        if !directory.join(TITLES_CSV_FILE).exists() {
            create_with_header(&directory.join(TITLES_CSV_FILE), &TITLES_HEADERS);
        }

        // Older sessions live in the warehouse; the CSV files hold the recent ones.
        let archive = warehouse::load_all();
        for problem in &archive.problems {
            log_error(problem);
        }
        let archived_keys: HashSet<(Uuid, i64)> = archive
            .rows
            .iter()
            .map(|r| (r.app_id, r.started_at.timestamp_millis()))
            .collect();
        database.cold_len = archive.rows.len();
        database.app_usage = archive.rows;
        let mut leftovers = 0usize;
        for r in hot_rows {
            // a row in both places means a clean-up was interrupted: the archive wins
            if archived_keys.contains(&(r.app_id, r.started_at.timestamp_millis())) {
                leftovers += 1;
            } else {
                database.app_usage.push(r);
            }
        }
        if leftovers > 0 {
            if let Err(e) = database.cleanup_hot_files() {
                log_error(&format!("could not finish an interrupted archive clean-up: {e}"));
                database.hot_dirty = true;
            }
        }

        database.chain_tip = integrity::reconcile(&database.app_usage[database.cold_len..]);

        if let Some(days) = settings::get().retention_days {
            if let Err(e) = database.prune_older_than(days) {
                log_error(&format!("retention at start-up failed: {e}"));
            }
        }

        database
    }

    fn get_or_add_app(&mut self, name: &str, exe: &str, path: &str, now: DateTime<Utc>) -> Uuid {
        if let Some(a) = self.apps.values_mut().find(|a| a.executable_name == exe) {
            a.last_seen = now;
            // an app first stored as "Electron" gets its real name as soon as it is seen again
            if appname::is_generic(&a.application_name) && !appname::is_generic(name) {
                a.application_name = name.to_string();
            }
            return a.app_id;
        }
        let info = AppInfo {
            app_id: Uuid::new_v4(),
            application_name: name.to_string(),
            executable_name: exe.to_string(),
            executable_path: Some(path.to_string()),
            category: None,
            first_seen: now,
            last_seen: now,
        };
        let id = info.app_id;
        if let Err(e) = append_csv(APP_DATABASE, &info) {
            println!("failed to save app: {}", e);
            let msg = "Failed to save APP: ".to_owned() + &e.to_string();
            log_error(&msg);
        }
        self.apps.insert(id, info);
        id
    }

    /// Call once per second with the current foreground window (None if there isn't one)
    /// and the seconds since the last keyboard or mouse input.
    pub fn tick(
        &mut self,
        device_id: Uuid,
        win: Option<WindowInfo>,
        now: DateTime<Utc>,
        idle_secs: u64,
    ) {
        self.flush_unsaved(); // cheap when nothing is queued

        // Sleep/lock gap: end the session at the last tick we saw
        if let Some(last) = self.current.as_ref().map(|c| c.last_tick) {
            if (now - last).num_seconds() > 10 {
                self.close_current(device_id, last);
            }
        }

        let app_id = win
            .as_ref()
            .map(|w| self.get_or_add_app(&w.app_name, &w.exe_name, &w.exe_path, now));

        // Same app still focused: extend the session, counting active time only
        // while the user has recently touched the keyboard or mouse
        if let (Some(c), Some(id)) = (self.current.as_mut(), app_id) {
            if c.app_id == id {
                let dt = (now - c.last_tick).num_seconds().max(0) as u64;
                if idle_secs < IDLE_THRESHOLD_SECS {
                    c.active_secs += dt;
                }
                c.last_tick = now;

                // Keep a trail of title changes (tabs, documents) for this session.
                if let (Some(t), Some(w)) = (self.title_track.as_mut(), win.as_ref()) {
                    if t.app_id == id && !t.redact {
                        let title = clean_title(&w.title);
                        if !title.is_empty()
                            && title != t.last_title
                            && (now - t.last_at).num_seconds() >= TITLE_MIN_GAP_SECS
                        {
                            append_title(now, id, &title);
                            t.last_title = title;
                            t.last_at = now;
                        }
                    }
                }
                return;
            }
        }

        // Focus changed: close the old session, start a new one
        self.close_current(device_id, now);
        if let (Some(id), Some(w)) = (app_id, win) {
            let redact = is_title_redacted(&w.exe_name);
            let title = clean_title(&w.title);
            if !redact && !title.is_empty() {
                append_title(now, id, &title);
            }
            self.title_track = Some(TitleTrack {
                app_id: id,
                redact,
                last_title: title,
                last_at: now,
            });
            self.current = Some(Session {
                app_id: id,
                title: Some(w.title),
                started_at: now,
                last_tick: now,
                active_secs: 0,
            });
        } else {
            self.title_track = None;
        }
    }

    pub fn close_current(&mut self, device_id: Uuid, end: DateTime<Utc>) {
        let Some(s) = self.current.take() else { return };

        let dur = (end - s.started_at).num_seconds();
        if dur < 1 {
            return; // ignore sub-second flickers
        }
        let dur = dur as u64;

        // Look up the executable name to decide whether the title must be hidden
        let window_title_redacted = match self.apps.get(&s.app_id) {
            Some(info) => is_title_redacted(&info.executable_name),
            None => false,
        };

        let window_title: Option<String> = if window_title_redacted {
            Some(String::from("Redacted"))
        } else {
            s.title
        };

        let row = AppRow {
            id: Uuid::new_v4(),
            device_id,
            app_id: s.app_id,
            window_title,
            started_at: s.started_at,
            ended_at: end,
            duration_secs: dur,
            active_secs: s.active_secs.min(dur), // can never exceed the session length
            tz_offset_min: (Local::now().offset().local_minus_utc() / 60) as i16,
            redacted: window_title_redacted,
        };

        // Queue first, then write. If the file is locked the row stays queued and is retried.
        self.unsaved_rows.push(row.clone());
        self.flush_unsaved();
        self.app_usage.push(row);
    }

    /// Writes any rows that could not be saved earlier, oldest first.
    pub fn flush_unsaved(&mut self) {
        if self.unsaved_rows.is_empty() {
            return;
        }
        let mut written = 0;
        for row in &self.unsaved_rows {
            match append_csv(APP_USAGE_CSV_FILE, row) {
                Ok(_) => {
                    written += 1;
                    match integrity::append(row, &self.chain_tip) {
                        Ok(h) => self.chain_tip = h,
                        Err(e) => log_error(&format!("could not extend integrity log: {e}")),
                    }
                }
                Err(e) => {
                    if !self.flush_failing {
                        log_error(&format!("usage file not writable, queuing rows: {}", e));
                        self.flush_failing = true;
                    }
                    break; // keep the rest queued, retry on the next tick
                }
            }
        }
        self.unsaved_rows.drain(..written);
        if self.unsaved_rows.is_empty() && self.flush_failing {
            self.flush_failing = false;
            log_error("usage file writable again, queued rows saved");
        }
    }

    /// Deletes everything older than `days`: archived sessions and keyword totals as well as
    /// the CSV files. The integrity chain restarts over what is kept. Returns how many
    /// sessions were removed.
    pub fn prune_older_than(&mut self, days: u32) -> Result<usize, String> {
        let cutoff = Utc::now() - chrono::Duration::days(days as i64);

        // the warehouse first; memory follows because both are in time order
        let cold_removed = warehouse::prune_older_than(cutoff)?;
        let n = self.app_usage[..self.cold_len]
            .iter()
            .take_while(|r| r.ended_at < cutoff)
            .count();
        if n > 0 {
            self.app_usage.drain(..n);
            self.cold_len -= n;
        }

        let kept: Vec<AppRow> = self.app_usage[self.cold_len..]
            .iter()
            .filter(|r| r.ended_at >= cutoff)
            .cloned()
            .collect();
        let removed = (self.app_usage.len() - self.cold_len) - kept.len();

        let titles = read_titles_from_disk();
        let kept_titles: Vec<TitleRow> = titles.iter().filter(|t| t.at >= cutoff).cloned().collect();
        let titles_removed = titles.len() - kept_titles.len();

        if removed == 0 && titles_removed == 0 {
            if cold_removed > 0 {
                audit::log(
                    "retention",
                    &format!("removed {cold_removed} archived sessions older than {days} days"),
                    "ok",
                );
            }
            return Ok(cold_removed);
        }

        // One safety copy in case a line could not be read earlier and is about to be dropped.
        let usage_path = Path::new(PATH).join(APP_USAGE_CSV_FILE);
        let _ = fs::copy(&usage_path, Path::new(PATH).join("app_usage.csv.before-prune"));

        rewrite_usage_file(&kept)?;
        rewrite_titles_file(&kept_titles)?;
        self.chain_tip = integrity::rebuild(&kept)?;
        self.unsaved_rows.clear(); // queued rows are already part of app_usage
        self.app_usage.truncate(self.cold_len);
        self.app_usage.extend(kept);

        audit::log(
            "retention",
            &format!(
                "removed {} sessions and {titles_removed} titles older than {days} days",
                removed + cold_removed
            ),
            "ok",
        );
        Ok(removed + cold_removed)
    }

    /// Moves sessions older than `hot_days` out of the CSV files into the warehouse, and
    /// turns the titles from that period into keyword totals. Does nothing until there is
    /// enough to move (about a week, or 1500 sessions) unless `force` is set.
    pub fn compact(&mut self, force: bool) -> Result<Option<CompactSummary>, String> {
        if self.hot_dirty && self.cleanup_hot_files().is_ok() {
            self.hot_dirty = false;
        }

        let hot_days = settings::get().hot_days;
        let cutoff = Utc::now() - chrono::Duration::days(hot_days as i64);
        let n = self.app_usage[self.cold_len..]
            .iter()
            .take_while(|r| r.ended_at < cutoff)
            .count();
        if n == 0 {
            return Ok(None);
        }
        let end = self.cold_len + n;
        let first = self.app_usage[self.cold_len].started_at;
        let last = self.app_usage[end - 1].ended_at;
        if !force && n < COMPACT_MIN_ROWS && (last - first) < chrono::Duration::days(COMPACT_MIN_SPAN_DAYS) {
            return Ok(None);
        }

        // 1. keyword totals from the titles that are about to go (safe to repeat: see folded_until)
        let all_titles = read_titles_from_disk();
        let mut store = warehouse::read_terms();
        let folded_from = store.folded_until;
        let to_fold: Vec<&TitleRow> = all_titles
            .iter()
            .filter(|t| t.at < cutoff && folded_from.map_or(true, |f| t.at >= f))
            .collect();
        let titles_folded = to_fold.len();
        let weighed = topics::weigh_titles(&to_fold, &self.app_usage[self.cold_len..end], &self.apps);
        topics::fold(&mut store, weighed);
        store.folded_until = Some(cutoff);
        warehouse::write_terms(&store)?;

        // 2. the sessions themselves
        let mut rows: Vec<AppRow> = self.app_usage[self.cold_len..end].to_vec();
        warehouse::trim_titles(&mut rows);
        let info = warehouse::archive_rows(&rows, cutoff)?;

        // 3. from here on the archive owns these rows; memory looks like a reload would
        for (slot, r) in self.app_usage[self.cold_len..end].iter_mut().zip(rows) {
            *slot = r;
        }
        self.cold_len = end;

        // 4. the CSV files keep only the recent part
        let remaining: Vec<AppRow> = self.app_usage[self.cold_len..].to_vec();
        let remaining_titles: Vec<TitleRow> = all_titles.into_iter().filter(|t| t.at >= cutoff).collect();
        match rewrite_usage_file(&remaining) {
            Ok(()) => {
                self.unsaved_rows.clear(); // queued rows are inside `remaining`
                let titles_result = rewrite_titles_file(&remaining_titles);
                let chain_result = integrity::rebuild(&remaining);
                match (titles_result, chain_result) {
                    (Ok(()), Ok(tip)) => self.chain_tip = tip,
                    (t, c) => {
                        self.hot_dirty = true;
                        log_error(&format!(
                            "archive clean-up incomplete: {:?} {:?}",
                            t.err(),
                            c.err()
                        ));
                    }
                }
            }
            Err(e) => {
                self.hot_dirty = true;
                log_error(&format!("archive clean-up incomplete: {e}"));
            }
        }

        warehouse::log_summary(&info, titles_folded);
        Ok(Some(CompactSummary {
            rows: info.rows,
            bytes: info.bytes,
            file: info.file,
            titles_folded,
        }))
    }

    /// Rewrites the CSV files from memory so they hold exactly the recent rows.
    fn cleanup_hot_files(&mut self) -> Result<(), String> {
        let hot: Vec<AppRow> = self.app_usage[self.cold_len..].to_vec();
        rewrite_usage_file(&hot)?;
        self.unsaved_rows.clear();
        if let Some(until) = warehouse::archived_until() {
            let titles: Vec<TitleRow> = read_titles_from_disk().into_iter().filter(|t| t.at >= until).collect();
            rewrite_titles_file(&titles)?;
        }
        self.chain_tip = integrity::rebuild(&hot)?;
        Ok(())
    }

    /// Wipes all recorded activity: sessions, titles and the integrity chain.
    /// The list of known apps and the settings are kept.
    pub fn delete_all_activity(&mut self) -> Result<(), String> {
        warehouse::delete_all()?;
        self.cold_len = 0;
        self.hot_dirty = false;
        self.app_usage.clear();
        self.unsaved_rows.clear();
        self.current = None;
        self.title_track = None;
        rewrite_usage_file(&[])?;
        rewrite_titles_file(&[])?;
        self.chain_tip = integrity::rebuild(&[])?;
        let _ = fs::remove_file(Path::new(PATH).join("app_usage.csv.before-prune"));
        Ok(())
    }

    /// Accepts the usage file as it is now and starts a new integrity chain over it.
    /// Used after an alert has been looked into.
    pub fn rebaseline_integrity(&mut self) -> Result<usize, String> {
        let rows = read_usage_from_disk();
        self.chain_tip = integrity::rebuild(&rows)?;
        audit::log(
            "integrity",
            &format!("integrity chain re-baselined over {} rows", rows.len()),
            "ok",
        );
        Ok(rows.len())
    }

    /// apps.csv is small, so rewrite it fully. Written to a temp file and then renamed over
    /// the original, so a crash or power cut mid-write can never leave a half-written file.
    pub fn rewrite_apps(&self) {
        let dir = Path::new(PATH);
        let tmp = dir.join("apps.csv.tmp");
        let target = dir.join(APP_DATABASE);

        let result: Result<(), Box<dyn Error>> = (|| {
            let mut w = crate::storage::crypto::writer(&tmp)?;
            w.write_record(APP_HEADERS)?;
            for a in self.apps.values() {
                w.serialize(a)?;
            }
            w.flush()?;
            drop(w);
            fs::rename(&tmp, &target)?; // replaces the old file in one step
            Ok(())
        })();

        match result {
            Ok(_) => APPS_REWRITE_FAILING.store(false, Ordering::Relaxed),
            Err(e) => {
                if !APPS_REWRITE_FAILING.swap(true, Ordering::Relaxed) {
                    log_error(&format!("could not rewrite apps.csv: {}", e));
                }
            }
        }
    }
}

/// Generated once, then reused, so every row from this machine shares an ID.
pub fn load_or_create_device_id() -> Uuid {
    let p = Path::new(PATH).join("device_id.txt");
    if let Ok(s) = fs::read_to_string(&p) {
        if let Ok(id) = Uuid::parse_str(s.trim()) {
            return id;
        }
    }
    let id = Uuid::new_v4();
    let _ = fs::write(&p, id.to_string());
    id
}
