// nlp.rs
//
// Light text processing that decides which kind of app something is
// (Engineering, Design, Comms, Personal, Web or Other).
//
// The categories and keywords match the ones the dashboard has always used, but the
// work now happens once, in the backend, and matches whole words instead of substrings
// (so "Code.exe" is Engineering, and a hypothetical "Barcode Scanner" is not).
//
//   1. Tokenise: split on punctuation, camelCase and letter/digit boundaries, lower-case,
//      and drop filler such as "exe" and bare numbers.
//        "WindowsTerminal.exe" -> [windows, terminal]      "idea64.exe" -> [idea]
//   2. Score the app and executable name against a keyword list per category. A keyword
//      of five or more letters also matches longer words that start with it ("terminal"
//      matches "terminals"); shorter ones must match exactly.
//   3. Only if the name says nothing, look at window titles as a weak second opinion.
//      Titles are never read for sessions that policy.rs redacted, and at least three
//      points of evidence are needed before a title can decide.
//
// A category already stored in apps.csv always wins. Pure functions, no I/O.

#![allow(dead_code)]

use crate::storage::database::{AppInfo, AppRow};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub const CATEGORIES: [&str; 6] = ["Engineering", "Design", "Comms", "Personal", "Web", "Other"];

/// Category name, then its keywords. Order matters: it breaks ties, so an app that matches
/// two categories equally is placed in the earlier one.
const LEXICON: [(&str, &[&str]); 5] = [
    (
        "Engineering",
        &[
            "code",
            "vscode",
            "studio",
            "terminal",
            "powershell",
            "pwsh",
            "cmd",
            "ghostty",
            "git",
            "github",
            "gitlab",
            "gitkraken",
            "idea",
            "intellij",
            "pycharm",
            "webstorm",
            "clion",
            "goland",
            "rider",
            "docker",
            "postman",
            "sublime",
            "vim",
            "neovim",
            "devenv",
            "wsl",
            "bash",
            "cursor",
            "wezterm",
            "alacritty",
        ],
    ),
    (
        "Design",
        &[
            "figma",
            "photoshop",
            "illustrator",
            "sketch",
            "blender",
            "canva",
            "affinity",
            "premiere",
            "davinci",
            "inkscape",
            "gimp",
        ],
    ),
    (
        "Comms",
        &[
            "slack",
            "teams",
            "zoom",
            "outlook",
            "discord",
            "whatsapp",
            "telegram",
            "mail",
            "skype",
            "thunderbird",
            "signal",
        ],
    ),
    (
        "Personal",
        &[
            "spotify", "music", "obsidian", "kindle", "vlc", "netflix", "steam", "onenote",
            "notion",
        ],
    ),
    (
        "Web",
        &[
            "chrome", "edge", "firefox", "brave", "opera", "browser", "safari",
        ],
    ),
];

const FILLER: [&str; 8] = ["exe", "app", "the", "and", "of", "for", "new", "untitled"];

/// Minimum points of evidence before window titles are allowed to decide a category.
const MIN_TITLE_SCORE: u32 = 3;
const NAME_WEIGHT: u32 = 3;
const TITLE_WEIGHT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Lower,
    Upper,
    Digit,
}

/// Splits text into lower-case word tokens. See the module comment for the rules.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<Kind> = None;

    let mut flush = |cur: &mut String| {
        if cur.chars().count() >= 2
            && !cur.chars().all(|c| c.is_ascii_digit())
            && !FILLER.contains(&cur.as_str())
        {
            tokens.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };

    for ch in text.chars() {
        if !ch.is_alphanumeric() {
            flush(&mut cur);
            prev = None;
            continue;
        }
        let kind = if ch.is_ascii_digit() {
            Kind::Digit
        } else if ch.is_uppercase() {
            Kind::Upper
        } else {
            Kind::Lower
        };
        let boundary = matches!(
            (prev, kind),
            (Some(Kind::Lower), Kind::Upper)
                | (Some(Kind::Lower), Kind::Digit)
                | (Some(Kind::Upper), Kind::Digit)
                | (Some(Kind::Digit), Kind::Lower)
                | (Some(Kind::Digit), Kind::Upper)
        );
        if boundary {
            flush(&mut cur);
        }
        cur.extend(ch.to_lowercase());
        prev = Some(kind);
    }
    flush(&mut cur);
    tokens
}

fn keyword_matches(token: &str, keyword: &str) -> bool {
    if keyword.chars().count() >= 5 {
        token.starts_with(keyword)
    } else {
        token == keyword
    }
}

