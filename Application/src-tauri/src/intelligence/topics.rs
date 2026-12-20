// topics.rs
//
// Turns the title trail (titles.csv) into interests: which subjects you actually spend time
// on, such as "machine learning" or "design systems".
//
//   1. Each title is split into words and two-word phrases. Words that carry no subject
//      (stop words, the app's own name, file extensions, search-engine words) are dropped.
//   2. Each sighting is weighted by how long that title stayed on screen: until the next
//      title in the same session, or the end of the session, at most 15 minutes.
//   3. Weights are added up per week. Weeks older than the hot window are kept as small
//      keyword totals (storage/warehouse.rs), so topics survive after the raw titles go.
//   4. Recent weeks count more (half-life 21 days), so the list follows your current focus.
//
// Only titles of apps whose titles are recorded ever get here: redacted and excluded apps
// never write to titles.csv. Topics are shown only on this computer.

use crate::storage::database::{AppInfo, AppRow, TitleRow};
use crate::storage::warehouse::{TermAgg, TermStore};
use chrono::{DateTime, Datelike, Duration, Utc};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

const MAX_DWELL_SECS: i64 = 900;
const FALLBACK_DWELL_SECS: i64 = 30;
const HALF_LIFE_DAYS: f64 = 21.0;
const MIN_TOPIC_SECS: f64 = 600.0;
const MIN_HITS: u32 = 3;
const MAX_TOPICS: usize = 12;
const PER_WEEK_KEEP: usize = 150;
const PER_WEEK_MIN_SECS: u64 = 60;

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "you", "all", "can", "had", "her", "was", "one", "our", "out",
    "day", "get", "has", "him", "his", "how", "man", "new", "now", "old", "see", "two", "way", "who", "boy",
    "did", "its", "let", "put", "say", "she", "too", "use", "from", "with", "this", "that", "have", "they",
    "will", "your", "what", "when", "where", "which", "while", "about", "after", "again", "also", "been",
    "before", "being", "between", "both", "could", "does", "doing", "down", "each", "else", "even", "ever",
    "every", "here", "into", "just", "like", "make", "many", "more", "most", "much", "must", "only", "other",
    "over", "same", "should", "some", "such", "than", "them", "then", "there", "these", "those", "through",
    "under", "until", "very", "were", "would", "why", "off", "any", "per", "via", "get", "got", "may",
];

/// Words that appear in titles without telling you anything about the subject.
const NOISE: &[&str] = &[
    "http", "https", "www", "com", "org", "net", "html", "htm", "php", "aspx", "untitled", "tab", "page",
    "home", "homepage", "login", "log", "sign", "signin", "signup", "search", "results", "result", "google",
    "bing", "duckduckgo", "youtube", "loading", "error", "document", "file", "folder", "window", "inbox",
    "settings", "preferences", "welcome", "start", "menu", "download", "downloads", "image", "images",
    "view", "edit", "open", "save", "copy", "undefined", "null", "true", "false", "json", "xml", "csv",
    "txt", "pdf", "docx", "xlsx", "pptx", "png", "jpg", "jpeg", "gif", "svg", "zip", "exe", "dll", "log",
    "rs", "ts", "js", "tsx", "jsx", "py", "css", "scss", "md", "yml", "yaml", "toml", "lock", "cfg", "ini",
    "electron", "chromium", "pro", "plus", "free", "online", "official", "site", "web", "app", "apps", "version",
];

