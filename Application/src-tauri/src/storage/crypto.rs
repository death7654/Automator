//! Encryption at rest (AES-256-GCM). A random data key encrypts the files; that key is
//! stored in keystore.json, locked either to this device and Windows account, or to a password.
//! Encrypted files are lines of "PT1:<base64>"; other lines are read as plain text.
use aes_gcm::{aead::{rand_core::RngCore, Aead, KeyInit, OsRng}, Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io, io::Write, path::Path, sync::RwLock};
use crate::storage::database::PATH;

const MAGIC: &[u8] = b"PT1:";

#[derive(Clone, Serialize, Deserialize)]
struct Store { password: bool, encrypt: bool, salt: String, wrapped: String,
    /// Set while hardware is being changed: data is plain and the old key is not needed.
    #[serde(default)]
    transfer: bool }

#[derive(Serialize)]
pub struct Status { pub locked: bool, pub encrypted: bool, pub password_mode: bool, pub transfer: bool }

static STATE: RwLock<(Option<Store>, Option<[u8; 32]>)> = RwLock::new((None, None));

fn store_path() -> std::path::PathBuf { Path::new(PATH).join("keystore.json") }
fn err<E: ToString>(e: E) -> String { e.to_string() }

pub fn status() -> Status {
    let s = STATE.read().unwrap();
    Status {
        locked: s.1.is_none(),
        encrypted: s.0.as_ref().map_or(true, |x| x.encrypt),
        password_mode: s.0.as_ref().map_or(false, |x| x.password),
        transfer: s.0.as_ref().map_or(false, |x| x.transfer),
    }
}
pub fn unlocked() -> bool { STATE.read().unwrap().1.is_some() }

/// Machine GUID plus CPU identity. These are not secrets, so DPAPI also ties the key
/// to the Windows account.
fn fingerprint() -> Result<Vec<u8>, String> {
    let guid: String = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags("SOFTWARE\\Microsoft\\Cryptography",
            winreg::enums::KEY_READ | winreg::enums::KEY_WOW64_64KEY)
        .and_then(|k| k.get_value("MachineGuid")).map_err(err)?;
    let mut h = Sha256::new();
    h.update(guid.as_bytes());
    #[cfg(target_arch = "x86_64")]
    for leaf in [1u32, 0x8000_0002, 0x8000_0003, 0x8000_0004] {
        #[allow(unused_unsafe)]
        let r = unsafe { std::arch::x86_64::__cpuid(leaf) };
        // leaf 1 ebx changes with the core in use, so only eax is taken from it
        let words = if leaf == 1 { [r.eax, 0, 0, 0] } else { [r.eax, r.ebx, r.ecx, r.edx] };
        words.iter().for_each(|w| h.update(w.to_le_bytes()));
    }
    Ok(h.finalize().to_vec())
}

