//! Privacy & Hardware Sensor Monitor (Camera & Microphone In-Use Detection + Quick Mic Mute)
//! Inspects PipeWire/PulseAudio source outputs (`pactl list short source-outputs` / `pw-dump`)
//! and V4L2 `/dev/video*` open handles, plus toggles default mic mute via `wpctl`.

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::AppEvent;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrivacyStatus {
    pub camera_active: bool,
    pub camera_app: String,
    pub mic_active: bool,
    pub mic_app: String,
    pub mic_muted: bool,
}

impl PrivacyStatus {
    pub fn query() -> Self {
        let (mic_active, mic_app) = query_active_mic_app();
        let (cam_active, cam_app) = query_active_camera_app();
        let mic_muted = query_default_mic_muted().unwrap_or(false);

        Self {
            camera_active: cam_active,
            camera_app: cam_app,
            mic_active,
            mic_app,
            mic_muted,
        }
    }
}

pub fn is_call_app(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("discord")
        || lower.contains("zoom")
        || lower.contains("teams")
        || lower.contains("slack")
        || lower.contains("webex")
        || lower.contains("skype")
        || lower.contains("telegram")
        || lower.contains("whatsapp")
        || lower.contains("meet")
        || lower.contains("obs")
        || lower.contains("webrtc")
}

pub fn is_browser_app(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("chrome")
        || lower.contains("chromium")
        || lower.contains("firefox")
        || lower.contains("brave")
        || lower.contains("edge")
        || lower.contains("opera")
        || lower.contains("vivaldi")
}

pub fn detect_call_app_from_browser() -> Option<String> {
    let out = Command::new("hyprctl").args(["clients", "-j"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let json = String::from_utf8_lossy(&out.stdout);
    let lower = json.to_lowercase();
    if lower.contains("google meet") || lower.contains("meet.google.com") {
        return Some("Google Meet".to_string());
    }
    if lower.contains("discord") {
        return Some("Discord".to_string());
    }
    if lower.contains("zoom") {
        return Some("Zoom".to_string());
    }
    if lower.contains("microsoft teams") {
        return Some("Teams".to_string());
    }
    if lower.contains("whatsapp") {
        return Some("WhatsApp".to_string());
    }
    None
}

fn query_active_mic_app() -> (bool, String) {
    let Ok(out) = Command::new("pactl").args(["list", "source-outputs"]).output() else {
        return (false, String::new());
    };
    if !out.status.success() {
        return (false, String::new());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut current_app = String::new();
    let mut is_corked = false;
    let mut has_block = false;

    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("Source Output #") {
            if has_block && !is_corked && !current_app.is_empty() {
                return (true, current_app);
            }
            current_app.clear();
            is_corked = false;
            has_block = true;
        } else if t.starts_with("Corked:") {
            is_corked = t.contains("yes");
        } else if let Some(v) = t.strip_prefix("application.name = ") {
            current_app = v.trim_matches('"').to_string();
        } else if current_app.is_empty() {
            if let Some(v) = t.strip_prefix("application.process.binary = ") {
                current_app = v.trim_matches('"').to_string();
            }
        }
    }

    if has_block && !is_corked && !current_app.is_empty() {
        return (true, current_app);
    }
    (false, String::new())
}

fn query_active_camera_app() -> (bool, String) {
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return (false, String::new());
    };
    for entry in proc_entries.flatten() {
        let fname = entry.file_name();
        let pid_str = fname.to_string_lossy();
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let fd_dir = entry.path().join("fd");
        let Ok(fds) = fs::read_dir(fd_dir) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(target) = fs::read_link(fd.path()) {
                if let Some(tstr) = target.to_str() {
                    if tstr.starts_with("/dev/video") {
                        let comm = fs::read_to_string(entry.path().join("comm"))
                            .unwrap_or_else(|_| "Camera".to_string());
                        return (true, comm.trim().to_string());
                    }
                }
            }
        }
    }
    (false, String::new())
}

pub fn query_default_mic_muted() -> Option<bool> {
    if let Ok(out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .output()
    {
        if out.status.success() {
            return Some(String::from_utf8_lossy(&out.stdout).contains("[MUTED]"));
        }
    }
    let out = Command::new("pactl")
        .args(["get-source-mute", "@DEFAULT_SOURCE@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).contains("yes"))
}

#[allow(dead_code)]
pub fn set_default_mic_mute(mute: bool) -> bool {
    let arg = if mute { "1" } else { "0" };
    if Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", arg])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return true;
    }
    Command::new("pactl")
        .args(["set-source-mute", "@DEFAULT_SOURCE@", arg])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn toggle_default_mic_mute() -> Option<bool> {
    let ok = Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        || Command::new("pactl")
            .args(["set-source-mute", "@DEFAULT_SOURCE@", "toggle"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    if ok {
        query_default_mic_muted()
    } else {
        None
    }
}

pub struct PrivacyListener {
    running: Arc<AtomicBool>,
}

impl PrivacyListener {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn start(&mut self, tx: Sender<AppEvent>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let running = Arc::clone(&self.running);

        thread::Builder::new()
            .name("PrivacyMonitor".to_string())
            .spawn(move || {
                let mut last = PrivacyStatus::query();
                let _ = tx.send(AppEvent::PrivacyChanged(last.clone()));

                while running.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(1200));
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }
                    let cur = PrivacyStatus::query();
                    if cur != last {
                        last = cur.clone();
                        let _ = tx.send(AppEvent::PrivacyChanged(cur));
                    }
                }
            })
            .ok();
    }
}

impl Drop for PrivacyListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}
