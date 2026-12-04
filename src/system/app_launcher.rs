//! Linux App Launcher & Desktop Automation (`.desktop` scanner, aliases, Hyprland focus)

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;

#[derive(Clone, Debug, PartialEq)]
pub enum AppLaunchIntent {
    OpenApp { name: String, friendly_name: String },
    OpenBrowserProfile { browser: String, profile: String },
    OpenExplorer { path: String },
    CreateNewFile { folder: String, filename: String },
    LockWorkstation,
}

pub fn sanitize_browser_profile(profile: &str) -> String {
    let clean: String = profile
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() { "Default".to_string() } else { trimmed.to_string() }
}

pub fn sanitize_text_filename(raw_name: &str) -> String {
    let base: String = raw_name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-' || *c == '.' || *c == ' ')
        .collect();
    let trimmed = base.trim();
    if trimmed.is_empty() {
        "Catatan_Baru.txt".to_string()
    } else if !trimmed.to_lowercase().ends_with(".txt") {
        format!("{}.txt", trimmed)
    } else {
        trimmed.to_string()
    }
}

pub fn is_ambiguous_app_target(target: &str) -> bool {
    matches!(
        target.trim().to_lowercase().as_str(),
        "note" | "notes" | "catatan" | "teks" | "aplikasi catatan" | "app catatan" | "buku catatan"
            | "browser" | "peramban" | "web" | "web browser" | "aplikasi browser" | "app browser" | "internet"
            | "terminal" | "konsol" | "console" | "cli" | "command line"
            | "office" | "ms office" | "microsoft office"
    )
}

fn resolve_linux_alias(input: &str) -> Option<(&'static str, &'static str)> {
    let l = input.trim().to_lowercase();
    match l.as_str() {
        "wa" | "whatsapp" => Some(("whatsapp", "WhatsApp")),
        "dc" | "discord" | "diskord" => Some(("discord", "Discord")),
        "tele" | "telegram" | "tg" => Some(("telegram-desktop", "Telegram")),
        "spoti" | "spotify" => Some(("spotify", "Spotify")),
        "lastwave" | "rustwave" => Some(("rustwave", "LastWave")),
        "krom" | "chrome" | "google chrome" => Some(("google-chrome-stable", "Google Chrome")),
        "brv" | "brave" => Some(("brave", "Brave")),
        "firefox" | "ff" => Some(("firefox", "Firefox")),
        "vscode" | "code" | "vs code" => Some(("code", "VS Code")),
        "kalkulator" | "calc" | "calculator" => Some(("gnome-calculator", "Calculator")),
        "steam" => Some(("steam", "Steam")),
        "obs" => Some(("obs", "OBS Studio")),
        "vlc" => Some(("vlc", "VLC")),
        "files" | "file manager" | "nautilus" | "dolphin" | "thunar" => Some(("xdg-open", "File Manager")),
        "kitty" => Some(("kitty", "Kitty")),
        "alacritty" => Some(("alacritty", "Alacritty")),
        "foot" => Some(("foot", "Foot")),
        _ => None,
    }
}

