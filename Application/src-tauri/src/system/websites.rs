// websites.rs
//
// Learns which well-known sites you use from the browser window titles that are already
// recorded. No addresses are collected and nothing new is stored.

use crate::storage::database::{self, AppDatabase};
use chrono::{Local, Timelike};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const BROWSERS: &[&str] = &[
    "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "zen.exe", "arc.exe",
];

/// (name as it appears in a tab title, address to open)
const SITES: &[(&str, &str)] = &[
    ("Gmail", "https://mail.google.com/"),
    ("YouTube", "https://www.youtube.com/"),
    ("GitHub", "https://github.com/"),
    ("ChatGPT", "https://chatgpt.com/"),
    ("Claude", "https://claude.ai/"),
    ("WhatsApp", "https://web.whatsapp.com/"),
    ("Google Drive", "https://drive.google.com/"),
    ("Google Docs", "https://docs.google.com/"),
    ("LinkedIn", "https://www.linkedin.com/"),
    ("Stack Overflow", "https://stackoverflow.com/"),
    ("Reddit", "https://www.reddit.com/"),
    ("Netflix", "https://www.netflix.com/"),
    ("LeetCode", "https://leetcode.com/"),
    ("Google Gemini", "https://gemini.google.com/"),
    ("Google Calendar", "https://calendar.google.com/"),
    ("Wikipedia", "https://www.wikipedia.org/"),
    ("Instagram", "https://www.instagram.com/"),
    ("Figma", "https://www.figma.com/"),
    ("Hacker News", "https://news.ycombinator.com/"),
];

const MIN_DAYS: usize = 7;
const MIN_SESSIONS: usize = 200;
/// A site must have been seen around this hour on this many different days.
const MIN_SITE_DAYS: usize = 2;

/// No suggestions of any kind until there is a week of real use to learn from.
pub fn enough_data(d: &AppDatabase) -> bool {
    if d.app_usage.len() < MIN_SESSIONS {
        return false;
    }
    let days: HashSet<_> = d.app_usage.iter().map(|r| r.started_at.with_timezone(&Local).date_naive()).collect();
    days.len() >= MIN_DAYS
}

pub fn is_browser(exe: &str) -> bool {
    BROWSERS.iter().any(|b| b.eq_ignore_ascii_case(exe))
}

/// The browser in focus right now, if any.
pub fn browser_in_focus(d: &AppDatabase) -> bool {
    d.current
        .as_ref()
        .and_then(|c| d.apps.get(&c.app_id))
        .map_or(false, |a| is_browser(&a.executable_name))
}

/// A whole part of the title must be the site's name, so a search about a site doesn't count.
fn site_of(title: &str) -> Option<usize> {
    if title.contains("InPrivate") || title.contains("Private Browsing") {
        return None;
    }
    let normal = title.replace(" | ", " - ").replace(" \u{2014} ", " - ").replace(" \u{00b7} ", " - ");
    normal.split(" - ").find_map(|part| {
        let part = part.trim();
        let part = match part.split_once(") ") {
            Some((n, rest)) if n.starts_with('(') => rest, // "(3) WhatsApp"
            _ => part,
        };
        SITES.iter().position(|(name, _)| name.eq_ignore_ascii_case(part))
    })
}

/// One title row, already matched against the site list.
struct Visit {
    app_id: Uuid,
    at: chrono::DateTime<chrono::Utc>,
    site: Option<usize>,
    private: bool,
}

type Stamp = (std::time::SystemTime, u64);
static CACHE: Mutex<Option<(Stamp, Arc<Vec<Visit>>)>> = Mutex::new(None);

/// Every title row, sorted by browser then time. titles.csv is only read again after it changes.
fn visits() -> Arc<Vec<Visit>> {
    let stamp = database::titles_stamp();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cached, rows)) = cache.as_ref() {
        if Some(*cached) == stamp {
            return Arc::clone(rows);
        }
    }
    let mut rows: Vec<Visit> = database::read_titles_from_disk()
        .into_iter()
        .map(|r| Visit {
            app_id: r.app_id,
            at: r.at,
            site: site_of(&r.title),
            private: r.title.contains("InPrivate") || r.title.contains("Private Browsing"),
        })
        .collect();
    rows.sort_by_key(|v| (v.app_id, v.at));
    let rows = Arc::new(rows);
    // an empty result may just mean the file is locked, so try again next time
    *cache = stamp.filter(|_| !rows.is_empty()).map(|s| (s, Arc::clone(&rows)));
    rows
}

/// Up to `max` (name, address) pairs you usually visit within two hours of now.
pub fn usual_sites(browsers: &HashSet<Uuid>, max: usize) -> Vec<(&'static str, &'static str)> {
    let hour = Local::now().hour() as i32;
    let mut seen: HashMap<usize, HashSet<chrono::NaiveDate>> = HashMap::new();
    for row in visits().iter() {
        let at = row.at.with_timezone(&Local);
        let gap = (at.hour() as i32 - hour).abs();
        if !browsers.contains(&row.app_id) || gap.min(24 - gap) > 2 {
            continue;
        }
        if let Some(site) = row.site {
            seen.entry(site).or_default().insert(at.date_naive());
        }
    }
    let mut ranked: Vec<(usize, usize)> = seen
        .into_iter()
        .map(|(site, days)| (days.len(), site))
        .filter(|(days, _)| *days >= MIN_SITE_DAYS)
        .collect();
    ranked.sort_by(|a, b| b.cmp(a));
    ranked.into_iter().take(max).map(|(_, site)| SITES[site]).collect()
}

