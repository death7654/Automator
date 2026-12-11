use chrono::{DateTime, Local, Utc};
use csv::{Reader, Writer, WriterBuilder};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

use crate::storage::policy::is_title_redacted;

pub const PATH: &str = "C:\\Automater_Database";
const APP_USAGE_CSV_FILE: &str = "app_usage.csv";
const APP_DATABASE: &str = "apps.csv";
const ERROR_LOGS: &str = "errors.log";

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
}

/// Used so a locked apps.csv is logged once, not every 10 seconds.
static APPS_REWRITE_FAILING: AtomicBool = AtomicBool::new(false);

fn append_csv<T: Serialize>(file: &str, row: &T) -> Result<(), Box<dyn Error>> {
    let f = OpenOptions::new()
        .append(true)
        .open(Path::new(PATH).join(file))?;
    let mut w = WriterBuilder::new().has_headers(false).from_writer(f);
    w.serialize(row)?;
    w.flush()?;
    Ok(())
}

fn create_with_header(path: &Path, headers: &[&str]) {
    if let Ok(mut wtr) = Writer::from_path(path) {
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

        match Reader::from_path(directory.join(APP_DATABASE)) {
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

        match Reader::from_path(directory.join(APP_USAGE_CSV_FILE)) {
            Ok(mut rdr) => {
                for result in rdr.deserialize::<AppRow>() {
                    match result {
                        Ok(row) => database.app_usage.push(row),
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

        database
    }

    fn get_or_add_app(&mut self, name: &str, exe: &str, path: &str, now: DateTime<Utc>) -> Uuid {
        if let Some(a) = self.apps.values_mut().find(|a| a.executable_name == exe) {
            a.last_seen = now;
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
                return;
            }
        }

        // Focus changed: close the old session, start a new one
        self.close_current(device_id, now);
        if let (Some(id), Some(w)) = (app_id, win) {
            self.current = Some(Session {
                app_id: id,
                title: Some(w.title),
                started_at: now,
                last_tick: now,
                active_secs: 0,
            });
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
                Ok(_) => written += 1,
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

    /// apps.csv is small, so rewrite it fully. Written to a temp file and then renamed over
    /// the original, so a crash or power cut mid-write can never leave a half-written file.
    pub fn rewrite_apps(&self) {
        let dir = Path::new(PATH);
        let tmp = dir.join("apps.csv.tmp");
        let target = dir.join(APP_DATABASE);

        let result: Result<(), Box<dyn Error>> = (|| {
            let mut w = WriterBuilder::new().has_headers(false).from_path(&tmp)?;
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
