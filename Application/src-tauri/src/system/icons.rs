// icons.rs
//
// Real application icons. The icon of each program in apps.csv is read from its executable
// with Windows' own icon extractor (through PowerShell, which ships with Windows) and cached
// as a small PNG in C:\Automater_Database\icons, so the interface can show the same icon you
// see in the taskbar. Apps whose icon cannot be read get a marker file and are not retried.

use crate::storage::database::{AppDatabase, PATH};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use uuid::Uuid;

type Db = Arc<Mutex<AppDatabase>>;

const PER_ROUND: usize = 6;

const SCRIPT: &str = "$ErrorActionPreference='Stop'; \
Add-Type -AssemblyName System.Drawing; \
$i=[System.Drawing.Icon]::ExtractAssociatedIcon($env:PT_ICON_SRC); \
if($null -eq $i){exit 2}; \
$b=$i.ToBitmap(); \
$b.Save($env:PT_ICON_DST,[System.Drawing.Imaging.ImageFormat]::Png); \
$b.Dispose(); $i.Dispose()";

fn icon_dir() -> PathBuf {
    Path::new(PATH).join("icons")
}

fn extract(src: &str, dst: &Path) -> bool {
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("PT_ICON_SRC", src)
        .env("PT_ICON_DST", dst)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
    }
    matches!(cmd.status(), Ok(s) if s.success()) && dst.exists()
}

/// Looks for apps without an icon every 45 seconds and extracts a few at a time.
pub fn start(app: AppHandle) {
    std::thread::spawn(move || loop {
        let todo: Vec<(Uuid, String)> = {
            let db = app.state::<Db>();
            let d = db.lock().unwrap_or_else(|e| e.into_inner());
            let dir = icon_dir();
            d.apps
                .values()
                .filter_map(|a| {
                    let path = a.executable_path.clone()?;
                    let id = a.app_id;
                    let has_png = dir.join(format!("{id}.png")).exists();
                    let tried = dir.join(format!("{id}.none")).exists();
                    (!has_png && !tried && path.to_ascii_lowercase().ends_with(".exe")).then_some((id, path))
                })
                .take(PER_ROUND)
                .collect()
        };

        if !todo.is_empty() {
            let _ = fs::create_dir_all(icon_dir());
            for (id, path) in todo {
                if !Path::new(&path).exists() {
                    let _ = fs::write(icon_dir().join(format!("{id}.none")), "");
                    continue;
                }
                let dst = icon_dir().join(format!("{id}.png"));
                if !extract(&path, &dst) {
                    let _ = fs::remove_file(&dst);
                    let _ = fs::write(icon_dir().join(format!("{id}.none")), "");
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        std::thread::sleep(Duration::from_secs(180));
    });
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// app_id (as text) to a data URL the interface can put straight into an <img>.
pub fn all_data_urls() -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(entries) = fs::read_dir(icon_dir()) else { return out };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("png") {
            continue;
        }
        let (Some(stem), Ok(bytes)) = (p.file_stem().and_then(|s| s.to_str()), fs::read(&p)) else {
            continue;
        };
        if bytes.len() < 8 || bytes.len() > 200_000 {
            continue;
        }
        out.insert(stem.to_string(), format!("data:image/png;base64,{}", base64(&bytes)));
    }
    out
}
