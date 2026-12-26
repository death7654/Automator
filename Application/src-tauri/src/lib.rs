mod analytics;
mod forensics;
mod intelligence;
mod storage;
mod system;

use intelligence::{insights, topics};
use forensics::{anomaly, health, report};
use storage::{audit, database, integrity, maintenance, settings, warehouse};
use system::{execution, icons, idle, monitor, notification, suggestions};

use chrono::{DateTime, Local, Timelike, Utc};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use storage::database::{AppDatabase, AppInfo};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;

#[derive(Serialize)]
struct Status {
    idle_secs: u64,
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
    /// Bar length, relative to the most used app
    bar_pct: u32,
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
        idle_secs: idle::idle_seconds(),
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
                bar_pct: 0,
            })
        })
        .collect();
    out.sort_by(|a, b| b.total_secs.cmp(&a.total_secs));
    let max = out.first().map_or(1, |a| a.total_secs.max(1));
    for a in &mut out {
        a.bar_pct = ((a.total_secs * 100 + max / 2) / max).max(2) as u32;
    }
    out
}

fn usage_view(d: &AppDatabase, r: &database::AppRow) -> UsageView {
    UsageView {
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
    }
}

#[tauri::command]
fn recent_usage(db: State<'_, Db>, limit: Option<usize>) -> Vec<UsageView> {
    let d = db.lock().unwrap();
    d.app_usage.iter().rev().take(limit.unwrap_or(30)).map(|r| usage_view(&d, r)).collect()
}

/// Every local day with recorded sessions (archived ones included), newest first.
#[tauri::command]
fn usage_days(db: State<'_, Db>) -> Vec<String> {
    let d = db.lock().unwrap_or_else(|e| e.into_inner());
    let days: std::collections::BTreeSet<chrono::NaiveDate> = d
        .app_usage
        .iter()
        .map(|r| r.started_at.with_timezone(&Local).date_naive())
        .collect();
    days.into_iter().rev().map(|day| day.to_string()).collect()
}

/// The sessions that started on one local day ("YYYY-MM-DD"), newest first.
#[tauri::command]
fn usage_on_day(db: State<'_, Db>, day: String) -> Result<Vec<UsageView>, String> {
    let day: chrono::NaiveDate = day.parse().map_err(|_| "Invalid date".to_string())?;
    let d = db.lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<UsageView> = d
        .app_usage
        .iter()
        .filter(|r| r.started_at.with_timezone(&Local).date_naive() == day)
        .map(|r| usage_view(&d, r))
        .collect();
    out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    Ok(out)
}

/// Opens a website in the default browser. Only plain web addresses are accepted.
#[tauri::command]
fn open_website(app: AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let lower = url.to_ascii_lowercase();
    let web = lower.starts_with("https://") || lower.starts_with("http://");
    if !web || url.len() > 2048 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Only http and https addresses can be opened".to_string());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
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

    let result = execution::execute_relay(handle, &path, Vec::new(), false).await;
    match &result {
        Ok(_) => audit::log("launch", &format!("{name} ({path})"), "requested"),
        Err(e) => audit::log("launch", &format!("{name} ({path})"), e),
    }
    result
        .map(|_| ())
        .map_err(|e| format!("Could not open {name}: {e}"))
}

