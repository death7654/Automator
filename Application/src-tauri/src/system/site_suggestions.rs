// site_suggestions.rs
//
// When a browser starts, offers to open the websites usually visited around this time.
// Has its own limits, so an app suggestion never blocks it. Nothing opens without a Yes.

use crate::storage::audit;
use crate::storage::database::AppDatabase;
use crate::storage::policy::{is_execution_enabled, Tier};
use crate::storage::settings;
use crate::system::idle::session_locked;
use crate::system::notification::create_notification;
use crate::system::websites;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_plugin_opener::OpenerExt;

type Db = Arc<Mutex<AppDatabase>>;

const ANSWER_WINDOW: Duration = Duration::from_secs(5 * 60);
const QUIET_AFTER_NO: Duration = Duration::from_secs(2 * 3600);

/// One launch with every address, so they open as tabs of one window.
/// Firefox and Zen need each one marked as a tab; Chromium browsers do it by default.
fn tab_args<'a>(exe: &str, urls: &[&'a str]) -> Vec<&'a str> {
    if exe == "zen.exe" || exe == "firefox.exe" {
        urls.iter().flat_map(|u| ["-new-tab", *u]).collect()
    } else {
        urls.to_vec()
    }
}

#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    process_id: u32,
    default_heap_id: usize,
    module_id: u32,
    threads: u32,
    parent_process_id: u32,
    priority: i32,
    flags: u32,
    exe_file: [u16; 260],
}

// Declared here so Cargo.toml needs no extra windows-sys feature.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
    fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

/// Names of the browsers with a running process, or None if the list couldn't be read.
fn running_browsers() -> Option<HashSet<String>> {
    const SNAP_PROCESSES: u32 = 2;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(SNAP_PROCESSES, 0);
        if snapshot == -1 {
            return None;
        }
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = std::mem::size_of::<ProcessEntry>() as u32;
        let mut found = HashSet::new();
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let len = entry.exe_file.iter().position(|&c| c == 0).unwrap_or(entry.exe_file.len());
            let name = String::from_utf16_lossy(&entry.exe_file[..len]).to_ascii_lowercase();
            if websites::is_browser(&name) {
                found.insert(name);
            }
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        Some(found)
    }
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        // browsers already running when the app starts don't count as just started
        let mut running = running_browsers();
        // a No only silences the browser it was asked about
        let quiet: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();

        loop {
            std::thread::sleep(Duration::from_secs(2));
            let Some(now_running) = running_browsers() else { continue };
            let Some(before) = running.replace(now_running.clone()) else { continue };
            if session_locked() {
                continue;
            }
            for exe in now_running.difference(&before).cloned() {
                // where that browser is installed, learnt from earlier use
                let path = {
                    let db = app.state::<Db>();
                    let d = db.lock().unwrap_or_else(|e| e.into_inner());
                    d.apps
                        .values()
                        .find(|a| a.executable_name.eq_ignore_ascii_case(&exe))
                        .and_then(|a| a.executable_path.clone())
                };

                let cfg = settings::get();
                if cfg.consent_at.is_none()
                    || !cfg.suggestions_enabled
                    || app.state::<Arc<AtomicBool>>().load(Ordering::Relaxed)
                    || quiet.lock().unwrap_or_else(|e| e.into_inner()).get(&exe).map_or(false, |t| Instant::now() < *t)
                {
                    continue;
                }

                let browsers = websites::ids_of(&app.state::<Db>().lock().unwrap_or_else(|e| e.into_inner()), &exe);
                let sites = websites::usual_sites(&browsers, 3);
                if sites.is_empty() {
                    continue;
                }

                let app = app.clone();
                let quiet = Arc::clone(&quiet);
                std::thread::spawn(move || {
                    let names = sites.iter().map(|s| s.0).collect::<Vec<_>>().join(", ");
                    let asked = Instant::now();
                    let answer = create_notification(
                        // one tag per browser, so two notifications don't replace each other
                        &format!("sites-{exe}"),
                        &format!("Open {names} in {}?", websites::browser_label(&exe)),
                        "You often visit these around now. Nothing opens unless you click Yes.",
                        ANSWER_WINDOW,
                    )
                    .and_then(|r| r.button_id);

                    if answer.as_deref() != Some("Yes") {
                        quiet.lock().unwrap_or_else(|e| e.into_inner()).insert(exe, asked + QUIET_AFTER_NO);
                        audit::log("suggestion", &names, "dismissed");
                        return;
                    }
                    let urls: Vec<&str> = sites.iter().map(|s| s.1).collect();
                    // open in the browser that was just opened, not the system default
                    let same_browser = path
                        .filter(|p| matches!(is_execution_enabled(p), Tier::Allowed))
                        .map_or(false, |p| std::process::Command::new(p).args(tab_args(&exe, &urls)).spawn().is_ok());
                    if !same_browser {
                        for (i, url) in urls.iter().enumerate() {
                            // let the first window exist, so the rest join it as tabs
                            if i > 0 {
                                std::thread::sleep(Duration::from_millis(if i == 1 { 3000 } else { 500 }));
                            }
                            if let Err(e) = app.opener().open_url(*url, None::<&str>) {
                                audit::log("launch", url, &e.to_string());
                            }
                        }
                    }
                    audit::log("suggestion", &names, "accepted");
                });
            }
        }
    });
}
