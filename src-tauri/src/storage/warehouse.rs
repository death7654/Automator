// warehouse.rs
//
// The data warehouse: long-term storage that keeps what the models need in about 5% of the
// space of the CSV files.
//
//   hot tier   app_usage.csv and titles.csv hold the last few days (hot_days, default 14)
//              exactly as recorded, so forensics, the integrity chain and the audit trail
//              work on full-detail records.
//   cold tier  older sessions are moved into compact column files in warehouse/part-*.ptw.
//              A manifest lists them with a SHA-256 each, chained together, so a changed or
//              missing file is detected.
//   topics     the title trail (titles.csv) is folded into per-week keyword totals in
//              warehouse/terms.json before the raw titles are dropped.
//
// What the cold tier keeps: app, device, start time, length, active time, time zone and the
// redacted flag, which is everything analytics/ and intelligence/ read. What it drops: the
// row id (re-created from the file name and position when loaded), sub-millisecond time, and
// window titles except for the newest few per app, which the app classifier uses.
//
// File layout of one .ptw file (all numbers are LEB128 varints, signed ones zig-zag):
//   "PTW1", row count,
//   apps (count, 16-byte ids), attributes (count; device id, tz offset, redacted),
//   titles (count; length and UTF-8 bytes),
//   then seven columns, each holding one varint per row:
//   app index, start (ms, difference from the previous row), length (ms), duration (s),
//   active (s), attribute index, title index (0 = none).

use crate::storage::audit;
use crate::storage::database::{AppRow, PATH};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAGIC: &[u8; 4] = b"PTW1";
const DIR: &str = "warehouse";
const MANIFEST: &str = "manifest.json";
const TERMS: &str = "terms.json";
const GENESIS: &str = "GENESIS";
/// Window titles kept per app in each archive file (the classifier reads the newest 20).
const TITLES_PER_APP: usize = 20;
const MAX_ROWS: u64 = 50_000_000;

pub fn dir() -> PathBuf {
    Path::new(PATH).join(DIR)
}

// ------------------------------------------------------------------ varints

fn put_varint(out: &mut Vec<u8>, mut n: u64) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn put_zigzag(out: &mut Vec<u8>, n: i64) {
    put_varint(out, ((n << 1) ^ (n >> 63)) as u64);
}

struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn varint(&mut self) -> Result<u64, String> {
        let mut n: u64 = 0;
        let mut shift: u32 = 0;
        loop {
            if shift >= 64 {
                return Err("archive has an invalid number".into());
            }
            let b = *self.buf.get(self.pos).ok_or("archive is truncated")?;
            self.pos += 1;
            n |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(n);
            }
            shift += 7;
        }
    }

    fn zigzag(&mut self) -> Result<i64, String> {
        let v = self.varint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("archive has an invalid length")?;
        let s = self.buf.get(self.pos..end).ok_or("archive is truncated")?;
        self.pos = end;
        Ok(s)
    }

    fn uuid(&mut self) -> Result<Uuid, String> {
        let b: [u8; 16] = self.take(16)?.try_into().map_err(|_| "bad id".to_string())?;
        Ok(Uuid::from_bytes(b))
    }
}

// ------------------------------------------------------------------ encode and decode

/// Keeps the window title on only the newest few rows per app and removes it everywhere
/// else, so the archive stays small and the classifier still has recent evidence.
/// Redacted rows never keep a title. `rows` must be in time order.
pub fn trim_titles(rows: &mut [AppRow]) {
    let mut kept: HashMap<Uuid, usize> = HashMap::new();
    for r in rows.iter_mut().rev() {
        let usable = !r.redacted
            && r.window_title
                .as_deref()
                .map(|t| {
                    let t = t.trim();
                    !t.is_empty() && !t.eq_ignore_ascii_case("redacted")
                })
                .unwrap_or(false);
        if usable {
            let n = kept.entry(r.app_id).or_insert(0);
            if *n < TITLES_PER_APP {
                *n += 1;
                continue;
            }
        }
        r.window_title = None;
    }
}

