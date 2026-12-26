// integrity.rs
//
// Tamper evidence for app_usage.csv. Every usage row gets a line in integrity.csv holding
//     row_hash = SHA-256( previous row_hash | the row's fields )
// so changing, removing, inserting or reordering any earlier row breaks every hash after it.
//
// This detects edits made after a row was recorded. It cannot prove that rows recorded
// before this file existed were genuine, and someone who can rewrite BOTH files and
// recompute the whole chain would not be caught. State that limit in the report.

use crate::storage::audit;
use crate::storage::database::{AppRow, PATH};
use csv::{ReaderBuilder, WriterBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::path::Path;

pub const INTEGRITY_FILE: &str = "integrity.csv";
const USAGE_FILE: &str = "app_usage.csv";
pub const GENESIS: &str = "GENESIS";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainRow {
    pub id: String,
    pub row_hash: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub usage_rows: usize,
    pub chain_rows: usize,
    pub first_bad_row: Option<usize>,
    pub message: String,
}

/// One text line per row, built only from the row's own values.
fn canonical(r: &AppRow) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        r.id,
        r.device_id,
        r.app_id,
        r.window_title.as_deref().unwrap_or(""),
        r.started_at.timestamp_nanos_opt().unwrap_or(0),
        r.ended_at.timestamp_nanos_opt().unwrap_or(0),
        r.duration_secs,
        r.active_secs,
        r.tz_offset_min,
        r.redacted
    )
}

pub fn chain_hash(prev: &str, row: &AppRow) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"|");
    h.update(canonical(row).as_bytes());
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

fn chain_path() -> std::path::PathBuf {
    Path::new(PATH).join(INTEGRITY_FILE)
}

pub fn read_chain() -> Vec<ChainRow> {
    let Ok(mut rdr) = crate::storage::crypto::csv_reader(&chain_path(), false) else {
        return Vec::new();
    };
    rdr.deserialize::<ChainRow>().filter_map(|r| r.ok()).collect()
}

/// Adds the chain line for a row that has just been written. Returns the new chain tip.
pub fn append(row: &AppRow, prev_tip: &str) -> Result<String, String> {
    let prev = if prev_tip.is_empty() { GENESIS } else { prev_tip };
    let hash = chain_hash(prev, row);
    let path = chain_path();
    let needs_header = fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(true);
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let mut w = WriterBuilder::new().has_headers(false).from_writer(crate::storage::crypto::Sealed::new(file));
    if needs_header {
        w.write_record(["id", "row_hash"]).map_err(|e| e.to_string())?;
    }
    w.write_record([row.id.to_string(), hash.clone()])
        .map_err(|e| e.to_string())?;
    w.flush().map_err(|e| e.to_string())?;
    Ok(hash)
}

/// Writes the chain again from scratch for exactly these rows (atomic). Used after an
/// intentional change to the usage file: retention, delete, or an explicit re-baseline.
pub fn rebuild(rows: &[AppRow]) -> Result<String, String> {
    let dir = Path::new(PATH);
    let _ = fs::create_dir_all(dir);
    let tmp = dir.join("integrity.csv.tmp");
    let mut tip = GENESIS.to_string();
    {
        let mut w = crate::storage::crypto::writer(&tmp)
            .map_err(|e| e.to_string())?;
        w.write_record(["id", "row_hash"]).map_err(|e| e.to_string())?;
        for r in rows {
            tip = chain_hash(&tip, r);
            w.write_record([r.id.to_string(), tip.clone()])
                .map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, chain_path()).map_err(|e| e.to_string())?;
    Ok(tip)
}

/// Run once at start-up. Rows that were written before the chain existed (or while it
/// could not be written) are added to the end; anything that does not line up is left
/// alone so that `verify` can report it. Returns the chain tip to continue from.
pub fn reconcile(rows: &[AppRow]) -> String {
    let chain = read_chain();
    let prefix_matches = chain.len() <= rows.len()
        && chain.iter().zip(rows.iter()).all(|(c, r)| c.id == r.id.to_string());

    let mut tip = chain
        .last()
        .map(|c| c.row_hash.clone())
        .unwrap_or_else(|| GENESIS.to_string());

    if !prefix_matches {
        audit::log(
            "integrity",
            "usage file and integrity log do not line up at start-up",
            "alert: run Verify in Forensics",
        );
        return tip;
    }

    if chain.len() < rows.len() {
        let added = rows.len() - chain.len();
        for r in &rows[chain.len()..] {
            match append(r, &tip) {
                Ok(h) => tip = h,
                Err(_) => break,
            }
        }
        audit::log(
            "integrity",
            &format!("chain extended over {added} rows that had no entry yet"),
            "ok",
        );
    }
    tip
}

/// Reads app_usage.csv from disk (not from memory) and checks it against the chain.
pub fn verify() -> VerifyReport {
    let usage_path = Path::new(PATH).join(USAGE_FILE);
    let mut rdr = match crate::storage::crypto::csv_reader(&usage_path, false) {
        Ok(r) => r,
        Err(e) => {
            return VerifyReport {
                ok: false,
                usage_rows: 0,
                chain_rows: 0,
                first_bad_row: None,
                message: format!("Could not read the usage file: {e}"),
            }
        }
    };

    let mut rows: Vec<AppRow> = Vec::new();
    for (i, rec) in rdr.deserialize::<AppRow>().enumerate() {
        match rec {
            Ok(r) => rows.push(r),
            Err(_) => {
                return VerifyReport {
                    ok: false,
                    usage_rows: rows.len(),
                    chain_rows: read_chain().len(),
                    first_bad_row: Some(i + 1),
                    message: format!("Row {} of the usage file cannot be read.", i + 1),
                }
            }
        }
    }

    let chain = read_chain();
    let fail = |row: usize, why: &str| VerifyReport {
        ok: false,
        usage_rows: rows.len(),
        chain_rows: chain.len(),
        first_bad_row: Some(row),
        message: format!("Row {row}: {why}"),
    };

    let mut prev = GENESIS.to_string();
    for (i, r) in rows.iter().enumerate() {
        let Some(c) = chain.get(i) else {
            return fail(
                i + 1,
                "has no entry in the integrity log yet. This is normal for very recent rows; run Verify again after a minute.",
            );
        };
        if c.id != r.id.to_string() {
            return fail(i + 1, "does not match the integrity log (a row was replaced, removed or reordered).");
        }
        let expected = chain_hash(&prev, r);
        if expected != c.row_hash {
            return fail(i + 1, "was changed after it was recorded.");
        }
        prev = c.row_hash.clone();
    }

    if chain.len() > rows.len() {
        return VerifyReport {
            ok: false,
            usage_rows: rows.len(),
            chain_rows: chain.len(),
            first_bad_row: Some(rows.len() + 1),
            message: format!(
                "The integrity log has {} more entries than the usage file, so rows were removed.",
                chain.len() - rows.len()
            ),
        };
    }

    VerifyReport {
        ok: true,
        usage_rows: rows.len(),
        chain_rows: chain.len(),
        first_bad_row: None,
        message: format!("All {} rows match the integrity log.", rows.len()),
    }
}