#[tauri::command]
fn export_data(db: State<'_, Db>, encrypted: Option<bool>) -> Result<String, String> {
    let dest = maintenance::export_for_analysis(&db, encrypted.unwrap_or(true))?;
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

#[tauri::command]
fn set_paused(paused: bool, flag: State<'_, Arc<AtomicBool>>) -> Result<(), String> {
    if !paused && settings::get().consent_at.is_none() {
        return Err("Read and accept the consent screen before tracking starts.".to_string());
    }
    flag.store(paused, Ordering::Relaxed);
    audit::log("tracking", if paused { "paused" } else { "resumed" }, "ok");
    Ok(())
}

// ---------------------------------------------------------------- consent and settings

#[tauri::command]
fn get_settings() -> settings::Settings {
    settings::get()
}

#[tauri::command]
fn accept_consent(
    app: AppHandle,
    flag: State<'_, Arc<AtomicBool>>,
    start_at_sign_in: bool,
) -> Result<settings::Settings, String> {
    let next = settings::update(|s| s.consent_at = Some(Utc::now().to_rfc3339()))?;
    let launcher = app.autolaunch();
    let _ = if start_at_sign_in { launcher.enable() } else { launcher.disable() };
    flag.store(false, Ordering::Relaxed);
    audit::log(
        "consent",
        &format!("accepted; start at sign-in: {start_at_sign_in}"),
        "tracking started",
    );
    Ok(next)
}

#[tauri::command]
fn set_retention(db: State<'_, Db>, days: Option<u32>) -> Result<settings::Settings, String> {
    let next = settings::update(|s| s.retention_days = days)?;
    audit::log(
        "settings",
        &format!("retention set to {:?} days", next.retention_days),
        "ok",
    );
    if let Some(d) = next.retention_days {
        let mut guard = db.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune_older_than(d)?;
    }
    Ok(next)
}

#[tauri::command]
fn set_excluded(list: Vec<String>) -> Result<settings::Settings, String> {
    let next = settings::update(|s| s.excluded_exes = list)?;
    audit::log("settings", &format!("{} extra apps excluded from titles", next.excluded_exes.len()), "ok");
    Ok(next)
}

#[tauri::command]
fn set_untracked(list: Vec<String>) -> Result<settings::Settings, String> {
    settings::update(|s| s.untracked_exes = list)
}

#[tauri::command]
fn security_status() -> storage::crypto::Status {
    storage::crypto::status()
}

#[tauri::command]
fn unlock(db: State<'_, Db>, password: String) -> Result<(), String> {
    let mut d = db.lock().unwrap_or_else(|e| e.into_inner());
    if storage::crypto::unlocked() {
        return Ok(());
    }
    storage::crypto::unlock(Some(&password))?;
    *d = AppDatabase::create_or_load_database();
    Ok(())
}

#[tauri::command]
fn set_encryption(db: State<'_, Db>, on: bool) -> Result<(), String> {
    let _d = db.lock().unwrap_or_else(|e| e.into_inner()); // no writes while converting
    storage::crypto::set_encrypt(on)?;
    audit::log("security", &format!("encryption on: {on}"), "ok");
    Ok(())
}

#[tauri::command]
fn prepare_hardware_change(db: State<'_, Db>) -> Result<(), String> {
    let _d = db.lock().unwrap_or_else(|e| e.into_inner());
    storage::crypto::prepare_hardware_change(&maintenance::backup_root())?;
    audit::log("security", "decrypted for a hardware change", "ok");
    Ok(())
}

#[tauri::command]
fn clean_database(db: State<'_, Db>, include_exports: bool, apply: bool) -> maintenance::Cleanup {
    let _d = db.lock().unwrap_or_else(|e| e.into_inner()); // no writes while deleting
    let done = maintenance::clean_up(
        std::path::Path::new(database::PATH), &maintenance::backup_root(), include_exports, apply);
    if apply {
        audit::log("cleanup", &format!("{} items removed", done.items.len()), "ok");
    }
    done
}

#[tauri::command]
async fn context_suggest(db: State<'_, Db>) -> Result<intelligence::context::Report, String> {
    let (rows, apps) = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        (d.app_usage.clone(), d.apps.clone())
    };
    let untracked = settings::get().untracked_exes;
    Ok(intelligence::context::suggest(&rows, &apps, &untracked, Local::now().naive_local()))
}

#[tauri::command]
fn set_key_password(password: Option<String>) -> Result<(), String> {
    storage::crypto::set_password(password.as_deref())?;
    audit::log("security", "key protection changed", "ok");
    Ok(())
}

#[tauri::command]
fn set_launch_roots(list: Vec<String>) -> Result<settings::Settings, String> {
    let next = settings::update(|s| s.extra_launch_roots = list)?;
    audit::log("settings", &format!("{} extra launch folders", next.extra_launch_roots.len()), "ok");
    Ok(next)
}

#[tauri::command]
fn set_suggestion_apps(count: u32) -> Result<settings::Settings, String> {
    let next = settings::update(|s| s.suggestion_max_apps = count)?;
    audit::log("settings", &format!("suggestions may offer up to {} apps", next.suggestion_max_apps), "ok");
    Ok(next)
}

#[tauri::command]
fn set_suggestions(enabled: bool) -> Result<settings::Settings, String> {
    let next = settings::update(|s| s.suggestions_enabled = enabled)?;
    audit::log("settings", &format!("suggestions enabled: {enabled}"), "ok");
    Ok(next)
}