fn index_of<K: std::hash::Hash + Eq + Clone>(map: &mut HashMap<K, usize>, list: &mut Vec<K>, key: K) -> usize {
    if let Some(&i) = map.get(&key) {
        return i;
    }
    let i = list.len();
    list.push(key.clone());
    map.insert(key, i);
    i
}

pub fn encode(rows: &[AppRow]) -> Vec<u8> {
    let mut apps: Vec<Uuid> = Vec::new();
    let mut app_ix: HashMap<Uuid, usize> = HashMap::new();
    let mut attrs: Vec<(Uuid, i16, bool)> = Vec::new();
    let mut attr_ix: HashMap<(Uuid, i16, bool), usize> = HashMap::new();
    let mut titles: Vec<String> = Vec::new();
    let mut title_ix: HashMap<String, usize> = HashMap::new();

    let mut cols: [Vec<u8>; 7] = Default::default();
    let mut prev_start: i64 = 0;
    for r in rows {
        let a = index_of(&mut app_ix, &mut apps, r.app_id);
        let t = index_of(&mut attr_ix, &mut attrs, (r.device_id, r.tz_offset_min, r.redacted));
        let title = match r.window_title.as_deref() {
            Some(s) if !s.trim().is_empty() => index_of(&mut title_ix, &mut titles, s.to_string()) + 1,
            _ => 0,
        };
        let start = r.started_at.timestamp_millis();
        let len = (r.ended_at.timestamp_millis() - start).max(0) as u64;

        put_varint(&mut cols[0], a as u64);
        put_zigzag(&mut cols[1], start - prev_start);
        prev_start = start;
        put_varint(&mut cols[2], len);
        put_varint(&mut cols[3], r.duration_secs);
        put_varint(&mut cols[4], r.active_secs);
        put_varint(&mut cols[5], t as u64);
        put_varint(&mut cols[6], title as u64);
    }

    let mut out: Vec<u8> = Vec::with_capacity(rows.len() * 12 + 256);
    out.extend_from_slice(MAGIC);
    put_varint(&mut out, rows.len() as u64);
    put_varint(&mut out, apps.len() as u64);
    for a in &apps {
        out.extend_from_slice(a.as_bytes());
    }
    put_varint(&mut out, attrs.len() as u64);
    for (device, tz, redacted) in &attrs {
        out.extend_from_slice(device.as_bytes());
        put_zigzag(&mut out, *tz as i64);
        out.push(u8::from(*redacted));
    }
    put_varint(&mut out, titles.len() as u64);
    for t in &titles {
        put_varint(&mut out, t.len() as u64);
        out.extend_from_slice(t.as_bytes());
    }
    for c in &cols {
        out.extend_from_slice(c);
    }
    out
}

/// Row ids are not stored. They are rebuilt from the file name and the row's position, so
/// they are the same every time the file is loaded.
fn derived_id(name: &str, index: usize) -> Uuid {
    let digest = Sha256::digest(name.as_bytes());
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&digest[..8]);
    b[8..].copy_from_slice(&(index as u64).to_be_bytes());
    Uuid::from_bytes(b)
}