/// How many distinct keywords of `keywords` appear in `tokens`.
fn hits(tokens: &[String], keywords: &[&str]) -> u32 {
    keywords
        .iter()
        .filter(|k| tokens.iter().any(|t| keyword_matches(t, k)))
        .count() as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classification {
    pub category: &'static str,
    /// Evidence behind the decision. 0 means nothing matched, so the category is "Other".
    pub score: u32,
}

/// Classifies one app from its display name, executable name and (optionally) some of its
/// window titles. Callers must not pass titles of redacted sessions.
pub fn classify(app_name: &str, exe_name: &str, titles: &[&str]) -> Classification {
    let mut name_tokens = tokenize(app_name);
    name_tokens.extend(tokenize(exe_name));

    let mut best: (&'static str, u32) = ("Other", 0);
    for (category, keywords) in LEXICON.iter() {
        let score = hits(&name_tokens, keywords) * NAME_WEIGHT;
        if score > best.1 {
            best = (category, score);
        }
    }
    if best.1 > 0 {
        return Classification {
            category: best.0,
            score: best.1,
        };
    }

    // The name gave no clue: let titles vote, one point per keyword per title.
    let mut totals: Vec<u32> = vec![0; LEXICON.len()];
    for title in titles {
        let tokens = tokenize(title);
        for (i, (_, keywords)) in LEXICON.iter().enumerate() {
            totals[i] += hits(&tokens, keywords) * TITLE_WEIGHT;
        }
    }
    for (i, (category, _)) in LEXICON.iter().enumerate() {
        if totals[i] >= MIN_TITLE_SCORE && totals[i] > best.1 {
            best = (category, totals[i]);
        }
    }
    Classification {
        category: best.0,
        score: best.1,
    }
}

/// Maps a stored category string to its canonical spelling, if it is one we know.
pub fn canonical_category(raw: &str) -> Option<&'static str> {
    CATEGORIES
        .iter()
        .copied()
        .find(|c| c.eq_ignore_ascii_case(raw.trim()))
}

/// The category for an app: the one saved in apps.csv if it is valid, otherwise classified.
pub fn category_for(info: &AppInfo, titles: &[&str]) -> &'static str {
    if let Some(c) = info.category.as_deref().and_then(canonical_category) {
        return c;
    }
    classify(&info.application_name, &info.executable_name, titles).category
}

/// Up to `per_app` of the most recent window titles for each app, newest first.
/// Redacted sessions and blank titles are skipped, so sensitive titles never reach `classify`.
pub fn recent_titles(rows: &[AppRow], per_app: usize) -> HashMap<Uuid, Vec<String>> {
    let mut idx: Vec<&AppRow> = rows.iter().collect();
    idx.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    let mut out: HashMap<Uuid, Vec<String>> = HashMap::new();
    for r in idx {
        if r.redacted {
            continue;
        }
        let Some(t) = r.window_title.as_deref() else {
            continue;
        };
        let t = t.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("redacted") {
            continue;
        }
        let v = out.entry(r.app_id).or_default();
        if v.len() < per_app {
            v.push(t.to_string());
        }
    }
    out
}

/// Category for every app in `apps`. Redacted titles are never used (see `recent_titles`).
pub fn categorize_all(
    apps: &HashMap<Uuid, AppInfo>,
    rows: &[AppRow],
) -> HashMap<Uuid, &'static str> {
    let titles = recent_titles(rows, 20);
    apps.iter()
        .map(|(id, info)| {
            let t: Vec<&str> = titles
                .get(id)
                .map(|v| v.iter().map(|s| s.as_str()).collect())
                .unwrap_or_default();
            (*id, category_for(info, &t))
        })
        .collect()
}