/// Deletes all recorded activity (sessions, titles, integrity chain) and every export and
/// backup made by this app. The list of known apps and the settings stay.
#[tauri::command]
fn delete_all_data(
    db: State<'_, Db>,
    insights_state: State<'_, insights::InsightsState>,
) -> Result<String, String> {
    {
        let mut d = db.lock().unwrap_or_else(|e| e.into_inner());
        d.delete_all_activity()?;
    }
    let copies = maintenance::delete_exports_and_backups();
    insights_state.request_refresh();
    audit::log("delete", "all activity data", &format!("done; {copies} export or backup folders removed"));
    Ok(format!("Deleted all recorded activity and {copies} exports or backups."))
}

// ---------------------------------------------------------------- forensics

#[tauri::command]
async fn verify_integrity(record: Option<bool>) -> Result<integrity::VerifyReport, String> {
    let report = tauri::async_runtime::spawn_blocking(integrity::verify)
        .await
        .map_err(|e| e.to_string())?;
    // only checks the user asked for are written to the audit log, not the automatic ones
    if record.unwrap_or(false) {
        audit::log(
            "integrity",
            &report.message,
            if report.ok { "intact" } else { "alert" },
        );
    }
    Ok(report)
}

#[tauri::command]
fn rebaseline_integrity(db: State<'_, Db>) -> Result<usize, String> {
    let mut d = db.lock().unwrap_or_else(|e| e.into_inner());
    d.rebaseline_integrity()
}

#[tauri::command]
async fn get_anomalies(db: State<'_, Db>) -> Result<anomaly::AnomalyReport, String> {
    let (rows, apps) = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        (d.app_usage.clone(), d.apps.clone())
    };
    tauri::async_runtime::spawn_blocking(move || anomaly::detect(&rows, &apps))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn anomaly_selftest(db: State<'_, Db>) -> Result<anomaly::SelfTest, String> {
    let rows = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        d.app_usage.clone()
    };
    let result = tauri::async_runtime::spawn_blocking(move || anomaly::selftest(&rows))
        .await
        .map_err(|e| e.to_string())?;
    audit::log("forensics", &result.message, "self-test");
    Ok(result)
}

fn percent_change(now: u64, before: u64) -> f64 {
    (now as f64 - before as f64) * 100.0 / before as f64
}

/// The same rule the suggestions use: a week of real use.
#[tauri::command]
fn has_enough_data(db: State<'_, Db>) -> bool {
    system::websites::enough_data(&db.lock().unwrap_or_else(|e| e.into_inner()))
}

#[derive(Serialize)]
struct WeekDay {
    start: DateTime<Utc>,
    label: String,
    secs: u64,
    /// Column height, relative to the busiest day
    pct: f64,
}

#[derive(Serialize)]
struct WeekApp {
    name: String,
    secs: u64,
    prev_secs: u64,
    /// "new", "+12%", or empty when there is too little to compare
    change: String,
}

#[derive(Serialize)]
struct WeekSummary {
    days: Vec<WeekDay>,
    total_secs: u64,
    prev_total_secs: u64,
    change_pct: Option<i64>,
    apps: Vec<WeekApp>,
}

/// Local midnight `days_ago` days back (negative means in the future), as UTC.
fn local_midnight(days_ago: i64) -> DateTime<Utc> {
    (Local::now().date_naive() - chrono::Duration::days(days_ago))
        .and_hms_opt(0, 0, 0)
        .and_then(|t| t.and_local_timezone(Local).earliest())
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| Utc::now() - chrono::Duration::days(days_ago))
}

fn overlap_secs(start: DateTime<Utc>, end: DateTime<Utc>, from: DateTime<Utc>, to: DateTime<Utc>) -> u64 {
    let a = start.max(from);
    let b = end.min(to);
    if b > a {
        (b - a).num_seconds() as u64
    } else {
        0
    }
}