pub fn extract_launch_intent(prompt: &str) -> Option<AppLaunchIntent> {
    let lower = prompt.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }

    if matches!(
        lower.as_str(),
        "lock" | "lock pc" | "lock screen" | "kunci pc" | "kunci laptop" | "kunci komputer" | "kunci layar"
    ) {
        return Some(AppLaunchIntent::LockWorkstation);
    }

    if lower.contains("bikin txt")
        || lower.contains("buat txt")
        || lower.contains("bikin file txt")
        || lower.contains("buat file txt")
        || lower.contains("buat file baru")
        || lower.contains("bikin file baru")
        || lower.contains("buat catatan baru")
        || lower.contains("bikin catatan baru")
    {
        let folder = if let Some(idx) = lower.find(" di folder ") {
            lower[idx + 11..].trim().to_string()
        } else if let Some(idx) = lower.find(" di ") {
            lower[idx + 4..].trim().to_string()
        } else {
            "desktop".to_string()
        };
        let clean_folder = folder
            .trim_end_matches(" ya")
            .trim_end_matches(" dong")
            .trim_end_matches(" please")
            .trim_end_matches(" tolong")
            .trim()
            .to_string();
        return Some(AppLaunchIntent::CreateNewFile {
            folder: clean_folder,
            filename: "Catatan_Baru.txt".to_string(),
        });
    }

    let has_browser = lower.contains("brave") || lower.contains("chrome") || lower.contains("edge") || lower.contains("krom");
    if has_browser && (lower.contains("profil") || lower.contains("profile")) {
        let browser = if lower.contains("chrome") || lower.contains("krom") {
            "chrome"
        } else if lower.contains("edge") {
            "edge"
        } else {
            "brave"
        };
        let profile = if let Some(idx) = lower.find("profil ") {
            &lower[idx + 7..]
        } else if let Some(idx) = lower.find("profile ") {
            &lower[idx + 8..]
        } else {
            "Default"
        };
        let clean_profile = profile
            .trim_end_matches(" ya")
            .trim_end_matches(" dong")
            .trim_end_matches(" please")
            .trim()
            .to_string();
        return Some(AppLaunchIntent::OpenBrowserProfile {
            browser: browser.to_string(),
            profile: clean_profile,
        });
    }

    let has_open_folder_verb = lower.contains("buka")
        || lower.contains("open")
        || lower.contains("lihat")
        || lower.contains("folder")
        || lower.contains("direktori")
        || lower.contains("bukain");

    if has_open_folder_verb
        || matches!(lower.as_str(), "downloads" | "download" | "unduhan" | "documents" | "dokumen" | "screenshots" | "screenshot")
    {
        for (kw, target) in [
            ("download", "downloads"), ("unduhan", "downloads"),
            ("screenshot", "screenshots"), ("tangkapan layar", "screenshots"),
            ("document", "documents"), ("dokumen", "documents"),
            ("picture", "pictures"), ("gambar", "pictures"), ("foto", "pictures"),
            ("video", "videos"), ("music", "music"), ("musik", "music"),
        ] {
            if lower.contains(kw) {
                return Some(AppLaunchIntent::OpenExplorer { path: target.to_string() });
            }
        }
        if lower.contains("desktop") && !lower.contains("txt") && !lower.contains("file") {
            return Some(AppLaunchIntent::OpenExplorer { path: "desktop".to_string() });
        }
    }

    if is_ambiguous_app_target(&lower) {
        return None;
    }

    if let Some((bin, friendly)) = resolve_linux_alias(&lower) {
        return Some(AppLaunchIntent::OpenApp {
            name: bin.to_string(),
            friendly_name: friendly.to_string(),
        });
    }

    let prefixes = [
        "minta tolong bukain ", "minta tolong buka ", "tolong bukain ", "tolong buka ",
        "minta bukain ", "minta buka ", "coba bukain ", "coba buka ", "bukain ",
        "buka ", "open ", "jalankan ", "launch ", "start ",
    ];
    for prefix in &prefixes {
        if lower.starts_with(prefix) {
            let mut target = lower[prefix.len()..].trim();
            for suffix in &[" dong", " ya", " please", " tolong", " sekarang", " dulu", " nya"] {
                if target.ends_with(suffix) {
                    target = target[..target.len() - suffix.len()].trim();
                }
            }
            if target.is_empty() || is_ambiguous_app_target(target) {
                return None;
            }
            if let Some((bin, friendly)) = resolve_linux_alias(target) {
                return Some(AppLaunchIntent::OpenApp {
                    name: bin.to_string(),
                    friendly_name: friendly.to_string(),
                });
            }
            return Some(AppLaunchIntent::OpenApp {
                name: target.to_string(),
                friendly_name: target.to_string(),
            });
        }
    }

    None
}