/// Lower-case names of categories that are used for display, as a set (handy in tests).
pub fn category_set() -> HashSet<&'static str> {
    CATEGORIES.iter().copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn toks(s: &str) -> Vec<String> {
        tokenize(s)
    }

    #[test]
    fn tokenizer_handles_camel_case_punctuation_and_digits() {
        assert_eq!(toks("WindowsTerminal.exe"), vec!["windows", "terminal"]);
        assert_eq!(toks("Code.exe"), vec!["code"]);
        assert_eq!(toks("idea64.exe"), vec!["idea"]);
        assert_eq!(toks("ms-teams.exe"), vec!["ms", "teams"]);
        assert_eq!(toks("Visual Studio Code"), vec!["visual", "studio", "code"]);
        assert_eq!(toks("  ...  "), Vec::<String>::new());
        assert_eq!(toks("2026 42"), Vec::<String>::new());
    }

    #[test]
    fn tokenizer_keeps_unicode_words() {
        assert_eq!(toks("Zoom – Réunion"), vec!["zoom", "réunion"]);
    }

    #[test]
    fn classifies_common_apps_by_name() {
        let c = |name: &str, exe: &str| classify(name, exe, &[]).category;
        assert_eq!(c("Visual Studio Code", "Code.exe"), "Engineering");
        assert_eq!(c("Windows Terminal", "WindowsTerminal.exe"), "Engineering");
        assert_eq!(c("Figma", "Figma.exe"), "Design");
        assert_eq!(c("Slack", "slack.exe"), "Comms");
        assert_eq!(c("Microsoft Teams", "ms-teams.exe"), "Comms");
        assert_eq!(c("Spotify", "Spotify.exe"), "Personal");
        assert_eq!(c("Google Chrome", "chrome.exe"), "Web");
        assert_eq!(c("Mystery Tool", "mystery.exe"), "Other");
    }

    #[test]
    fn short_keywords_need_an_exact_word() {
        // "code" must not match inside another word, "vim" must not match "vimeo"
        assert_eq!(
            classify("Barcode Scanner", "barcode.exe", &[]).category,
            "Other"
        );
        assert_eq!(classify("Vimeo Player", "vimeo.exe", &[]).category, "Other");
        assert_eq!(classify("Vim", "vim.exe", &[]).category, "Engineering");
    }

    #[test]
    fn long_keywords_match_word_prefixes() {
        assert_eq!(
            classify("Terminals", "terminals.exe", &[]).category,
            "Engineering"
        );
    }

    #[test]
    fn name_beats_titles() {
        // A browser showing a code page is still a browser.
        let titles = ["github pull request", "rust code review", "git diff"];
        assert_eq!(
            classify("Google Chrome", "chrome.exe", &titles).category,
            "Web"
        );
    }

    #[test]
    fn titles_decide_only_with_enough_evidence() {
        let strong = ["git commit docker", "vim bash", "terminal"];
        let c = classify("Mystery Tool", "mystery.exe", &strong);
        assert_eq!(c.category, "Engineering");
        assert!(c.score >= MIN_TITLE_SCORE);

        // one stray keyword is not enough
        let weak = ["notes about the spotify launch"];
        assert_eq!(
            classify("Mystery Tool", "mystery.exe", &weak).category,
            "Other"
        );
    }

    #[test]
    fn stored_category_wins_and_is_canonicalised() {
        let mut info = AppInfo {
            app_id: Uuid::new_v4(),
            application_name: "Slack".into(),
            executable_name: "slack.exe".into(),
            executable_path: None,
            category: Some("design".into()),
            first_seen: Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap(),
            last_seen: Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap(),
        };
        assert_eq!(category_for(&info, &[]), "Design");
        info.category = Some("not a category".into());
        assert_eq!(category_for(&info, &[]), "Comms"); // invalid value is ignored
        info.category = None;
        assert_eq!(category_for(&info, &[]), "Comms");
    }

    #[test]
    fn redacted_and_blank_titles_are_never_collected() {
        let app = Uuid::new_v4();
        let t0 = Utc.with_ymd_and_hms(2026, 12, 10, 9, 0, 0).unwrap();
        let mk = |title: Option<&str>, redacted: bool, mins: i64| AppRow {
            id: Uuid::new_v4(),
            device_id: Uuid::nil(),
            app_id: app,
            window_title: title.map(|s| s.to_string()),
            started_at: t0 + chrono::Duration::minutes(mins),
            ended_at: t0 + chrono::Duration::minutes(mins + 1),
            duration_secs: 60,
            active_secs: 60,
            tz_offset_min: 0,
            redacted,
        };
        let rows = vec![
            mk(Some("secret chat with alice"), true, 0),
            mk(Some("Redacted"), false, 1),
            mk(Some("   "), false, 2),
            mk(None, false, 3),
            mk(Some("notes.md"), false, 4),
            mk(Some("todo.md"), false, 5),
        ];
        let got = recent_titles(&rows, 10);
        assert_eq!(got[&app], vec!["todo.md", "notes.md"]); // newest first, nothing sensitive
        assert_eq!(recent_titles(&rows, 1)[&app], vec!["todo.md"]); // capped
    }

    #[test]
    fn every_lexicon_category_is_a_known_category() {
        let known = category_set();
        for (c, _) in LEXICON.iter() {
            assert!(known.contains(c));
        }
    }
}