/// The last seven days against the seven before, over every recorded session (the
/// interface only holds the newest few thousand, which can be less than two weeks).
#[tauri::command]
fn week_summary(db: State<'_, Db>) -> WeekSummary {
    let d = db.lock().unwrap_or_else(|e| e.into_inner());
    let week_start = local_midnight(6);
    let prev_start = local_midnight(13);
    let tomorrow = local_midnight(-1);

    let bounds: Vec<(DateTime<Utc>, DateTime<Utc>)> =
        (0..7).map(|i| (local_midnight(6 - i), local_midnight(5 - i))).collect();
    let mut day_secs = [0u64; 7];
    let mut prev_total = 0u64;
    let mut per_app: HashMap<Uuid, (u64, u64)> = HashMap::new();

    let mut add = |app_id: Uuid, start: DateTime<Utc>, end: DateTime<Utc>| {
        for (i, (a, b)) in bounds.iter().enumerate() {
            let s = overlap_secs(start, end, *a, *b);
            if s > 0 {
                day_secs[i] += s;
                per_app.entry(app_id).or_insert((0, 0)).0 += s;
            }
        }
        let p = overlap_secs(start, end, prev_start, week_start);
        if p > 0 {
            prev_total += p;
            per_app.entry(app_id).or_insert((0, 0)).1 += p;
        }
    };
    for r in d.app_usage.iter().rev().take_while(|r| r.ended_at >= prev_start) {
        add(r.app_id, r.started_at, r.ended_at);
    }
    if let Some(c) = &d.current {
        add(c.app_id, c.started_at, Utc::now().min(tomorrow));
    }

    let busiest = day_secs.iter().copied().max().unwrap_or(0).max(1);
    let days: Vec<WeekDay> = bounds
        .iter()
        .enumerate()
        .map(|(i, (a, _))| WeekDay {
            start: *a,
            label: a.with_timezone(&Local).format("%a").to_string(),
            secs: day_secs[i],
            pct: day_secs[i] as f64 * 100.0 / busiest as f64,
        })
        .collect();

    let mut apps: Vec<WeekApp> = per_app
        .into_iter()
        .filter_map(|(id, (secs, prev_secs))| {
            d.apps.get(&id).map(|a| WeekApp {
                name: a.application_name.clone(),
                secs,
                prev_secs,
                change: if prev_secs == 0 && prev_total > 0 {
                    "new".to_string()
                } else if prev_secs >= 600 {
                    format!("{:+.0}%", percent_change(secs, prev_secs))
                } else {
                    String::new()
                },
            })
        })
        .filter(|a| a.secs > 0)
        .collect();
    apps.sort_by(|a, b| b.secs.cmp(&a.secs));
    apps.truncate(6);

    WeekSummary {
        total_secs: day_secs.iter().sum(),
        prev_total_secs: prev_total,
        days,
        change_pct: (prev_total >= 1800).then(|| percent_change(day_secs.iter().sum(), prev_total).round() as i64),
        apps,
    }
}

/// Cached application icons as data URLs, keyed by app id.
#[tauri::command]
async fn get_app_icons() -> Result<HashMap<String, String>, String> {
    tauri::async_runtime::spawn_blocking(icons::all_data_urls)
        .await
        .map_err(|e| e.to_string())
}

/// Subjects you spend time on, from the title trail and the archived keyword totals.
#[tauri::command]
async fn get_topics(db: State<'_, Db>) -> Result<topics::TopicsReport, String> {
    let (rows, apps) = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        (d.app_usage[d.cold_len..].to_vec(), d.apps.clone())
    };
    tauri::async_runtime::spawn_blocking(move || {
        let titles = database::read_titles_from_disk();
        topics::compute(&titles, &rows, &apps, &warehouse::read_terms(), Utc::now())
    })
    .await
    .map_err(|e| e.to_string())
}

/// Opens a web search for a topic in the default browser. The search is only started when
/// the user clicks a link; nothing is sent anywhere before that.
#[tauri::command]
fn open_resource_search(term: String, kind: String) -> Result<(), String> {
    let clean: String = term
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ')
        .take(60)
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return Err("Nothing to search for.".to_string());
    }
    let mut q = String::new();
    for c in clean.chars() {
        if c.is_ascii_alphanumeric() {
            q.push(c);
        } else if c == ' ' {
            q.push('+');
        } else {
            for b in c.to_string().bytes() {
                q.push_str(&format!("%{:02X}", b));
            }
        }
    }
    let url = match kind.as_str() {
        "papers" => format!("https://scholar.google.com/scholar?q={q}"),
        "videos" => format!("https://www.youtube.com/results?search_query={q}"),
        _ => format!("https://www.google.com/search?q={q}+tutorial"),
    };
    audit::log("resources", &format!("{kind} search for \"{clean}\""), "opened in browser");
    std::process::Command::new("explorer")
        .arg(&url)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn warehouse_status(db: State<'_, Db>) -> Result<warehouse::WarehouseStatus, String> {
    let hot_rows = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        d.app_usage.len() - d.cold_len
    };
    tauri::async_runtime::spawn_blocking(move || {
        let size = |f: &str| {
            std::fs::metadata(std::path::Path::new(database::PATH).join(f))
                .map(|m| m.len())
                .unwrap_or(0)
        };
        warehouse::status(hot_rows, size("app_usage.csv"), size("titles.csv"))
    })
    .await
    .map_err(|e| e.to_string())
}

