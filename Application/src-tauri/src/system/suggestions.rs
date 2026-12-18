// suggestions.rs
//
// Quietly offers to open the apps you usually open next. It only speaks up at two moments,
// shortly after start-up and when you come back after being away, and never more than three
// times an hour. Nothing opens unless you press Yes, and a No (or no answer) silences it
// for two hours. Turn it off with the switch in Settings.

use crate::intelligence::insights::{self, InsightsState};
use crate::storage::audit;
use crate::storage::database::AppDatabase;
use crate::storage::settings;
use crate::system::execution::execute_relay;
use crate::system::idle::idle_seconds;
use crate::system::notification::create_notification;
use chrono::{Local, Timelike};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;

const STARTUP_DELAY: Duration = Duration::from_secs(60);
const AWAY_SECS: u64 = 300;
const BACK_SECS: u64 = 10;
const MAX_PER_HOUR: usize = 3;
const MIN_GAP: Duration = Duration::from_secs(15 * 60);
const QUIET_AFTER_NO: Duration = Duration::from_secs(2 * 3600);

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut startup_done = false;
        let mut was_away = false;
        let mut shown: VecDeque<Instant> = VecDeque::new();
        let mut quiet_until = Instant::now();

        loop {
            std::thread::sleep(Duration::from_secs(5));

            let cfg = settings::get();
            let paused = app.state::<Arc<AtomicBool>>().load(Ordering::Relaxed);
            if cfg.consent_at.is_none() || !cfg.suggestions_enabled || paused {
                was_away = false;
                continue;
            }

            let idle = idle_seconds();
            let mut reason: Option<&str> = None;
            if !startup_done && started.elapsed() >= STARTUP_DELAY && idle < 30 {
                startup_done = true;
                reason = Some("just started");
            }
            if idle >= AWAY_SECS {
                was_away = true;
            } else if was_away && idle < BACK_SECS {
                was_away = false;
                if reason.is_none() {
                    reason = Some("welcome back");
                }
            }
            let Some(reason) = reason else { continue };

            let now = Instant::now();
            while shown
                .front()
                .map_or(false, |t| now.duration_since(*t) > Duration::from_secs(3600))
            {
                shown.pop_front();
            }
            let too_soon = shown.back().map_or(false, |t| now.duration_since(*t) < MIN_GAP);
            if now < quiet_until || shown.len() >= MAX_PER_HOUR || too_soon {
                continue;
            }

            // what usually comes next, according to the recommender
            let db = app.state::<Db>();
            let insights_state = app.state::<InsightsState>();
            let context = {
                let d = db.lock().unwrap_or_else(|e| e.into_inner());
                insights::current_context_now(&d)
            };
            let recs = insights_state.recommend(context, Local::now().hour() as usize, 3);
            if !recs.ready || recs.items.is_empty() {
                continue;
            }
            let picks: Vec<(Uuid, String)> = recs
                .items
                .iter()
                .take(2)
                .map(|r| (r.app.app_id, r.app.name.clone()))
                .collect();
            let names: Vec<String> = picks.iter().map(|(_, n)| n.clone()).collect();
            let title = format!("Open {}?", names.join(" and "));
            let body = format!(
                "{reason}: you often open {} around now. Nothing opens unless you click Yes.",
                if names.len() == 1 { "this app" } else { "these apps" }
            );

            shown.push_back(Instant::now());
            let answer = create_notification(&title, &body).and_then(|r| r.button_id);

            if answer.as_deref() == Some("Yes") {
                audit::log("suggestion", &title, "accepted");
                for (id, name) in &picks {
                    let path = {
                        let d = db.lock().unwrap_or_else(|e| e.into_inner());
                        d.apps.get(id).and_then(|a| a.executable_path.clone())
                    };
                    let outcome = match path {
                        Some(p) => {
                            match tauri::async_runtime::block_on(execute_relay(app.clone(), &p, Vec::new(), false)) {
                                Ok(_) => "requested".to_string(),
                                Err(e) => e,
                            }
                        }
                        None => "no saved path".to_string(),
                    };
                    audit::log("launch", &format!("{name} (from suggestion)"), &outcome);
                }
            } else {
                quiet_until = Instant::now() + QUIET_AFTER_NO;
                audit::log("suggestion", &title, "dismissed");
            }
        }
    });
}
