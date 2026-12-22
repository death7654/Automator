use crate::storage::database::{AppDatabase, WindowInfo};
use crate::system::appname;
use crate::system::idle::idle_seconds;
use active_win_pos_rs::get_active_window;
use chrono::Utc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub fn start(
    db: Arc<Mutex<AppDatabase>>,
    device_id: Uuid,
    paused: Arc<AtomicBool>,
    counter: Arc<Mutex<Instant>>,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));

            if paused.load(Ordering::Relaxed) {
                // Close the open session so paused time is never recorded
                if let Ok(mut d) = db.lock() {
                    d.close_current(device_id, Utc::now());
                }
                continue;
            }

            let win = get_active_window().ok().map(|w| {
                let exe_name = w
                    .process_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let exe_path = w.process_path.to_string_lossy().into_owned();
                // Electron apps often report "Electron" as their name; use their own instead
                let app_name = appname::display_name(&w.app_name, &exe_name, Some(&exe_path));
                WindowInfo {
                    app_name,
                    exe_name,
                    exe_path,
                    title: w.title,
                }
            });
            // System flyouts and the lock screen are not apps the user opened
            let win = win.filter(|w| {
                !["ShellHost.exe", "LockApp.exe"]
                    .iter()
                    .any(|n| w.exe_name.eq_ignore_ascii_case(n))
            });

            if let Ok(mut d) = db.lock() {
                d.tick(device_id, win, Utc::now(), idle_seconds());
            }

            let should_rewrite = {
                let mut last = counter.lock().unwrap();
                if last.elapsed() >= Duration::from_secs(10) {
                    *last = Instant::now();
                    true
                } else {
                    false
                }
            };

            if should_rewrite {
                if let Ok(d) = db.lock() {
                    d.rewrite_apps();
                }
            }
        }
    });
}