/// Archives everything older than the detailed-records window now, instead of waiting.
#[tauri::command]
fn compact_now(db: State<'_, Db>) -> Result<String, String> {
    let mut d = db.lock().unwrap_or_else(|e| e.into_inner());
    match d.compact(true)? {
        Some(s) => Ok(format!(
            "Archived {} sessions into {} ({} KB) and folded {} titles into topic totals.",
            s.rows,
            s.file,
            (s.bytes as f64 / 1024.0).ceil() as u64,
            s.titles_folded
        )),
        None => Ok("Nothing is older than the detailed-records window yet.".to_string()),
    }
}

#[tauri::command]
fn set_hot_days(days: u32) -> Result<settings::Settings, String> {
    let next = settings::update(|s| s.hot_days = days)?;
    audit::log("settings", &format!("detailed records kept for {} days", next.hot_days), "ok");
    Ok(next)
}

#[tauri::command]
fn verify_audit() -> audit::AuditVerify {
    audit::verify()
}

/// Saves a PNG the interface drew (for example the weekly rhythm) into the exports folder.
#[tauri::command]
fn save_png(name: String, bytes: Vec<u8>) -> Result<String, String> {
    const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 8 || bytes[..8] != PNG_MAGIC {
        return Err("That is not a PNG image.".to_string());
    }
    if bytes.len() > 8 * 1024 * 1024 {
        return Err("The image is too large.".to_string());
    }
    let safe: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    let safe = if safe.is_empty() { "image".to_string() } else { safe };

    let dir = std::path::Path::new(database::PATH).join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}_{}.png", safe, Local::now().format("%Y-%m-%d_%H%M%S")));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    audit::log("export", &path.to_string_lossy(), "image saved");
    let _ = std::process::Command::new("explorer").arg(&path).spawn();
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
fn get_audit(limit: Option<usize>) -> Vec<audit::AuditEntry> {
    audit::recent(limit.unwrap_or(100).min(500))
}

#[tauri::command]
fn data_health(db: State<'_, Db>) -> health::DataHealth {
    let d = db.lock().unwrap_or_else(|e| e.into_inner());
    health::collect(&d)
}

#[tauri::command]
async fn export_report(db: State<'_, Db>) -> Result<String, String> {
    let (rows, apps) = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        (d.app_usage.clone(), d.apps.clone())
    };
    let device_id = database::load_or_create_device_id();
    let path = tauri::async_runtime::spawn_blocking(move || {
        report::build(&rows, &apps, device_id, maintenance::AGENT_VERSION)
    })
    .await
    .map_err(|e| e.to_string())??;
    audit::log("export", &path.to_string_lossy(), "report created");
    let _ = std::process::Command::new("explorer").arg(&path).spawn();
    Ok(path.to_string_lossy().into_owned())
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

fn build_tray(app: &AppHandle) -> tauri::Result<TrayIcon> {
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
                if settings::get().consent_at.is_none() {
                    show_main_window(app); // the consent screen must be accepted first
                } else {
                    let flag = app.state::<Arc<AtomicBool>>();
                    let now_paused = !flag.load(Ordering::Relaxed);
                    flag.store(now_paused, Ordering::Relaxed);
                    audit::log("tracking", if now_paused { "paused from tray" } else { "resumed from tray" }, "ok");
                }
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
        .build(app)
}

/// Seconds in focus since local midnight, including the session that is still open.
fn tracked_today_secs(d: &AppDatabase) -> u64 {
    let start = start_of_today_utc();
    let mut total: u64 = d
        .app_usage
        .iter()
        .rev()
        .take_while(|r| r.ended_at >= start)
        .map(|r| r.duration_secs)
        .sum();
    if let Some(c) = &d.current {
        total += (Utc::now() - c.started_at.max(start)).num_seconds().max(0) as u64;
    }
    total
}

fn tooltip_text(secs: u64, paused: bool) -> String {
    if paused {
        return "PersonaTrace: tracking is paused".to_string();
    }
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    if h > 0 {
        format!("PersonaTrace: {h}h {m:02}m today")
    } else {
        format!("PersonaTrace: {m} min today")
    }
}