pub fn decode(buf: &[u8], name: &str) -> Result<Vec<AppRow>, String> {
    if buf.len() < 5 || &buf[..4] != MAGIC {
        return Err(format!("{name} is not a PersonaTrace archive"));
    }
    let mut c = Cursor { buf, pos: 4 };
    let n = c.varint()?;
    if n > MAX_ROWS {
        return Err(format!("{name} claims an impossible number of rows"));
    }
    let n = n as usize;

    let n_apps = c.varint()? as usize;
    let mut apps = Vec::with_capacity(n_apps.min(4096));
    for _ in 0..n_apps {
        apps.push(c.uuid()?);
    }
    let n_attrs = c.varint()? as usize;
    let mut attrs: Vec<(Uuid, i16, bool)> = Vec::with_capacity(n_attrs.min(4096));
    for _ in 0..n_attrs {
        let device = c.uuid()?;
        let tz = c.zigzag()? as i16;
        let redacted = c.take(1)?[0] != 0;
        attrs.push((device, tz, redacted));
    }
    let n_titles = c.varint()? as usize;
    let mut titles: Vec<String> = Vec::with_capacity(n_titles.min(65536));
    for _ in 0..n_titles {
        let len = c.varint()? as usize;
        titles.push(String::from_utf8_lossy(c.take(len)?).into_owned());
    }

    let mut cols: Vec<Vec<u64>> = Vec::with_capacity(7);
    for k in 0..7 {
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(if k == 1 { c.zigzag()? as u64 } else { c.varint()? });
        }
        cols.push(v);
    }
    if c.pos != buf.len() {
        return Err(format!("{name} has unexpected data at the end"));
    }

    let mut rows = Vec::with_capacity(n);
    let mut start: i64 = 0;
    for i in 0..n {
        start += cols[1][i] as i64;
        let app = *apps.get(cols[0][i] as usize).ok_or("archive refers to a missing app")?;
        let (device, tz, redacted) = *attrs.get(cols[5][i] as usize).ok_or("archive refers to a missing attribute")?;
        let started_at = DateTime::<Utc>::from_timestamp_millis(start).ok_or("archive has an invalid time")?;
        let ended_at = DateTime::<Utc>::from_timestamp_millis(start + cols[2][i] as i64)
            .ok_or("archive has an invalid time")?;
        let title = match cols[6][i] as usize {
            0 => None,
            t => Some(titles.get(t - 1).ok_or("archive refers to a missing title")?.clone()),
        };
        rows.push(AppRow {
            id: derived_id(name, i),
            device_id: device,
            app_id: app,
            window_title: title,
            started_at,
            ended_at,
            duration_secs: cols[3][i],
            active_secs: cols[4][i],
            tz_offset_min: tz,
            redacted,
        });
    }
    Ok(rows)
}