pub fn resolve_folder_path(hint: &str) -> PathBuf {
    let lower = hint.trim().to_lowercase();
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    if lower.contains("download") || lower.contains("unduhan") {
        return home.join("Downloads");
    } else if lower.contains("screenshot") || lower.contains("tangkapan layar") {
        return crate::system::pictures_dir().join("Screenshots");
    } else if lower.contains("document") || lower.contains("dokumen") {
        return home.join("Documents");
    } else if lower.contains("desktop") {
        return home.join("Desktop");
    } else if lower.contains("picture") || lower.contains("gambar") || lower.contains("foto") {
        return crate::system::pictures_dir();
    } else if lower.contains("video") {
        return home.join("Videos");
    } else if lower.contains("music") || lower.contains("musik") || lower.contains("lagu") {
        return home.join("Music");
    }
    let p = PathBuf::from(hint.trim());
    if p.is_absolute() { p } else { home.join(hint.trim()) }
}

pub fn open_explorer_path_async(path: String) {
    thread::spawn(move || {
        let resolved = resolve_folder_path(&path);
        let _ = Command::new("xdg-open")
            .arg(resolved)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    });
}

pub fn create_and_open_new_text_file(folder: &str, filename: Option<&str>) -> Result<PathBuf, String> {
    let dir = resolve_folder_path(folder);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = sanitize_text_filename(filename.unwrap_or("Catatan_Baru.txt"));
    let path = dir.join(name);
    if !path.exists() {
        fs::write(&path, "").map_err(|e| e.to_string())?;
    }
    let _ = Command::new("xdg-open").arg(&path).spawn();
    Ok(path)
}

pub fn lock_workstation() {
    thread::spawn(|| {
        if Command::new("hyprlock").spawn().is_err() {
            let _ = Command::new("loginctl").arg("lock-session").spawn();
        }
    });
}

pub fn launch_browser_profile_async(browser: String, profile: String) {
    thread::spawn(move || {
        let bin = match browser.to_lowercase().as_str() {
            "chrome" => "google-chrome-stable",
            "edge" => "microsoft-edge",
            _ => "brave",
        };
        let prof = sanitize_browser_profile(&profile);
        let _ = Command::new(bin)
            .arg(format!("--profile-directory={}", prof))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    });
}

pub fn launch_or_activate_app_async(app_name: String) {
    thread::spawn(move || {
        let lower = app_name.trim().to_lowercase();
        // 1. Try focusing existing Hyprland window by class or title
        let focus_arg = format!("class:^(?i).*{}.*$", lower);
        if Command::new("hyprctl")
            .args(["dispatch", "focuswindow", &focus_arg])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            // Check if a window was actually matched (hyprctl outputs "ok" only if found, otherwise error)
        }

        // 2. Try direct binary launch
        if Command::new(&app_name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }

        // 3. Scan .desktop entries
        if let Some(exec_cmd) = find_desktop_exec(&lower) {
            let parts: Vec<&str> = exec_cmd.split_whitespace().filter(|p| !p.starts_with('%')).collect();
            if let Some((bin, args)) = parts.split_first() {
                let _ = Command::new(bin)
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    });
}

fn find_desktop_exec(query: &str) -> Option<String> {
    let mut dirs = vec![PathBuf::from("/usr/share/applications")];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Ok(content) = fs::read_to_string(&p) else { continue };
            let mut name = String::new();
            let mut exec = String::new();
            for line in content.lines() {
                if name.is_empty() && line.starts_with("Name=") {
                    name = line[5..].trim().to_lowercase();
                } else if exec.is_empty() && line.starts_with("Exec=") {
                    exec = line[5..].trim().to_string();
                }
            }
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if !exec.is_empty() && (name.contains(query) || stem.contains(query)) {
                return Some(exec);
            }
        }
    }
    None
}