/// Keeps the tray tooltip showing today's tracked time.
fn start_tray_tooltip(app: AppHandle, tray: TrayIcon) {
    std::thread::spawn(move || {
        let mut last = String::new();
        loop {
            let text = {
                let db = app.state::<Db>();
                let paused = app.state::<Arc<AtomicBool>>().load(Ordering::Relaxed);
                let d = db.lock().unwrap_or_else(|e| e.into_inner());
                tooltip_text(tracked_today_secs(&d), paused)
            };
            if text != last {
                let _ = tray.set_tooltip(Some(text.as_str()));
                last = text;
            }
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    });
}

/// Shown once, the first time the window is closed, so it is clear the app keeps running.
fn tray_hint_once() {
    let marker = std::path::Path::new(database::PATH).join("tray_hint_shown");
    if marker.exists() {
        return;
    }
    let _ = std::fs::write(&marker, "1");
    std::thread::spawn(|| {
        notification::show_info(
            "PersonaTrace is still running",
            "Tracking continues in the system tray. Right-click the tray icon to pause or quit.",
        );
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if let Err(e) = storage::crypto::init() {
        database::log_error(&format!("encryption key: {e}"));
    }
    let db: Db = Arc::new(Mutex::new(AppDatabase::create_or_load_database()));
    let device_id = database::load_or_create_device_id();
    let paused = Arc::new(AtomicBool::new(settings::get().consent_at.is_none()));
    let last_rewrite = Arc::new(Mutex::new(Instant::now()));

    let monitor_db = Arc::clone(&db);
    let monitor_paused = Arc::clone(&paused);
    let exit_db = Arc::clone(&db);
    let backup_db = Arc::clone(&db);
    let insights_state = insights::InsightsState::start(Arc::clone(&db));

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
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        show_main_window(app);
                        let _ = app.emit("open-palette", ());
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .manage(db)
        .manage(paused)
        .manage(insights_state)
        .on_window_event(|window, event| {
            // Closing the window hides it. Tracking keeps running in the tray.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                // Tell the UI to stop polling and freeze animations while in the tray.
                let _ = window.emit("window-visible", false);
                tray_hint_once();
            }
        })
        .setup(move |app| {
            let tray = build_tray(app.handle())?;
            start_tray_tooltip(app.handle().clone(), tray);

            // Ctrl+Alt+P opens the quick actions from anywhere. If another program already
            // uses it, the app still works; the shortcut just isn't available.
            let shortcut = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyP);
            if let Err(e) = app.global_shortcut().register(shortcut) {
                audit::log("shortcut", "Ctrl+Alt+P", &format!("not registered: {e}"));
            }

            // The window starts hidden (see tauri.conf.json). Show it only for a normal
            // launch, not when Windows started us at sign-in with --hidden.
            if !std::env::args().any(|a| a == "--hidden") {
                show_main_window(app.handle());
            }

            audit::log("app", &format!("started, version {}", maintenance::AGENT_VERSION), "ok");
            maintenance::write_meta(device_id);
            if !storage::crypto::unlocked() {
                notification::show_info("PersonaTrace is locked", "Open it and unlock to resume tracking.");
            }
            suggestions::start(app.handle().clone());
            system::site_suggestions::start(app.handle().clone());
            icons::start(app.handle().clone());
            maintenance::start_backup_thread(backup_db);
            monitor::start(monitor_db, device_id, monitor_paused, last_rewrite);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            today_summary,
            recent_usage,
            usage_days,
            usage_on_day,
            open_website,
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
            get_settings,
            accept_consent,
            set_retention,
            set_excluded,
            set_launch_roots,
            set_suggestions,
            set_suggestion_apps,
            delete_all_data,
            verify_integrity,
            rebaseline_integrity,
            get_anomalies,
            anomaly_selftest,
            get_audit,
            verify_audit,
            get_topics,
            open_resource_search,
            warehouse_status,
            compact_now,
            set_hot_days,
            get_app_icons,
            week_summary,
            save_png,
            data_health,
            export_report,
            set_untracked,
            security_status,
            unlock,
            set_encryption,
            set_key_password,
            prepare_hardware_change,
            clean_database,
            context_suggest,
            has_enough_data,
            intelligence::analysis::usage_analysis,
            intelligence::analysis::rank_workspaces,
            intelligence::analysis::rule_matches,
            system::websites::website_usage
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