// ------------------------------------------------------------------ manifest

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartInfo {
    pub file: String,
    pub rows: usize,
    pub first: DateTime<Utc>,
    pub last: DateTime<Utc>,
    pub bytes: u64,
    pub sha256: String,
    /// SHA-256 of the previous partition's chain value and this file's hash.
    pub chain: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    /// Everything that ended before this moment is in the archive and not in the CSV files.
    pub archived_until: Option<DateTime<Utc>>,
    pub partitions: Vec<PartInfo>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn sha_of(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn chain_of(prev: &str, file_sha: &str) -> String {
    sha_of(format!("{prev}|{file_sha}").as_bytes())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    crate::storage::crypto::write(&tmp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

pub fn read_manifest() -> Result<Manifest, String> {
    let p = dir().join(MANIFEST);
    match fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| format!("the archive manifest is damaged: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Manifest {
            version: 1,
            ..Default::default()
        }),
        Err(e) => Err(e.to_string()),
    }
}

fn write_manifest(m: &Manifest) -> Result<(), String> {
    fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
    write_atomic(&dir().join(MANIFEST), json.as_bytes())
}

fn relink(m: &mut Manifest) {
    let mut prev = GENESIS.to_string();
    for p in &mut m.partitions {
        p.chain = chain_of(&prev, &p.sha256);
        prev = p.chain.clone();
    }
}

pub fn archived_until() -> Option<DateTime<Utc>> {
    read_manifest().ok().and_then(|m| m.archived_until)
}

/// Writes `rows` (in time order, titles already trimmed) as a new archive file and records
/// it in the manifest. Everything that ended before `until` is now considered archived.
pub fn archive_rows(rows: &[AppRow], until: DateTime<Utc>) -> Result<PartInfo, String> {
    let (first, last) = match (rows.first(), rows.last()) {
        (Some(f), Some(l)) => (f.started_at, l.ended_at),
        _ => return Err("nothing to archive".into()),
    };
    let mut manifest = read_manifest()?;
    fs::create_dir_all(dir()).map_err(|e| e.to_string())?;

    let base = format!("part-{}", first.format("%Y-%m-%d"));
    let mut name = format!("{base}.ptw");
    let mut n = 2;
    while dir().join(&name).exists() {
        name = format!("{base}-{n}.ptw");
        n += 1;
    }

    let bytes = encode(rows);
    write_atomic(&dir().join(&name), &bytes)?;

    let info = PartInfo {
        file: name,
        rows: rows.len(),
        first,
        last,
        bytes: bytes.len() as u64,
        sha256: sha_of(&bytes),
        chain: String::new(),
    };
    manifest.partitions.push(info.clone());
    manifest.archived_until = Some(until);
    relink(&mut manifest);
    write_manifest(&manifest)?;
    Ok(manifest.partitions.last().cloned().unwrap_or(info))
}

// ------------------------------------------------------------------ reading everything back

pub struct Loaded {
    pub rows: Vec<AppRow>,
    pub problems: Vec<String>,
}

/// Every archived session, oldest first. A file that cannot be read is skipped and reported.
pub fn load_all() -> Loaded {
    let mut out = Loaded {
        rows: Vec::new(),
        problems: Vec::new(),
    };
    let manifest = match read_manifest() {
        Ok(m) => m,
        Err(e) => {
            out.problems.push(e);
            return out;
        }
    };
    for p in &manifest.partitions {
        let path = dir().join(&p.file);
        let bytes = match crate::storage::crypto::read(&path) {
            Ok(b) => b,
            Err(e) => {
                out.problems.push(format!("archive file {} is missing: {e}", p.file));
                continue;
            }
        };
        if sha_of(&bytes) != p.sha256 {
            out.problems.push(format!("archive file {} was changed after it was written", p.file));
        }
        match decode(&bytes, &p.file) {
            Ok(mut rows) => out.rows.append(&mut rows),
            Err(e) => out.problems.push(format!("archive file {} cannot be read: {e}", p.file)),
        }
    }
    if out.rows.windows(2).any(|w| w[0].started_at > w[1].started_at) {
        out.rows.sort_by_key(|r| r.started_at);
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveVerify {
    pub ok: bool,
    pub partitions: usize,
    pub rows: usize,
    pub bytes: u64,
    pub message: String,
}

pub fn verify() -> ArchiveVerify {
    let manifest = match read_manifest() {
        Ok(m) => m,
        Err(e) => {
            return ArchiveVerify { ok: false, partitions: 0, rows: 0, bytes: 0, message: e };
        }
    };
    let rows: usize = manifest.partitions.iter().map(|p| p.rows).sum();
    let bytes: u64 = manifest.partitions.iter().map(|p| p.bytes).sum();
    let report = |ok: bool, message: String| ArchiveVerify {
        ok,
        partitions: manifest.partitions.len(),
        rows,
        bytes,
        message,
    };

    let mut prev = GENESIS.to_string();
    for p in &manifest.partitions {
        let data = match crate::storage::crypto::read(&dir().join(&p.file)) {
            Ok(d) => d,
            Err(_) => return report(false, format!("{} is missing from the archive.", p.file)),
        };
        if sha_of(&data) != p.sha256 {
            return report(false, format!("{} was changed after it was written.", p.file));
        }
        let expected = chain_of(&prev, &p.sha256);
        if expected != p.chain {
            return report(false, "The archive list was edited: its files no longer chain together.".into());
        }
        prev = expected;
    }

    let listed: HashSet<&str> = manifest.partitions.iter().map(|p| p.file.as_str()).collect();
    if let Ok(entries) = fs::read_dir(dir()) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".ptw") && !listed.contains(name.as_str()) {
                return report(false, format!("{name} is in the archive folder but not in its list."));
            }
        }
    }
    if manifest.partitions.is_empty() {
        return report(true, "Nothing has been archived yet.".into());
    }
    report(true, format!("All {} archive files match ({} sessions).", manifest.partitions.len(), rows))
}

// ------------------------------------------------------------------ retention and delete

/// Removes archived sessions that ended before `cutoff`. Whole files are deleted when they
/// are entirely older; a file that straddles the cutoff is rewritten without the old rows.
pub fn prune_older_than(cutoff: DateTime<Utc>) -> Result<usize, String> {
    let mut manifest = read_manifest()?;
    if manifest.partitions.is_empty() {
        prune_terms(cutoff)?;
        return Ok(0);
    }
    let mut removed = 0usize;
    let mut kept: Vec<PartInfo> = Vec::new();
    for mut p in manifest.partitions.drain(..) {
        let path = dir().join(&p.file);
        if p.last < cutoff {
            removed += p.rows;
            let _ = fs::remove_file(&path);
            continue;
        }
        if p.first >= cutoff {
            kept.push(p);
            continue;
        }
        // straddles the cutoff: rewrite without the old rows
        let bytes = crate::storage::crypto::read(&path).map_err(|e| e.to_string())?;
        let rows = decode(&bytes, &p.file)?;
        let keep: Vec<AppRow> = rows.iter().filter(|r| r.ended_at >= cutoff).cloned().collect();
        removed += rows.len() - keep.len();
        if keep.is_empty() {
            let _ = fs::remove_file(&path);
            continue;
        }
        let new_bytes = encode(&keep);
        write_atomic(&path, &new_bytes)?;
        p.rows = keep.len();
        p.first = keep[0].started_at;
        p.bytes = new_bytes.len() as u64;
        p.sha256 = sha_of(&new_bytes);
        kept.push(p);
    }
    manifest.partitions = kept;
    relink(&mut manifest);
    write_manifest(&manifest)?;
    prune_terms(cutoff)?;
    Ok(removed)
}

pub fn delete_all() -> Result<(), String> {
    match fs::remove_dir_all(dir()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

// ------------------------------------------------------------------ keyword totals

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TermAgg {
    pub secs: u64,
    pub hits: u32,
    pub app: String,
}

/// Seconds on screen and number of sightings for each keyword, per week (key = the Monday
/// of the week), for titles that have already been dropped from titles.csv.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TermStore {
    /// Titles recorded before this moment are already counted here.
    pub folded_until: Option<DateTime<Utc>>,
    pub weeks: BTreeMap<String, BTreeMap<String, TermAgg>>,
}

pub fn read_terms() -> TermStore {
    crate::storage::crypto::read_string(&dir().join(TERMS))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn write_terms(store: &TermStore) -> Result<(), String> {
    fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let json = serde_json::to_string(store).map_err(|e| e.to_string())?;
    write_atomic(&dir().join(TERMS), json.as_bytes())
}

fn prune_terms(cutoff: DateTime<Utc>) -> Result<(), String> {
    let mut store = read_terms();
    let before = store.weeks.len();
    // a week is kept while any part of it is newer than the cutoff
    store.weeks.retain(|week, _| {
        chrono::NaiveDate::parse_from_str(week, "%Y-%m-%d")
            .map(|d| d + chrono::Duration::days(7) > cutoff.date_naive())
            .unwrap_or(true)
    });
    if store.weeks.len() != before {
        write_terms(&store)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ status for the interface

#[derive(Debug, Clone, Serialize)]
pub struct WarehouseStatus {
    pub partitions: usize,
    pub archived_rows: usize,
    pub archive_bytes: u64,
    /// What the archived sessions would take as CSV, estimated from the recent rows.
    pub csv_equivalent_bytes: u64,
    pub ratio: f64,
    pub archived_until: Option<DateTime<Utc>>,
    pub hot_rows: usize,
    pub hot_bytes: u64,
    pub topic_weeks: usize,
    pub ok: bool,
    pub message: String,
}

pub fn status(hot_rows: usize, hot_usage_bytes: u64, hot_titles_bytes: u64) -> WarehouseStatus {
    let v = verify();
    let manifest = read_manifest().unwrap_or_default();
    let per_row = if hot_rows >= 50 { hot_usage_bytes as f64 / hot_rows as f64 } else { 216.0 };
    let csv_equivalent = (v.rows as f64 * per_row) as u64;
    WarehouseStatus {
        partitions: v.partitions,
        archived_rows: v.rows,
        archive_bytes: v.bytes,
        csv_equivalent_bytes: csv_equivalent,
        ratio: if v.bytes > 0 { csv_equivalent as f64 / v.bytes as f64 } else { 0.0 },
        archived_until: manifest.archived_until,
        hot_rows,
        hot_bytes: hot_usage_bytes + hot_titles_bytes,
        topic_weeks: read_terms().weeks.len(),
        ok: v.ok,
        message: v.message,
    }
}

pub fn log_summary(info: &PartInfo, titles_folded: usize) {
    audit::log(
        "archive",
        &format!(
            "{} sessions from {} to {} moved to {} ({} KB); {} titles folded into topic totals",
            info.rows,
            info.first.format("%Y-%m-%d"),
            info.last.format("%Y-%m-%d"),
            info.file,
            (info.bytes as f64 / 1024.0).ceil() as u64,
            titles_folded
        ),
        "ok",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    fn row(app: u128, start_s: i64, len_ms: i64, title: Option<&str>, redacted: bool) -> AppRow {
        let started_at = Utc.timestamp_opt(1_800_000_000 + start_s, 123_000_000).unwrap();
        AppRow {
            id: Uuid::new_v4(),
            device_id: Uuid::from_u128(7),
            app_id: Uuid::from_u128(app),
            window_title: title.map(|t| t.to_string()),
            started_at,
            ended_at: started_at + Duration::milliseconds(len_ms),
            duration_secs: (len_ms / 1000) as u64,
            active_secs: (len_ms / 2000) as u64,
            tz_offset_min: 330,
            redacted,
        }
    }

    #[test]
    fn varints_round_trip() {
        for n in [0u64, 1, 127, 128, 300, 65_535, 1 << 40, u64::MAX] {
            let mut b = Vec::new();
            put_varint(&mut b, n);
            let mut c = Cursor { buf: &b, pos: 0 };
            assert_eq!(c.varint().unwrap(), n);
        }
        for n in [0i64, 1, -1, 63, -64, 1_800_000_000_000, -1_800_000_000_000, i64::MAX, i64::MIN + 1] {
            let mut b = Vec::new();
            put_zigzag(&mut b, n);
            let mut c = Cursor { buf: &b, pos: 0 };
            assert_eq!(c.zigzag().unwrap(), n);
        }
    }

    #[test]
    fn archive_keeps_everything_the_models_read() {
        let mut rows = vec![
            row(1, 0, 65_432, Some("a"), false),
            row(2, 70, 12_000, None, false),
            row(1, 90, 3_600_000, Some("b"), false),
            row(3, 4000, 1_500, Some("Redacted"), true),
        ];
        trim_titles(&mut rows);
        let back = decode(&encode(&rows), "part-test.ptw").unwrap();
        assert_eq!(back.len(), rows.len());
        for (a, b) in rows.iter().zip(back.iter()) {
            assert_eq!(a.app_id, b.app_id);
            assert_eq!(a.device_id, b.device_id);
            assert_eq!(a.started_at.timestamp_millis(), b.started_at.timestamp_millis());
            assert_eq!(a.ended_at.timestamp_millis(), b.ended_at.timestamp_millis());
            assert_eq!(a.duration_secs, b.duration_secs);
            assert_eq!(a.active_secs, b.active_secs);
            assert_eq!(a.tz_offset_min, b.tz_offset_min);
            assert_eq!(a.redacted, b.redacted);
            assert_eq!(a.window_title, b.window_title);
        }
        // ids are not stored but are stable
        let again = decode(&encode(&rows), "part-test.ptw").unwrap();
        assert_eq!(back[0].id, again[0].id);
        assert_ne!(back[0].id, back[1].id);
    }

    #[test]
    fn titles_are_kept_only_for_the_newest_rows_of_each_app() {
        let mut rows: Vec<AppRow> = (0..50).map(|i| row(1, i * 100, 5_000, Some(&format!("t{i}")), false)).collect();
        rows.push(row(2, 9_999, 5_000, Some("Redacted"), false));
        trim_titles(&mut rows);
        let kept = rows.iter().filter(|r| r.window_title.is_some()).count();
        assert_eq!(kept, TITLES_PER_APP);
        assert!(rows[49].window_title.is_some());
        assert!(rows[0].window_title.is_none());
        assert!(rows[50].window_title.is_none());
    }

    #[test]
    fn damaged_archives_are_rejected_not_trusted() {
        let rows = vec![row(1, 0, 5_000, None, false)];
        let mut bytes = encode(&rows);
        assert!(decode(&bytes[..bytes.len() - 2], "x.ptw").is_err());
        bytes[0] = b'X';
        assert!(decode(&bytes, "x.ptw").is_err());
    }
}
