mod analytics;
mod intelligence;
mod storage;
mod system;

use intelligence::{insights, workflows};
use storage::{database, maintenance, policy};
use system::{execution, monitor, workflow_runner};

use chrono::{DateTime, Local, Timelike, Utc};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use storage::database::{AppDatabase, AppInfo};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;

#[derive(Serialize)]
struct Status {
    paused: bool,
    current_app: Option<String>,
    current_started_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct AppTotal {
    app_id: Uuid,
    application_name: String,
    executable_name: String,
    total_secs: u64,
    sessions: u32,
}

#[derive(Serialize)]
struct UsageView {
    id: Uuid,
    app_id: Uuid,
    application_name: String,
    window_title: Option<String>,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    duration_secs: u64,
}

fn start_of_today_utc() -> DateTime<Utc> {
    Local::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(Local).earliest())
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| Utc::now() - chrono::Duration::hours(24))
}

#[tauri::command]
fn status(db: State<'_, Db>, paused: State<'_, Arc<AtomicBool>>) -> Status {
    let d = db.lock().unwrap();
    let (current_app, current_started_at) = match &d.current {
        Some(c) => (
            d.apps.get(&c.app_id).map(|a| a.application_name.clone()),
            Some(c.started_at),
        ),
        None => (None, None),
    };
    Status {
        paused: paused.load(Ordering::Relaxed),
        current_app,
        current_started_at,
    }
}

#[tauri::command]
fn today_summary(db: State<'_, Db>) -> Vec<AppTotal> {
    let d = db.lock().unwrap();
    let start = start_of_today_utc();
    let mut totals: HashMap<Uuid, (u64, u32)> = HashMap::new();

    for r in d.app_usage.iter().filter(|r| r.started_at >= start) {
        let e = totals.entry(r.app_id).or_insert((0, 0));
        e.0 += r.duration_secs;
        e.1 += 1;
    }
    // include the session that is still running
    if let Some(c) = &d.current {
        let secs = (Utc::now() - c.started_at.max(start)).num_seconds().max(0) as u64;
        let e = totals.entry(c.app_id).or_insert((0, 0));
        e.0 += secs;
        e.1 += 1;
    }

    let mut out: Vec<AppTotal> = totals
        .into_iter()
        .filter_map(|(id, (secs, n))| {
            d.apps.get(&id).map(|a| AppTotal {
                app_id: id,
                application_name: a.application_name.clone(),
                executable_name: a.executable_name.clone(),
                total_secs: secs,
                sessions: n,
            })
        })
        .collect();
    out.sort_by(|a, b| b.total_secs.cmp(&a.total_secs));
    out
}

#[tauri::command]
fn recent_usage(db: State<'_, Db>, limit: Option<usize>) -> Vec<UsageView> {
    let d = db.lock().unwrap();
    d.app_usage
        .iter()
        .rev()
        .take(limit.unwrap_or(30))
        .map(|r| UsageView {
            id: r.id,
            app_id: r.app_id,
            application_name: d
                .apps
                .get(&r.app_id)
                .map(|a| a.application_name.clone())
                .unwrap_or_else(|| "Unknown app".into()),
            window_title: r.window_title.clone(),
            started_at: r.started_at,
            ended_at: r.ended_at,
            duration_secs: r.duration_secs,
        })
        .collect()
}

#[tauri::command]
fn list_apps(db: State<'_, Db>) -> Vec<AppInfo> {
    db.lock().unwrap().apps.values().cloned().collect()
}

#[tauri::command]
async fn launch_app(handle: tauri::AppHandle, db: State<'_, Db>, app_id: Uuid) -> Result<(), String> {
    // copy what we need and release the lock before launching
    let (path, name) = {
        let d = db.lock().unwrap();
        let app = d.apps.get(&app_id).ok_or("Unknown app")?;
        (
            app.executable_path
                .clone()
                .ok_or("This app has no saved path")?,
            app.application_name.clone(),
        )
    };

    execution::execute_relay(handle, &path, Vec::new(), false)
        .await
        .map(|_| ())
        .map_err(|e| format!("Could not open {name}: {e}"))
}

#[tauri::command]
fn export_data(db: State<'_, Db>) -> Result<String, String> {
    let dest = maintenance::export_for_analysis(&db)?;
    let _ = std::process::Command::new("explorer").arg(&dest).spawn(); // opens the folder
    Ok(dest.to_string_lossy().into_owned())
}

/// Latest analysis: app combinations (association rules), suggested workspaces, persona,
/// and the held-out evaluation. Cheap: it copies the result of the hourly background job.
#[tauri::command]
fn get_insights(state: State<'_, insights::InsightsState>) -> insights::Insights {
    state.snapshot()
}

/// Asks the background job to analyse again now instead of waiting for the next hour.
#[tauri::command]
fn refresh_insights(state: State<'_, insights::InsightsState>) {
    state.request_refresh();
}

/// Apps worth opening next, given what is in use right now. `hour` (0 to 23) overrides the
/// current local hour, which the dashboard uses for its time-of-day preview.
#[tauri::command]
fn recommend_apps(
    db: State<'_, Db>,
    state: State<'_, insights::InsightsState>,
    hour: Option<u8>,
) -> insights::Recommendations {
    let context = {
        let d = db.lock().unwrap();
        insights::current_context_now(&d)
    };
    let hour = hour
        .map(|h| (h % 24) as usize)
        .unwrap_or_else(|| Local::now().hour() as usize);
    state.recommend(context, hour, 5)
}