#[derive(Debug, Clone, Serialize)]
pub struct Topic {
    pub term: String,
    pub minutes: u64,
    /// Minutes in the last two weeks.
    pub recent_minutes: u64,
    /// The app where most of the time on this topic was spent.
    pub app: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopicsReport {
    pub ready: bool,
    pub message: String,
    pub titles_seen: usize,
    pub topics: Vec<Topic>,
}

type WeekTerms = BTreeMap<String, HashMap<String, TermAgg>>;

// ---------------------------------------------------------------- words

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

fn usable_word(w: &str, own: &HashSet<String>) -> bool {
    let n = w.chars().count();
    if !(3..=24).contains(&n) {
        return false;
    }
    if w.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if w.chars().filter(|c| c.is_alphabetic()).count() < 3 {
        return false;
    }
    // long mixes of letters and digits are ids and hashes, not subjects
    if n >= 8 && w.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    !STOPWORDS.contains(&w) && !NOISE.contains(&w) && !own.contains(w)
}

/// The words and two-word phrases of a title, each once. `app_name` is removed so that
/// "Google Chrome" at the end of a browser title is not mistaken for a subject.
pub fn terms_of(title: &str, app_name: &str) -> Vec<String> {
    let own: HashSet<String> = words(app_name).into_iter().collect();
    let t = title
        .replace(" | ", " - ")
        .replace(" — ", " - ")
        .replace(" – ", " - ")
        .replace(" · ", " - ");

    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for segment in t.split(" - ") {
        // an address or account name is not a subject, and should not be remembered as one
        if segment.contains('@') {
            continue;
        }
        let ws: Vec<Option<String>> = words(segment)
            .into_iter()
            .map(|w| if usable_word(&w, &own) { Some(w) } else { None })
            .collect();
        for w in ws.iter().flatten() {
            if seen.insert(w.clone()) {
                out.push(w.clone());
            }
        }
        for pair in ws.windows(2) {
            if let (Some(a), Some(b)) = (&pair[0], &pair[1]) {
                let phrase = format!("{a} {b}");
                if seen.insert(phrase.clone()) {
                    out.push(phrase);
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------- weighting

fn week_key(at: DateTime<Utc>) -> String {
    let d = at.date_naive();
    let monday = d - Duration::days(d.weekday().num_days_from_monday() as i64);
    monday.format("%Y-%m-%d").to_string()
}

/// Adds up how long each term was on screen, per week. `sessions` are used to find where
/// a title stopped being shown; titles without a matching session count for a short default.
pub fn weigh_titles(titles: &[&TitleRow], sessions: &[AppRow], apps: &HashMap<Uuid, AppInfo>) -> WeekTerms {
    let mut by_app_sessions: HashMap<Uuid, Vec<(i64, i64)>> = HashMap::new();
    for s in sessions {
        by_app_sessions
            .entry(s.app_id)
            .or_default()
            .push((s.started_at.timestamp_millis(), s.ended_at.timestamp_millis()));
    }
    for v in by_app_sessions.values_mut() {
        v.sort_unstable();
    }

    let mut by_app_titles: HashMap<Uuid, Vec<&TitleRow>> = HashMap::new();
    for t in titles {
        by_app_titles.entry(t.app_id).or_default().push(*t);
    }

    // (week, term) -> (seconds, sightings, seconds per app)
    let mut acc: HashMap<(String, String), (u64, u32, HashMap<String, u64>)> = HashMap::new();
    for (app_id, list) in by_app_titles.iter_mut() {
        list.sort_by_key(|t| t.at);
        let app_name = apps.get(app_id).map(|a| a.application_name.clone()).unwrap_or_default();
        let sess = by_app_sessions.get(app_id);

        for i in 0..list.len() {
            let t = list[i];
            let at = t.at.timestamp_millis();
            let mut end = at + FALLBACK_DWELL_SECS * 1000;
            if let Some(s) = sess {
                let idx = s.partition_point(|&(start, _)| start <= at);
                if idx > 0 {
                    let (_, session_end) = s[idx - 1];
                    if session_end > at {
                        end = session_end;
                    }
                }
            }
            if let Some(next) = list.get(i + 1) {
                let n = next.at.timestamp_millis();
                if n > at && n < end {
                    end = n;
                }
            }
            let dwell = ((end - at) / 1000).clamp(1, MAX_DWELL_SECS) as u64;

            let week = week_key(t.at);
            for term in terms_of(&t.title, &app_name) {
                let e = acc.entry((week.clone(), term)).or_insert_with(|| (0, 0, HashMap::new()));
                e.0 += dwell;
                e.1 += 1;
                *e.2.entry(app_name.clone()).or_insert(0) += dwell;
            }
        }
    }

    let mut out: WeekTerms = BTreeMap::new();
    for ((week, term), (secs, hits, per_app)) in acc {
        let app = per_app.into_iter().max_by_key(|(_, s)| *s).map(|(a, _)| a).unwrap_or_default();
        out.entry(week).or_default().insert(term, TermAgg { secs, hits, app });
    }
    out
}

/// Adds freshly weighed weeks into the stored totals and keeps each week small.
pub fn fold(store: &mut TermStore, weighed: WeekTerms) {
    for (week, terms) in weighed {
        let target = store.weeks.entry(week).or_default();
        for (term, agg) in terms {
            let e = target.entry(term).or_default();
            if e.app.is_empty() || agg.secs >= e.secs {
                e.app = agg.app;
            }
            e.secs += agg.secs;
            e.hits += agg.hits;
        }
        trim_week(target);
    }
}

fn trim_week(week: &mut BTreeMap<String, TermAgg>) {
    week.retain(|_, a| a.secs >= PER_WEEK_MIN_SECS);
    if week.len() > PER_WEEK_KEEP {
        let mut all: Vec<(String, u64)> = week.iter().map(|(k, a)| (k.clone(), a.secs)).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1));
        for (k, _) in all.into_iter().skip(PER_WEEK_KEEP) {
            week.remove(&k);
        }
    }
}

// ---------------------------------------------------------------- the ranking

/// Topics from the archived weekly totals plus the titles still in titles.csv.
pub fn compute(
    hot_titles: &[TitleRow],
    hot_sessions: &[AppRow],
    apps: &HashMap<Uuid, AppInfo>,
    store: &TermStore,
    now: DateTime<Utc>,
) -> TopicsReport {
    let refs: Vec<&TitleRow> = hot_titles.iter().collect();
    let hot_weeks = weigh_titles(&refs, hot_sessions, apps);

    // term -> (decayed seconds, seconds, recent seconds, sightings, seconds per app)
    struct Acc {
        decayed: f64,
        secs: u64,
        recent: u64,
        hits: u32,
        per_app: HashMap<String, u64>,
    }
    let mut acc: HashMap<String, Acc> = HashMap::new();
    let mut seen_hits: usize = 0;

    let mut add = |week: &str, term: &str, a: &TermAgg| {
        let Ok(start) = chrono::NaiveDate::parse_from_str(week, "%Y-%m-%d") else { return };
        let week_mid = start.and_hms_opt(12, 0, 0).map(|d| d.and_utc()).unwrap_or(now) + Duration::days(3);
        let age_days = (now - week_mid).num_seconds().max(0) as f64 / 86400.0;
        let weight = 0.5f64.powf(age_days / HALF_LIFE_DAYS);
        let e = acc.entry(term.to_string()).or_insert_with(|| Acc {
            decayed: 0.0,
            secs: 0,
            recent: 0,
            hits: 0,
            per_app: HashMap::new(),
        });
        e.decayed += a.secs as f64 * weight;
        e.secs += a.secs;
        if age_days <= 14.0 {
            e.recent += a.secs;
        }
        e.hits += a.hits;
        if !a.app.is_empty() {
            *e.per_app.entry(a.app.clone()).or_insert(0) += a.secs;
        }
    };

    for (week, terms) in &store.weeks {
        for (term, a) in terms {
            add(week, term, a);
        }
    }
    for (week, terms) in &hot_weeks {
        for (term, a) in terms {
            add(week, term, a);
        }
    }
    seen_hits += hot_titles.len();
    seen_hits += store.weeks.values().flat_map(|w| w.values()).map(|a| a.hits as usize).sum::<usize>();

    let mut cands: Vec<(String, Acc)> = acc
        .into_iter()
        .filter(|(_, a)| a.decayed >= MIN_TOPIC_SECS * 0.5 && a.secs as f64 >= MIN_TOPIC_SECS && a.hits >= MIN_HITS)
        .collect();
    cands.sort_by(|a, b| b.1.decayed.partial_cmp(&a.1.decayed).unwrap_or(std::cmp::Ordering::Equal));

    // Prefer "machine learning" over "machine" and "learning" when the phrase explains
    // most of the time those single words got.
    let single: HashMap<&str, u64> = cands
        .iter()
        .filter(|(t, _)| !t.contains(' '))
        .map(|(t, a)| (t.as_str(), a.secs))
        .collect();
    let mut shadowed: HashSet<String> = HashSet::new();
    for (t, a) in &cands {
        if let Some((x, y)) = t.split_once(' ') {
            for part in [x, y] {
                if let Some(&s) = single.get(part) {
                    if a.secs as f64 >= 0.6 * s as f64 {
                        shadowed.insert(part.to_string());
                    }
                }
            }
        }
    }

    let topics: Vec<Topic> = cands
        .into_iter()
        .filter(|(t, _)| !shadowed.contains(t))
        .take(MAX_TOPICS)
        .map(|(term, a)| Topic {
            term,
            minutes: a.secs / 60,
            recent_minutes: a.recent / 60,
            app: a.per_app.into_iter().max_by_key(|(_, s)| *s).map(|(n, _)| n).unwrap_or_default(),
        })
        .collect();

    TopicsReport {
        ready: !topics.is_empty(),
        message: if topics.is_empty() {
            "No clear topics yet. They appear after a few hours of reading and browsing.".to_string()
        } else {
            format!("Based on {} recorded page and document titles.", seen_hits)
        },
        titles_seen: seen_hits,
        topics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn browser_titles_become_subjects_without_the_app_or_site() {
        let t = terms_of("Transformers explained - YouTube - Google Chrome", "Google Chrome");
        assert!(t.contains(&"transformers".to_string()));
        assert!(t.contains(&"explained".to_string()));
        assert!(t.contains(&"transformers explained".to_string()));
        for bad in ["google", "chrome", "youtube", "google chrome"] {
            assert!(!t.contains(&bad.to_string()), "{bad} should have been dropped");
        }
    }

    #[test]
    fn phrases_do_not_span_the_separators_of_a_title() {
        let t = terms_of("Machine learning - Wikipedia | Neural networks", "Microsoft Edge");
        assert!(t.contains(&"machine learning".to_string()));
        assert!(t.contains(&"neural networks".to_string()));
        assert!(!t.contains(&"learning wikipedia".to_string()));
    }

    #[test]
    fn segments_with_an_email_address_are_skipped() {
        let t = terms_of("Inbox - robin@example.com - Gmail - Google Chrome", "Google Chrome");
        assert!(!t.iter().any(|w| w.contains("robin") || w.contains("example")));
        assert!(t.contains(&"gmail".to_string()));
    }

    #[test]
    fn ids_numbers_and_stop_words_are_ignored() {
        let t = terms_of("The 2026 report a3f9c2d1e8b7 for you", "Notepad");
        assert_eq!(t, vec!["report".to_string()]);
    }

    fn at(day: i64, secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000 + day * 86_400 + secs, 0).unwrap()
    }

    #[test]
    fn time_on_screen_decides_the_weight_and_old_weeks_still_count() {
        let app = Uuid::from_u128(1);
        let mut apps = HashMap::new();
        apps.insert(
            app,
            AppInfo {
                app_id: app,
                application_name: "Google Chrome".into(),
                executable_name: "chrome.exe".into(),
                executable_path: None,
                category: None,
                first_seen: at(0, 0),
                last_seen: at(0, 0),
            },
        );
        let mut titles = Vec::new();
        let mut sessions = Vec::new();
        for d in 0..6 {
            titles.push(TitleRow { at: at(d, 0), app_id: app, title: "Rust ownership explained - Google Chrome".into() });
            sessions.push(AppRow {
                id: Uuid::new_v4(),
                device_id: Uuid::from_u128(9),
                app_id: app,
                window_title: None,
                started_at: at(d, 0),
                ended_at: at(d, 400),
                duration_secs: 400,
                active_secs: 400,
                tz_offset_min: 0,
                redacted: false,
            });
        }
        let report = compute(&titles, &sessions, &apps, &TermStore::default(), at(6, 0));
        assert!(report.ready);
        assert_eq!(report.topics[0].app, "Google Chrome");
        assert!(report.topics.iter().any(|t| t.term == "rust ownership" || t.term == "ownership explained"));
        // 6 sightings x 400 s = 40 minutes
        assert!(report.topics[0].minutes >= 39);
    }
}
