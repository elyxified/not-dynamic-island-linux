//! Multi-Monitor Management with dynamic enumeration and persistent targeting

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::system::config_dir;
use crate::window::{x11::X11MonitorInfo, WaylandMonitorInfo};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayTarget {
    FollowCursor,
    Specific(usize), // 1-based monitor index
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub refresh_hz: u32,
}

impl From<&WaylandMonitorInfo> for MonitorInfo {
    fn from(m: &WaylandMonitorInfo) -> Self {
        Self {
            index: m.index,
            name: m.name.clone(),
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
            refresh_hz: m.refresh_hz,
        }
    }
}

/// Maps monitor refresh rate in Hz to optimal animation timer tick interval in milliseconds.
/// Uses sub-frame oversampling cadence:
/// - 60Hz: 8ms (~125Hz)
/// - 75Hz: 7ms (~142Hz)
/// - 90-100Hz: 6ms (~166Hz)
/// - 120-144Hz: 5ms (~200Hz)
/// - 165-180Hz: 4ms (~250Hz)
/// - 240Hz+: 3ms (~333Hz)
pub fn hz_to_interval(hz: u32) -> u32 {
    match hz {
        0..=70 => 8,
        71..=85 => 7,
        86..=110 => 6,
        111..=155 => 5,
        156..=200 => 4,
        _ => 3,
    }
}

pub struct DisplayManager {
    pub monitors: Vec<MonitorInfo>,
    pub target: DisplayTarget,
    file_path: PathBuf,
}

impl DisplayManager {
    pub fn new() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let exe_file = exe_dir.join("display.json");
        let file_path = if exe_file.exists() {
            exe_file
        } else {
            config_dir().join("display.json")
        };

        let target = Self::load_saved_target(&file_path);
        Self {
            monitors: Vec::new(),
            target,
            file_path,
        }
    }

    pub fn sync_from_wayland(&mut self, wl_monitors: &[WaylandMonitorInfo]) {
        self.monitors = wl_monitors.iter().map(MonitorInfo::from).collect();
    }

    pub fn sync_from_x11(&mut self, x11_monitors: &[X11MonitorInfo]) {
        self.monitors = x11_monitors
            .iter()
            .map(|m| MonitorInfo {
                index: m.index,
                name: m.name.clone(),
                x: m.x,
                y: m.y,
                width: m.width,
                height: m.height,
                refresh_hz: m.refresh_hz,
            })
            .collect();
    }

    pub fn set_target(&mut self, target: DisplayTarget) {
        self.target = target;
        let val = match target {
            DisplayTarget::FollowCursor => "follow".to_string(),
            DisplayTarget::Specific(idx) => format!("monitor:{}", idx),
        };
        let _ = fs::write(&self.file_path, val);
    }

    fn load_saved_target(path: &PathBuf) -> DisplayTarget {
        if let Ok(raw) = fs::read_to_string(path) {
            let t = raw.trim();
            if let Some(num) = t.strip_prefix("monitor:") {
                if let Ok(idx) = num.parse::<usize>() {
                    if idx >= 1 {
                        return DisplayTarget::Specific(idx);
                    }
                }
            }
        }
        DisplayTarget::FollowCursor
    }

    pub fn get_cursor_monitor_index(&self) -> Option<usize> {
        if self.monitors.len() <= 1 {
            return self.monitors.first().map(|m| m.index);
        }
        let out = Command::new("hyprctl").args(["cursorpos", "-j"]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let x = extract_int(&text, "\"x\"")?;
        let y = extract_int(&text, "\"y\"")?;
        for m in &self.monitors {
            if x >= m.x && x < m.x + m.width && y >= m.y && y < m.y + m.height {
                return Some(m.index);
            }
        }
        None
    }
}

fn extract_int(json: &str, key: &str) -> Option<i32> {
    let idx = json.find(key)?;
    let rest = &json[idx + key.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let end = after
        .find(|c: char| !(c.is_ascii_digit() || c == '-'))
        .unwrap_or(after.len());
    after[..end].parse().ok()
}
