// report.rs
//
// Builds a single self-contained HTML file for the forensics report: what was recorded,
// whether the records are intact, what stands out, and what the app itself did. Open it in
// a browser and use Print, Save as PDF, to get a PDF.

use crate::forensics::anomaly::{self, AnomalyReport};
use crate::storage::audit::{self, AuditEntry};
use crate::storage::database::{AppInfo, AppRow, PATH};
use crate::storage::integrity::{self, VerifyReport};
use crate::storage::settings;
use crate::storage::warehouse;
use chrono::{DateTime, Local, Utc};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn dur(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m {:02}s", secs % 60)
    }
}

fn local(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()
}

pub fn build(
    rows: &[AppRow],
    apps: &HashMap<Uuid, AppInfo>,
    device_id: Uuid,
    agent_version: &str,
) -> Result<PathBuf, String> {
    let verify: VerifyReport = integrity::verify();
    let anomalies: AnomalyReport = anomaly::detect(rows, apps);
    let audit_rows: Vec<AuditEntry> = audit::recent(60);
    let cfg = settings::get();

    let first = rows.iter().map(|r| r.started_at).min();
    let last = rows.iter().map(|r| r.ended_at).max();
    let total: u64 = rows.iter().map(|r| r.duration_secs).sum();
    let active: u64 = rows.iter().map(|r| r.active_secs).sum();

    let mut per_app: HashMap<Uuid, (u64, usize)> = HashMap::new();
    for r in rows {
        let e = per_app.entry(r.app_id).or_insert((0, 0));
        e.0 += r.duration_secs;
        e.1 += 1;
    }
    let mut top: Vec<(Uuid, (u64, usize))> = per_app.into_iter().collect();
    top.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
    let name_of = |id: &Uuid| {
        apps.get(id)
            .map(|a| a.application_name.clone())
            .unwrap_or_else(|| "Unknown app".to_string())
    };

    let mut h = String::new();
    h.push_str(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>PersonaTrace forensic report</title><style>\
        body{font:14px/1.5 \"Segoe UI\",system-ui,sans-serif;color:#1c1f24;max-width:860px;margin:32px auto;padding:0 20px}\
        h1{font-size:1.6rem;margin:0 0 4px}h2{font-size:1.1rem;margin:28px 0 8px;border-bottom:1px solid #d8dce2;padding-bottom:4px}\
        table{width:100%;border-collapse:collapse;font-size:.9rem}th,td{text-align:left;padding:5px 8px;border-bottom:1px solid #eceff3;vertical-align:top}\
        th{color:#5b6470;font-weight:600}.ok{color:#0a7a4b}.bad{color:#b3261e}.muted{color:#5b6470}.mono{font-family:Consolas,monospace}\
        @media print{body{margin:0}h2{break-after:avoid}tr{break-inside:avoid}}</style></head><body>",
    );
    h.push_str("<h1>PersonaTrace forensic report</h1>");
    h.push_str(&format!(
        "<p class=\"muted\">Generated {} · agent {} · device <span class=\"mono\">{}</span></p>",
        Local::now().format("%Y-%m-%d %H:%M"),
        esc(agent_version),
        device_id
    ));

    h.push_str("<h2>Summary</h2><table>");
    h.push_str(&format!("<tr><th>Sessions recorded</th><td>{}</td></tr>", rows.len()));
    h.push_str(&format!(
        "<tr><th>Period</th><td>{} to {}</td></tr>",
        first.map(local).unwrap_or_else(|| "no data".into()),
        last.map(local).unwrap_or_else(|| "no data".into())
    ));
    h.push_str(&format!("<tr><th>Time in focus</th><td>{}</td></tr>", dur(total)));
    h.push_str(&format!("<tr><th>Time with keyboard or mouse activity</th><td>{}</td></tr>", dur(active)));
    h.push_str(&format!(
        "<tr><th>Retention</th><td>{}</td></tr></table>",
        cfg.retention_days
            .map(|d| format!("{d} days"))
            .unwrap_or_else(|| "keep everything".into())
    ));

    h.push_str("<h2>Most used apps</h2><table><tr><th>App</th><th>Time</th><th>Sessions</th></tr>");
    for (id, (secs, n)) in top.iter().take(10) {
        h.push_str(&format!("<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&name_of(id)), dur(*secs), n));
    }
    h.push_str("</table>");

    h.push_str("<h2>Record integrity</h2>");
    h.push_str(&format!(
        "<p class=\"{}\"><strong>{}</strong> {}</p>",
        if verify.ok { "ok" } else { "bad" },
        if verify.ok { "Intact." } else { "Problem found." },
        esc(&verify.message)
    ));
    h.push_str(&format!(
        "<p class=\"muted\">{} usage rows checked against {} hash-chain entries. The chain detects changes made after a row was recorded. It cannot vouch for rows recorded before it existed.</p>",
        verify.usage_rows, verify.chain_rows
    ));

    let archive = warehouse::verify();
    h.push_str(&format!(
        "<p class=\"{}\"><strong>Archive: {}</strong> {}</p>",
        if archive.ok { "ok" } else { "bad" },
        if archive.ok { "intact." } else { "problem found." },
        esc(&archive.message)
    ));
    let audit_check = audit::verify();
    h.push_str(&format!(
        "<p class=\"{}\"><strong>Audit log: {}</strong> {}</p>",
        if audit_check.ok { "ok" } else { "bad" },
        if audit_check.ok { "intact." } else { "problem found." },
        esc(&audit_check.message)
    ));

    h.push_str("<h2>Unusual sessions</h2>");
    if !anomalies.ready {
        h.push_str(&format!("<p class=\"muted\">{}</p>", esc(&anomalies.message)));
    } else if anomalies.anomalies.is_empty() {
        h.push_str("<p>Nothing stands out from the usual pattern.</p>");
    } else {
        h.push_str("<table><tr><th>When</th><th>App</th><th>Length</th><th>Why it stands out</th></tr>");
        for a in &anomalies.anomalies {
            h.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                local(a.started_at),
                esc(&a.app_name),
                dur(a.duration_secs),
                esc(&a.reasons.join("; "))
            ));
        }
        h.push_str("</table>");
    }
    h.push_str("<p class=\"muted\">Found with an Isolation Forest over time of day, weekday, length and how rare the app is at that hour. A flag means unusual, not wrong.</p>");

    h.push_str("<h2>What the app itself did</h2>");
    if audit_rows.is_empty() {
        h.push_str("<p class=\"muted\">No actions recorded yet.</p>");
    } else {
        h.push_str("<table><tr><th>When</th><th>Action</th><th>Detail</th><th>Outcome</th></tr>");
        for e in &audit_rows {
            let when = DateTime::parse_from_rfc3339(&e.at)
                .map(|t| local(t.with_timezone(&Utc)))
                .unwrap_or_else(|_| e.at.clone());
            h.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(&when),
                esc(&e.action),
                esc(&e.detail),
                esc(&e.outcome)
            ));
        }
        h.push_str("</table>");
    }

    h.push_str("<h2>What is and is not recorded</h2><p>The app name, window title, and start and end times of each focus session. Never keystrokes or screen contents. ");
    h.push_str(&format!(
        "Titles from terminals, password managers, messaging and email apps are replaced with &quot;Redacted&quot;{}. All data stays on this computer.</p>",
        if cfg.excluded_exes.is_empty() {
            String::new()
        } else {
            format!(", as are titles from {} app(s) the user chose to exclude", cfg.excluded_exes.len())
        }
    ));
    h.push_str("</body></html>");

    let dir = Path::new(PATH).join("exports");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("report_{}.html", Local::now().format("%Y-%m-%d_%H%M%S")));
    fs::write(&path, h).map_err(|e| e.to_string())?;
    Ok(path)
}
