// audit.rs
//
// An append-only record of what the app itself did: launches (including blocked ones),
// pausing, consent, deletions, exports and integrity checks. Shown in the Forensics view
// and included in the exported report.
//
// Each line carries a hash of the line before it, like the usage chain in integrity.rs, so
// editing or removing an entry later is detectable. The same limits apply: someone who can
// rewrite the whole file and recompute every hash would not be caught.

use crate::storage::database::PATH;
use chrono::Utc;
use csv::{ReaderBuilder, WriterBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::sync::Mutex;

pub const AUDIT_FILE: &str = "audit.csv";
const HEADERS: [&str; 5] = ["at", "action", "detail", "outcome", "hash"];
const GENESIS: &str = "GENESIS";

/// Holds the hash of the newest line (None until it has been read from disk). Locking it
/// also keeps writes from different threads from interleaving.
static STATE: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: String,
    pub action: String,
    pub detail: String,
    pub outcome: String,
    #[serde(default)]
    pub hash: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditVerify {
    pub ok: bool,
    pub entries: usize,
    pub message: String,
}

fn line_hash(prev: &str, at: &str, action: &str, detail: &str, outcome: &str) -> String {
    let mut h = Sha256::new();
    for part in [prev, at, action, detail, outcome] {
        h.update(part.as_bytes());
        h.update(b"|");
    }
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

fn path() -> std::path::PathBuf {
    Path::new(PATH).join(AUDIT_FILE)
}

fn read_all() -> Vec<AuditEntry> {
    let Ok(mut rdr) = crate::storage::crypto::csv_reader(&path(), true) else {
        return Vec::new();
    };
    rdr.deserialize::<AuditEntry>().filter_map(|r| r.ok()).collect()
}

/// Files written by an earlier version have no hash column. Add it, chaining the old lines
/// from the moment of the upgrade.
fn migrate_if_needed() {
    let Ok(text) = crate::storage::crypto::read_string(&path()) else { return };
    let first = text.lines().next().unwrap_or("");
    if first.is_empty() || first.trim_end().ends_with(",hash") {
        return;
    }
    let entries = read_all();
    let tmp = Path::new(PATH).join("audit.csv.tmp");
    let Ok(mut w) = crate::storage::crypto::writer(&tmp) else { return };
    let _ = w.write_record(HEADERS);
    let mut prev = GENESIS.to_string();
    for e in &entries {
        prev = line_hash(&prev, &e.at, &e.action, &e.detail, &e.outcome);
        let _ = w.write_record([&e.at, &e.action, &e.detail, &e.outcome, &prev]);
    }
    if w.flush().is_ok() {
        drop(w);
        let _ = fs::rename(&tmp, path());
    }
}

/// Adds one line. Never fails loudly: a problem here must not stop the app.
pub fn log(action: &str, detail: &str, outcome: &str) {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = Path::new(PATH);
    let _ = fs::create_dir_all(dir);
    if !crate::storage::crypto::unlocked() {
        return;
    }

    if state.is_none() {
        migrate_if_needed();
        let tip = read_all()
            .last()
            .map(|e| e.hash.clone())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| GENESIS.to_string());
        *state = Some(tip);
    }
    let prev = state.clone().unwrap_or_else(|| GENESIS.to_string());

    let p = path();
    let needs_header = fs::metadata(&p).map(|m| m.len() == 0).unwrap_or(true);
    let Ok(file) = OpenOptions::new().create(true).append(true).open(&p) else {
        return;
    };
    let at = Utc::now().to_rfc3339();
    let hash = line_hash(&prev, &at, action, detail, outcome);

    let mut w = WriterBuilder::new().has_headers(false).from_writer(crate::storage::crypto::Sealed::new(file));
    if needs_header {
        let _ = w.write_record(HEADERS);
    }
    if w.write_record([at.as_str(), action, detail, outcome, hash.as_str()]).is_ok() && w.flush().is_ok() {
        *state = Some(hash);
    }
}

/// The newest `limit` entries, newest first.
pub fn recent(limit: usize) -> Vec<AuditEntry> {
    read_all().into_iter().rev().take(limit).collect()
}

pub fn count() -> usize {
    read_all().len()
}

pub fn verify() -> AuditVerify {
    let entries = read_all();
    let mut prev = GENESIS.to_string();
    for (i, e) in entries.iter().enumerate() {
        let expected = line_hash(&prev, &e.at, &e.action, &e.detail, &e.outcome);
        if e.hash != expected {
            return AuditVerify {
                ok: false,
                entries: entries.len(),
                message: format!("Entry {} was changed or an earlier entry was removed.", i + 1),
            };
        }
        prev = e.hash.clone();
    }
    AuditVerify {
        ok: true,
        entries: entries.len(),
        message: format!("All {} audit entries are in order.", entries.len()),
    }
}
