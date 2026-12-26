// suggestions.rs
//
// Quietly offers to open the apps you usually open next. It only speaks up at two moments,
// a little after you sign in to Windows and a little after you unlock it, and never more
// than three times an hour. Waking the PC alone does nothing. Nothing opens unless you press
// Yes, and a No (or no answer) silences it for two hours. Turn it off with the switch in Settings.

use crate::intelligence::insights::{self, InsightsState};
use crate::storage::audit;
use crate::storage::database::AppDatabase;
use crate::storage::policy::{is_execution_enabled, Tier};
use crate::storage::settings;
use crate::system::execution::execute_relay;
use crate::system::idle::session_locked;
use crate::system::notification::create_notification;
use crate::system::websites;
use chrono::{Local, Timelike};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;

/// How long after signing in or unlocking the notification is sent.
const LOGIN_DELAY: Duration = Duration::from_secs(60);
/// How long Yes and No keep working in the notification centre.
const ANSWER_WINDOW: Duration = Duration::from_secs(15 * 60);
const MAX_PER_HOUR: usize = 3;
const MIN_GAP: Duration = Duration::from_secs(15 * 60);
const QUIET_AFTER_NO: Duration = Duration::from_secs(2 * 3600);
/// Pause between two launches of one suggestion, so each app gets to start before the next.
const GAP_BETWEEN_LAUNCHES: Duration = Duration::from_millis(1500);
/// An app is only offered when it scores at least this share of the best one, so a
/// suggestion is never padded out with weak guesses.
const MIN_SHARE_OF_BEST: f64 = 0.5;

/// "A", "A and B", "A, B and C", "A, B and 2 more".
fn short_list(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        2 => format!("{} and {}", names[0], names[1]),
        3 => format!("{}, {} and {}", names[0], names[1], names[2]),
        n => format!("{}, {} and {} more", names[0], names[1], n - 2),
    }
}

fn full_list(names: &[String]) -> String {
    match names.len() {
        0 | 1 | 2 => short_list(names),
        n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
    }
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        // autostart passes --hidden, so this launch is a sign-in and not a manual start
        let mut pending: Option<(Instant, &str)> = std::env::args()
            .any(|a| a == "--hidden")
            .then(|| (Instant::now(), "just signed in"));
        let mut was_locked = session_locked();
        let mut shown: VecDeque<Instant> = VecDeque::new();
        let quiet_until = Arc::new(Mutex::new(Instant::now()));

        loop {
            std::thread::sleep(Duration::from_secs(5));

            let locked = session_locked();
            if was_locked && !locked {
                pending = Some((Instant::now(), "welcome back"));
            }
            was_locked = locked;

            let Some((since, reason)) = pending else { continue };
            // sign-in and unlock wait a minute
            if locked || since.elapsed() < LOGIN_DELAY {
                continue;
            }
            pending = None;

            let cfg = settings::get();
            let paused = app.state::<Arc<AtomicBool>>().load(Ordering::Relaxed);
            if cfg.consent_at.is_none() || !cfg.suggestions_enabled || paused {
                continue;
            }

            let now = Instant::now();
            while shown
                .front()
                .map_or(false, |t| now.duration_since(*t) > Duration::from_secs(3600))
            {
                shown.pop_front();
            }
            let too_soon = shown.back().map_or(false, |t| now.duration_since(*t) < MIN_GAP);
            if now < *quiet_until.lock().unwrap_or_else(|e| e.into_inner()) || shown.len() >= MAX_PER_HOUR || too_soon {
                continue;
            }

            // what usually comes next, according to the recommender
            let db = app.state::<Db>();
            let insights_state = app.state::<InsightsState>();
            let context = {
                let d = db.lock().unwrap_or_else(|e| e.into_inner());
                insights::current_context_now(&d)
            };
            // ask for a few more than needed: some may be skipped below
            if !websites::enough_data(&db.lock().unwrap_or_else(|e| e.into_inner())) {
                continue;
            }
            let max_apps = cfg.suggestion_max_apps.clamp(1, 8) as usize;
            let recs = insights_state.recommend(context, Local::now().hour() as usize, max_apps + 4);
            let best = recs.items.iter().map(|r| r.score).fold(0.0_f64, f64::max);
            let picks: Vec<(Uuid, String)> = {
                let d = db.lock().unwrap_or_else(|e| e.into_inner());
                recs.items
                    .iter()
                    .filter(|_| recs.ready)
                    // never offer the app that is already in front
                    .filter(|r| d.current.as_ref().map_or(true, |c| c.app_id != r.app.app_id))
                    .filter(|r| r.score > 0.0 && r.score >= best * MIN_SHARE_OF_BEST)
                    // a notification may only offer apps that open without a further question
                    .filter(|r| {
                        d.apps
                            .get(&r.app.app_id)
                            .and_then(|a| a.executable_path.as_deref())
                            .map(|p| matches!(is_execution_enabled(p), Tier::Allowed))
                            .unwrap_or(false)
                    })
                    .take(max_apps)
                    .map(|r| (r.app.app_id, r.app.name.clone()))
                    .collect()
            };
            if picks.is_empty() {
                continue;
            }
            let names: Vec<String> = picks.iter().map(|(_, n)| n.clone()).collect();
            let title = format!("Open {}?", short_list(&names));
            let body = format!(
                "{reason}: you often open {} around now. Nothing opens unless you click Yes.",
                if names.len() == 1 { "this".to_string() } else { full_list(&names) }
            );

            let asked = Instant::now();
            shown.push_back(asked);
            // wait on another thread, so sign-ins and unlocks are still noticed meanwhile
            let app = app.clone();
            let quiet_until = Arc::clone(&quiet_until);
            std::thread::spawn(move || {
                let db = app.state::<Db>();
                let answer = create_notification("suggestion", &title, &body, ANSWER_WINDOW).and_then(|r| r.button_id);

                if answer.as_deref() == Some("Yes") {
                    audit::log("suggestion", &format!("{} ({} apps)", title, picks.len()), "accepted");
                    for (i, (id, name)) in picks.iter().enumerate() {
                        if i > 0 {
                            std::thread::sleep(GAP_BETWEEN_LAUNCHES);
                        }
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
                    *quiet_until.lock().unwrap_or_else(|e| e.into_inner()) = asked + QUIET_AFTER_NO;
                    audit::log("suggestion", &title, "dismissed");
                }
            });
        }
    });
}