pub fn browser_label(exe: &str) -> String {
    let exe = exe.to_ascii_lowercase();
    let stem = exe.trim_end_matches(".exe");
    if stem == "msedge" {
        return "Edge".to_string();
    }
    let mut chars = stem.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

/// The app ids belonging to one browser.
pub fn ids_of(d: &AppDatabase, exe: &str) -> HashSet<Uuid> {
    d.apps.values().filter(|a| a.executable_name.eq_ignore_ascii_case(exe)).map(|a| a.app_id).collect()
}

pub fn browser_ids(d: &AppDatabase) -> HashSet<Uuid> {
    d.apps.values().filter(|a| is_browser(&a.executable_name)).map(|a| a.app_id).collect()
}

#[derive(serde::Serialize)]
pub struct SiteTotal {
    name: String,
    /// None for the "Other pages" row
    url: Option<String>,
    secs: u64,
    visits: u32,
    /// Different days it was visited on
    days: u32,
    /// Seconds spent in each hour of the day, local time
    hours: [u64; 24],
    peak_hour: usize,
    /// Browsers that would offer it if started now
    suggested_in: Vec<String>,
}

/// Time per website over the last `days` days, worked out from browser window titles.
#[tauri::command]
pub async fn website_usage(db: tauri::State<'_, std::sync::Arc<std::sync::Mutex<AppDatabase>>>, days: u32) -> Result<Vec<SiteTotal>, String> {
    let now = chrono::Utc::now();
    let first_day = Local::now().date_naive() - chrono::Duration::days(i64::from(days.clamp(1, 90)) - 1);
    let recent = |t: chrono::DateTime<chrono::Utc>| t.with_timezone(&Local).date_naive() >= first_day;

    // copy what is needed so the lock isn't held while titles are read from disk
    let (sessions, per_browser) = {
        let d = db.lock().unwrap_or_else(|e| e.into_inner());
        let browsers = browser_ids(&d);
        let mut sessions: Vec<_> = d
            .app_usage
            .iter()
            .filter(|r| browsers.contains(&r.app_id) && recent(r.started_at))
            .map(|r| (r.app_id, r.started_at, r.ended_at))
            .collect();
        if let Some(c) = d.current.as_ref().filter(|c| browsers.contains(&c.app_id)) {
            sessions.push((c.app_id, c.started_at, now));
        }
        let mut per_browser: HashMap<String, HashSet<Uuid>> = HashMap::new();
        for a in d.apps.values().filter(|a| browsers.contains(&a.app_id)) {
            per_browser.entry(browser_label(&a.executable_name)).or_default().insert(a.app_id);
        }
        (sessions, per_browser)
    };

    let rows = visits();

    // None is every page that isn't a known site
    let mut totals: HashMap<Option<usize>, (u64, u32, HashSet<chrono::NaiveDate>, [u64; 24])> = HashMap::new();
    for (app_id, start, end) in sessions {
        let from = rows.partition_point(|v| (v.app_id, v.at) < (app_id, start));
        let mut inside = rows[from..].iter().take_while(|v| v.app_id == app_id && v.at < end).peekable();
        while let Some(visit) = inside.next() {
            if visit.private {
                continue;
            }
            let at = &visit.at;
            let until = inside.peek().map_or(end, |v| v.at);
            let entry = totals.entry(visit.site).or_default();
            entry.0 += (until - *at).num_seconds().max(0) as u64;
            entry.1 += 1;
            entry.2.insert(at.with_timezone(&Local).date_naive());
            // split the visit at each hour boundary
            let mut from = *at;
            while from < until {
                let local = from.with_timezone(&Local);
                let left = 3600 - i64::from(local.minute() * 60 + local.second());
                let next = (from + chrono::Duration::seconds(left)).min(until);
                entry.3[local.hour() as usize] += (next - from).num_seconds().max(0) as u64;
                from = next;
            }
        }
    }

    let mut suggested: HashMap<&str, Vec<String>> = HashMap::new();
    for (label, ids) in &per_browser {
        for (site, _) in usual_sites(ids, 3) {
            suggested.entry(site).or_default().push(label.clone());
        }
    }
    let mut out: Vec<SiteTotal> = totals
        .into_iter()
        .map(|(site, (secs, visits, seen, hours))| {
            let known = site.map(|i| SITES[i]);
            SiteTotal {
                name: known.map_or("Other pages", |s| s.0).to_string(),
                url: known.map(|s| s.1.to_string()),
                secs,
                visits,
                days: seen.len() as u32,
                hours,
                peak_hour: (0..24).max_by_key(|&h| hours[h]).unwrap_or(0),
                suggested_in: known.and_then(|s| suggested.get(s.0).cloned()).unwrap_or_default(),
            }
        })
        .collect();
    // most used first, "Other pages" last
    out.sort_by_key(|s| (s.url.is_none(), std::cmp::Reverse(s.secs)));
    Ok(out)
}
