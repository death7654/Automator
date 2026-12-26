// workflow_runner.rs
//
// Opens the apps of a workflow, one after the other, and optionally starts due workflows
// on its own. The decisions (what is due, what is left to open) are made by
// intelligence/workflows.rs; this file only carries them out.
//
// Every launch goes through execution::execute_relay, so the same policy applies as for
// every other launch: blocked apps never start, apps on the confirm list ask first.
// Starting on its own is opt-in per workflow and off until the person turns it on.

use crate::intelligence::insights;
use crate::intelligence::workflows::{LaunchJob, WorkflowState};
use crate::storage::database::{AppDatabase, log_error};
use crate::system::execution::execute_relay;
use chrono::{Datelike, Local, Timelike, Utc};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

type Db = Arc<Mutex<AppDatabase>>;

/// How often the background loop checks whether a workflow is due.
const CHECK_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize)]
pub struct SkippedStep {
    pub app: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunReport {
    pub launched: Vec<String>,
    pub skipped: Vec<SkippedStep>,
}

/// Opens each job in order, waiting `delay_secs` before it. A step that cannot be opened
/// (no saved path, denied by policy, declined at the prompt, launch error) is reported and
/// the rest still run.
pub async fn run(handle: AppHandle, jobs: Vec<LaunchJob>) -> RunReport {
    let mut report = RunReport::default();
    for job in jobs {
        if job.delay_secs > 0 {
            let pause = Duration::from_secs(job.delay_secs);
            let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(pause)).await;
        }
        let Some(path) = job.path.clone() else {
            report.skipped.push(SkippedStep {
                app: job.app_name,
                reason: "No saved path for this app".into(),
            });
            continue;
        };
        match execute_relay(handle.clone(), &path, Vec::new(), false).await {
            Ok(_) => report.launched.push(job.app_name),
            Err(e) => report.skipped.push(SkippedStep {
                app: job.app_name,
                reason: e,
            }),
        }
    }
    report
}

#[derive(Clone, Serialize)]
struct AutoRunEvent {
    id: String,
    name: String,
    launched: Vec<String>,
    skipped: Vec<SkippedStep>,
}

/// Background loop: every minute, start the workflows that the person allowed to run on
/// their own and that are due. Does nothing (and reads nothing) while none is allowed.
/// The UI can listen for the "workflow-ran" event to show what was started.
pub fn start_auto_runner(handle: AppHandle, db: Db, state: WorkflowState) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(CHECK_EVERY);
            if !state.has_auto() {
                continue;
            }
            let now = Utc::now();
            let local = Local::now();
            let due = {
                let d = db.lock().unwrap_or_else(|e| e.into_inner());
                let running = insights::current_context_now(&d);
                state.due_now(
                    &running,
                    local.hour() as usize,
                    local.weekday().num_days_from_monday() as usize,
                    now,
                    &d.apps,
                )
            };
            for (id, name, jobs) in due {
                state.mark_ran(&id, now);
                if jobs.is_empty() {
                    continue;
                }
                log_error(&format!("workflow started on its own: {name}"));
                let h = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let report = run(h.clone(), jobs).await;
                    let _ = h.emit(
                        "workflow-ran",
                        AutoRunEvent {
                            id,
                            name,
                            launched: report.launched,
                            skipped: report.skipped,
                        },
                    );
                });
            }
        }
    });
}