#[repr(C)]
struct Blob { len: u32, data: *mut u8 }
#[link(name = "crypt32")]
unsafe extern "system" {
    fn CryptProtectData(i: *const Blob, d: *const u16, e: *const Blob, r: *const u8, p: *const u8, f: u32, o: *mut Blob) -> i32;
    fn CryptUnprotectData(i: *const Blob, d: *const u8, e: *const Blob, r: *const u8, p: *const u8, f: u32, o: *mut Blob) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" { fn LocalFree(p: *mut u8) -> *mut u8; }

fn dpapi(protect: bool, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut entropy = fingerprint()?;
    let input = Blob { len: data.len() as u32, data: data.as_ptr() as *mut u8 };
    let ent = Blob { len: entropy.len() as u32, data: entropy.as_mut_ptr() };
    let mut out = Blob { len: 0, data: std::ptr::null_mut() };
    let n = std::ptr::null();
    // SAFETY: the blobs point to live buffers; the output is copied, then freed once.
    unsafe {
        let ok = if protect { CryptProtectData(&input, std::ptr::null(), &ent, n, n, 1, &mut out) }
                 else { CryptUnprotectData(&input, n, &ent, n, n, 1, &mut out) };
        if ok == 0 { return Err("this device or Windows account cannot open the key".into()); }
        let v = std::slice::from_raw_parts(out.data, out.len as usize).to_vec();
        LocalFree(out.data);
        Ok(v)
    }
}

fn seal_with(key: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>, String> {
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let ct = Aes256Gcm::new(key.into()).encrypt(Nonce::from_slice(&nonce), plain).map_err(err)?;
    Ok([&nonce[..], &ct].concat())
}
fn open_with(key: &[u8; 32], data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 12 { return Err("damaged data".into()); }
    Aes256Gcm::new(key.into()).decrypt(Nonce::from_slice(&data[..12]), &data[12..])
        .map_err(|_| "wrong key or damaged data".to_string())
}
fn password_key(pw: &str, salt: &[u8]) -> Result<[u8; 32], String> {
    let mut k = [0u8; 32];
    argon2::Argon2::default().hash_password_into(pw.as_bytes(), salt, &mut k).map_err(err)?;
    Ok(k)
}

fn wrap(key: &[u8; 32], password: Option<&str>, encrypt: bool) -> Result<Store, String> {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let wrapped = match password {
        Some(p) if p.chars().count() < 8 => return Err("use at least 8 characters".into()),
        Some(p) => seal_with(&password_key(p, &salt)?, key)?,
        None => dpapi(true, key)?,
    };
    Ok(Store { password: password.is_some(), encrypt, salt: B64.encode(salt), wrapped: B64.encode(wrapped), transfer: false })
}
fn save(s: &Store) -> Result<(), String> {
    let tmp = store_path().with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(s).map_err(err)?).map_err(err)?;
    fs::rename(tmp, store_path()).map_err(err)
}

/// Call once at start-up. A missing key is created (device mode, encryption on).
/// An existing key that cannot be opened is never replaced.
pub fn init() -> Result<(), String> {
    fs::create_dir_all(PATH).map_err(err)?;
    let store = match fs::read(store_path()) {
        Ok(b) => serde_json::from_slice::<Store>(&b).map_err(err)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if fs::read(Path::new(PATH).join("apps.csv")).map_or(false, |b| b.starts_with(MAGIC)) {
                return Err("keystore.json is missing but the data is encrypted".into());
            }
            let mut key = [0u8; 32];
            OsRng.fill_bytes(&mut key);
            let s = wrap(&key, None, true)?;
            save(&s)?;
            s
        }
        Err(e) => return Err(e.to_string()),
    };
    STATE.write().unwrap().0 = Some(store.clone());
    if store.transfer {
        // nothing is encrypted, so a temporary key is enough until encryption is turned on
        let mut key = [0u8; 32];
        OsRng.fill_bytes(&mut key);
        STATE.write().unwrap().1 = Some(key);
    } else if !store.password {
        unlock(None)?;
    }
    Ok(())
}

pub fn unlock(password: Option<&str>) -> Result<(), String> {
    let s = STATE.read().unwrap().0.clone().ok_or("no key store")?;
    let wrapped = B64.decode(&s.wrapped).map_err(err)?;
    let raw = if s.password {
        let salt = B64.decode(&s.salt).map_err(err)?;
        open_with(&password_key(password.ok_or("password needed")?, &salt)?, &wrapped)?
    } else {
        dpapi(false, &wrapped)?
    };
    STATE.write().unwrap().1 = Some(raw.try_into().map_err(|_| "bad key")?);
    if s.encrypt { convert(Path::new(PATH), true)?; }
    Ok(())
}

/// Some(password) switches to password mode, None back to device mode. Data is not rewritten.
pub fn set_password(password: Option<&str>) -> Result<(), String> {
    let mut g = STATE.write().unwrap();
    let key = g.1.ok_or("locked")?;
    let s = wrap(&key, password, g.0.as_ref().map_or(true, |x| x.encrypt))?;
    save(&s)?;
    g.0 = Some(s);
    Ok(())
}

pub fn set_encrypt(on: bool) -> Result<(), String> {
    {
        let mut g = STATE.write().unwrap();
        let key = g.1.ok_or("locked")?;
        let mut s = g.0.clone().ok_or("no key store")?;
        if on && s.transfer {
            s = wrap(&key, None, true)?; // lock a key to the hardware as it is now
        }
        s.encrypt = on;
        save(&s)?;
        g.0 = Some(s);
    }
    convert(Path::new(PATH), on)
}

/// Decrypts everything, exports and backups included, and stops depending on this hardware.
pub fn prepare_hardware_change(backups: &Path) -> Result<(), String> {
    set_encrypt(false)?;
    for dir in [Path::new(PATH).join("exports"), backups.to_path_buf()] {
        if dir.exists() { convert(&dir, false)?; }
    }
    let mut g = STATE.write().unwrap();
    let mut s = g.0.clone().ok_or("no key store")?;
    s.transfer = true;
    s.password = false;
    save(&s)?;
    g.0 = Some(s);
    Ok(())
}

