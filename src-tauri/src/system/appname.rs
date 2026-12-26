// appname.rs
//
// Gives every program a sensible display name. The window library reports the product name
// embedded in the program file, and many Electron apps ship with "Electron" there instead
// of their own name. When the reported name is a framework name, the name is rebuilt from the
// executable's file name ("GitHubDesktop.exe" -> "GitHub Desktop") and, for very generic file
// names such as "app.exe" or a one-word exe inside a longer folder ("zen.exe" in "Zen
// Browser"), from the install folder.

/// Names that describe the framework a program was built with, not the program itself.
const GENERIC_NAMES: &[&str] = &[
    "electron",
    "chromium",
    "nw.js",
    "nwjs",
    "node.js javascript runtime",
    "node.js",
    "unknown",
    "application",
    "app",
];

/// File names that say nothing about the program.
const GENERIC_STEMS: &[&str] = &[
    "electron", "app", "main", "launcher", "start", "node", "nw", "nwjs", "client", "run", "application",
];

/// Product names written as one word that should keep their capital letters inside.
const BRANDS: &[&str] = &[
    "GitHub", "GitLab", "PowerShell", "OneNote", "OneDrive", "PyCharm", "WhatsApp", "YouTube", "LinkedIn",
    "TeamViewer", "AnyDesk", "VirtualBox", "DaVinci", "DuckDuckGo", "SourceTree", "IntelliJ", "WebStorm",
    "PhpStorm", "PowerToys", "NordVPN", "ProtonVPN", "FileZilla", "MongoDB", "JetBrains", "LibreOffice",
    "qBittorrent", "uTorrent", "OpenVPN", "SketchUp", "AutoCAD", "PowerPoint", "TypeScript", "JavaScript",
    "DevTools", "VSCode", "VideoLAN",
];

/// Folders that are part of how a program is installed, not its name.
const SKIP_FOLDERS: &[&str] = &[
    "app", "bin", "current", "resources", "win-unpacked", "release", "x64", "x86", "win32", "win64",
    "program files", "program files (x86)", "programs", "local", "roaming", "appdata", "users", "windows",
    "windowsapps", "system32", "dist", "build", "electron", "node_modules", "lib", "libs",
];

pub fn is_generic(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.is_empty() || GENERIC_NAMES.contains(&n.as_str())
}

fn split_camel(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for i in 0..chars.len() {
        let c = chars[i];
        if i > 0 {
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            let boundary = (prev.is_lowercase() && c.is_uppercase())
                || (prev.is_uppercase() && c.is_uppercase() && next.map_or(false, |n| n.is_lowercase()));
            if boundary && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn merge_brands(words: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    'next: while i < words.len() {
        for take in [3usize, 2, 1] {
            if i + take <= words.len() {
                let joined: String = words[i..i + take].concat();
                if let Some(b) = BRANDS.iter().find(|b| b.eq_ignore_ascii_case(&joined)) {
                    out.push((*b).to_string());
                    i += take;
                    continue 'next;
                }
            }
        }
        out.push(words[i].clone());
        i += 1;
    }
    out
}

fn capitalise(w: &str) -> String {
    if w.chars().any(|c| c.is_uppercase()) {
        return w.to_string(); // already has its own capitals ("VLC", "GitHub")
    }
    let mut cs = w.chars();
    match cs.next() {
        Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(),
        None => String::new(),
    }
}

/// "GitHubDesktop" or "git-hub_desktop" -> "GitHub Desktop"; "zen" -> "Zen".
fn prettify_text(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == '_' || c == '-' || c == '.' || c == ' ') {
        if !part.is_empty() {
            words.extend(split_camel(part));
        }
    }
    merge_brands(words).iter().map(|w| capitalise(w)).collect::<Vec<_>>().join(" ")
}

fn stem_of(exe_name: &str) -> String {
    let base = exe_name.rsplit(|c: char| c == '\\' || c == '/').next().unwrap_or(exe_name);
    match base.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => stem.to_string(),
        _ => base.to_string(),
    }
}