/// Workflows built from the app combinations: what to open, in which order, and when.
#[tauri::command]
fn get_workflows(state: State<'_, workflows::WorkflowState>) -> workflows::WorkflowReport {
    state.snapshot()
}

/// Asks the background job to build the workflows again now instead of waiting for the next hour.
#[tauri::command]
fn refresh_workflows(state: State<'_, workflows::WorkflowState>) {
    state.request_refresh();
}

/// Lets one workflow start on its own at its usual time or trigger (off by default).
#[tauri::command]
fn set_workflow_auto(
    state: State<'_, workflows::WorkflowState>,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    state.set_auto_run(&id, enabled)
}

/// Opens the apps of a workflow now, in order. Apps that are already open are skipped.
#[tauri::command]
async fn run_workflow(
    handle: tauri::AppHandle,
    db: State<'_, Db>,
    state: State<'_, workflows::WorkflowState>,
    id: String,
) -> Result<workflow_runner::RunReport, String> {
    // Work out the steps and release the lock before opening anything.
    let jobs = {
        let d = db.lock().unwrap();
        let running = insights::current_context_now(&d);
        state.plan(&id, &running, &d.apps)
    }
    .ok_or("Unknown workflow")?;
    Ok(workflow_runner::run(handle, jobs).await)
}

#[tauri::command]
fn set_paused(paused: bool, flag: State<'_, Arc<AtomicBool>>) {
    flag.store(paused, Ordering::Relaxed);
}

#[tauri::command]
fn get_autostart(app: AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    let launcher = app.autolaunch();
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| e.to_string())
}

fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        // Tell the UI it is on screen again so it resumes polling and animation.
        let _ = w.emit("window-visible", true);
    }
}

/// Lets the UI ask whether the window is showing (it may have been started hidden by autostart).
#[tauri::command]
fn window_visible(app: AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(true)
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open PersonaTrace", true, None::<&str>)?;
    let toggle = MenuItem::with_id(
        app,
        "toggle",
        "Pause or resume tracking",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit and stop tracking", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &toggle, &quit])?;

    TrayIconBuilder::new()
        .icon(app.default_window_icon().unwrap().clone())
        .tooltip("PersonaTrace is running")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "toggle" => {
                let flag = app.state::<Arc<AtomicBool>>();
                let now_paused = !flag.load(Ordering::Relaxed);
                flag.store(now_paused, Ordering::Relaxed);
            }
            "quit" => app.exit(0), // runs the Exit handler below, which saves the open session
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let db: Db = Arc::new(Mutex::new(AppDatabase::create_or_load_database()));
    let device_id = database::load_or_create_device_id();
    let paused = Arc::new(AtomicBool::new(false));
    let last_rewrite = Arc::new(Mutex::new(Instant::now()));

    let monitor_db = Arc::clone(&db);
    let monitor_paused = Arc::clone(&paused);
    let exit_db = Arc::clone(&db);
    let backup_db = Arc::clone(&db);
    let insights_state = insights::InsightsState::start(Arc::clone(&db));
    let workflow_state = workflows::WorkflowState::start(Arc::clone(&db));
    let runner_state = workflow_state.clone();
    let runner_db = Arc::clone(&db);

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        // Must be registered first. A second launch stops here and wakes the first one.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_opener::init())
        .manage(db)
        .manage(paused)
        .manage(insights_state)
        .manage(workflow_state)
        .on_window_event(|window, event| {
            // Closing the window hides it. Tracking keeps running in the tray.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                // Tell the UI to stop polling and freeze animations while in the tray.
                let _ = window.emit("window-visible", false);
            }
        })
        .setup(move |app| {
            build_tray(app.handle())?;

            // The window starts hidden (see tauri.conf.json). Show it only for a normal
            // launch, not when Windows started us at sign-in with --hidden.
            if !std::env::args().any(|a| a == "--hidden") {
                show_main_window(app.handle());
            }

            // Turn on start-at-sign-in the first time an installed build runs.
            // The checkbox in the UI can switch it off, and we never re-enable it.
            #[cfg(not(debug_assertions))]
            if let Ok(dir) = app.path().app_config_dir() {
                let marker = dir.join("autostart_initialized");
                if !marker.exists() {
                    let _ = app.autolaunch().enable();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::fs::write(&marker, "1");
                }
            }

            maintenance::write_meta(device_id);
            maintenance::start_backup_thread(backup_db);
            monitor::start(monitor_db, device_id, monitor_paused, last_rewrite);
            workflow_runner::start_auto_runner(app.handle().clone(), runner_db, runner_state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            today_summary,
            recent_usage,
            set_paused,
            get_autostart,
            set_autostart,
            launch_app,
            list_apps,
            export_data,
            get_insights,
            refresh_insights,
            recommend_apps,
            window_visible,
            get_workflows,
            refresh_workflows,
            set_workflow_auto,
            run_workflow
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(move |_app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Ok(mut d) = exit_db.lock() {
                    d.close_current(device_id, Utc::now());
                    d.rewrite_apps();
                }
            }
        });
}