/// One chunk as it should be stored: a "PT1:" line when `on`, unchanged otherwise.
fn chunk(plain: &[u8], on: bool) -> Result<Vec<u8>, String> {
    let key = STATE.read().unwrap().1.ok_or("locked")?;
    if !on || plain.is_empty() { return Ok(plain.to_vec()); }
    Ok([MAGIC, B64.encode(seal_with(&key, plain)?).as_bytes(), b"\n"].concat())
}

pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let data = fs::read(path)?;
    let key = STATE.read().unwrap().1.ok_or_else(|| io::Error::other("locked"))?;
    let mut out = Vec::new();
    let (mut good, mut bad) = (0, 0);
    for line in data.split_inclusive(|b| *b == b'\n') {
        match line.strip_prefix(MAGIC) {
            Some(rest) => match B64.decode(rest.trim_ascii()).ok().and_then(|c| open_with(&key, &c).ok()) {
                Some(p) => { out.extend(p); good += 1; }
                None => bad += 1, // a damaged line is skipped; Verify will report the gap
            },
            None => out.extend_from_slice(line),
        }
    }
    if bad > 0 && good == 0 { return Err(io::Error::other("cannot decrypt this file")); }
    Ok(out)
}
pub fn read_string(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(io::Error::other)
}
pub fn write_as(path: &Path, plain: &[u8], on: bool) -> io::Result<()> {
    fs::write(path, chunk(plain, on).map_err(io::Error::other)?)
}
pub fn write(path: &Path, plain: &[u8]) -> io::Result<()> {
    write_as(path, plain, status().encrypted)
}

/// Collects what a CSV writer produces and stores it as one chunk on flush.
pub struct Sealed { file: fs::File, buf: Vec<u8> }
impl Sealed { pub fn new(file: fs::File) -> Self { Self { file, buf: Vec::new() } } }
impl Write for Sealed {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.buf.extend_from_slice(b); Ok(b.len()) }
    fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() { return Ok(()); }
        let data = chunk(&self.buf, status().encrypted).map_err(io::Error::other)?;
        self.file.write_all(&data)?;
        self.buf.clear();
        self.file.flush()
    }
}
pub fn writer(path: &Path) -> io::Result<csv::Writer<Sealed>> {
    if !unlocked() { return Err(io::Error::other("locked")); } // never truncate while locked
    Ok(csv::WriterBuilder::new().has_headers(false).from_writer(Sealed::new(fs::File::create(path)?)))
}
pub fn csv_reader(path: &Path, flexible: bool) -> io::Result<csv::Reader<io::Cursor<Vec<u8>>>> {
    Ok(csv::ReaderBuilder::new().flexible(flexible).from_reader(io::Cursor::new(read(path)?)))
}

/// Encrypts or decrypts every data file under `dir` (warehouse and backups included).
pub fn convert(dir: &Path, on: bool) -> Result<(), String> {
    let mut failed = Vec::new();
    for e in fs::read_dir(dir).map_err(err)?.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if let Err(why) = convert_one(dir, p, &name, on) {
            failed.push(format!("{name}: {why}")); // carry on with the other files
        }
    }
    if !failed.is_empty() {
        return Err(format!("could not convert {}", failed.join("; ")));
    }
    Ok(())
}

fn convert_one(dir: &Path, p: std::path::PathBuf, name: &str, on: bool) -> Result<(), String> {
        if p.is_dir() {
            if name != "exports" && name != "icons" { convert(&p, on)?; }
            return Ok(());
        }
        let data_file = ["app_usage.csv", "app_usage_full.csv", "titles.csv", "apps.csv", "integrity.csv",
            "audit.csv", "app_usage.csv.before-prune"].contains(&name)
            || name.ends_with(".ptw") || (name.contains("term") && name.ends_with(".json"));
        if !data_file { return Ok(()); }
        if on && fs::read(&p).map_err(err)?.starts_with(MAGIC) { return Ok(()); }
        let plain = read(&p).map_err(err)?;
        let tmp = dir.join(format!("{name}.tmp"));
        write_as(&tmp, &plain, on).map_err(err)?;
        fs::rename(tmp, p).map_err(err)?;
    Ok(())
}