fn skip_folder(lower: &str) -> bool {
    SKIP_FOLDERS.contains(&lower)
        || lower.starts_with("app-")
        || lower.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '_' || c == '-')
        || (lower.starts_with(|c: char| c.is_ascii_digit()) && lower.contains('.'))
}

/// The nearest folder above the program that looks like a product name.
fn meaningful_folder(exe_path: &str) -> Option<String> {
    let parts: Vec<&str> = exe_path.split(|c: char| c == '\\' || c == '/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    parts[..parts.len() - 1]
        .iter()
        .rev()
        .find(|p| !p.ends_with(':') && !skip_folder(&p.to_ascii_lowercase()))
        .map(|p| p.to_string())
}

/// A display name built from the file name and install folder.
pub fn better_name(exe_name: &str, exe_path: Option<&str>) -> String {
    let stem = stem_of(exe_name);
    let stem_lower = stem.to_ascii_lowercase();

    if let Some(folder) = exe_path.and_then(meaningful_folder) {
        let folder_lower = folder.to_ascii_lowercase();
        let uninformative = GENERIC_STEMS.contains(&stem_lower.as_str());
        let piece_of_folder =
            stem_lower.len() >= 2 && folder_lower.len() > stem_lower.len() && folder_lower.contains(&stem_lower);
        if uninformative || piece_of_folder {
            let name = prettify_text(&folder);
            if !name.is_empty() {
                return name;
            }
        }
    }
    let name = prettify_text(&stem);
    if name.is_empty() {
        exe_name.to_string()
    } else {
        name
    }
}

/// The name to show: the reported one unless it is a framework name.
pub fn display_name(reported: &str, exe_name: &str, exe_path: Option<&str>) -> String {
    if is_generic(reported) {
        better_name(exe_name, exe_path)
    } else {
        reported.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framework_names_are_recognised() {
        for n in ["Electron", "electron", " Chromium ", "Node.js JavaScript Runtime", ""] {
            assert!(is_generic(n), "{n:?}");
        }
        for n in ["GitHub Desktop", "Zen", "Visual Studio Code"] {
            assert!(!is_generic(n), "{n:?}");
        }
    }

    #[test]
    fn names_come_from_the_executable() {
        assert_eq!(better_name("GitHubDesktop.exe", None), "GitHub Desktop");
        assert_eq!(better_name("zen.exe", None), "Zen");
        assert_eq!(better_name("WindowsTerminal.exe", None), "Windows Terminal");
        assert_eq!(better_name("VLC.exe", None), "VLC");
        assert_eq!(better_name("my_cool-app.exe", None), "My Cool App");
    }

    #[test]
    fn the_install_folder_helps_when_the_file_name_is_too_short_or_generic() {
        assert_eq!(
            better_name("zen.exe", Some(r"C:\Program Files\Zen Browser\zen.exe")),
            "Zen Browser"
        );
        assert_eq!(
            better_name("app.exe", Some(r"C:\Users\r\AppData\Local\Programs\Notion Calendar\app.exe")),
            "Notion Calendar"
        );
        assert_eq!(
            better_name(
                "GitHubDesktop.exe",
                Some(r"C:\Users\r\AppData\Local\GitHubDesktop\app-3.4.9\GitHubDesktop.exe")
            ),
            "GitHub Desktop"
        );
        assert_eq!(
            better_name("electron.exe", Some(r"C:\dev\my-cool-app\node_modules\electron\dist\electron.exe")),
            "My Cool App"
        );
    }

    #[test]
    fn a_proper_reported_name_is_left_alone() {
        assert_eq!(display_name("Visual Studio Code", "Code.exe", None), "Visual Studio Code");
        assert_eq!(display_name("Electron", "GitHubDesktop.exe", None), "GitHub Desktop");
    }
}
