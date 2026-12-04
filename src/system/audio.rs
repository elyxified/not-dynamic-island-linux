//! Event-Driven PipeWire / PulseAudio Volume & Headphone Listener
//! Uses `pactl subscribe` stream (0% CPU at rest) + `wpctl`/`pactl` queries.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::AppEvent;

pub struct VolumeListener {
    running: Arc<AtomicBool>,
}

impl VolumeListener {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn start(&mut self, tx: Sender<AppEvent>) -> Result<(), String> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let running = Arc::clone(&self.running);

        thread::Builder::new()
            .name("AudioEventListener".to_string())
            .spawn(move || {
                let mut last_vol: Option<(u32, bool)> = query_default_sink_volume();
                let mut last_hp: Option<String> = query_active_headphone_name();

                let Ok(mut child) = Command::new("pactl")
                    .arg("subscribe")
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                else {
                    return;
                };

                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        if !running.load(Ordering::Relaxed) {
                            break;
                        }
                        if line.contains("on sink") || line.contains("on server") || line.contains("on card") {
                            if let Some((vol, muted)) = query_default_sink_volume() {
                                if last_vol != Some((vol, muted)) {
                                    last_vol = Some((vol, muted));
                                    let _ = tx.send(AppEvent::VolumeChanged { level: vol, muted });
                                }
                            }
                            let cur_hp = query_active_headphone_name();
                            if cur_hp != last_hp {
                                match (&last_hp, &cur_hp) {
                                    (_, Some(name)) => {
                                        let bat = query_bluetooth_battery(name).unwrap_or(if is_bt_name(name) { 85 } else { 0 });
                                        let _ = tx.send(AppEvent::HeadphonesChanged {
                                            name: name.clone(),
                                            battery: bat,
                                            connected: true,
                                        });
                                    }
                                    (Some(prev_name), None) => {
                                        let _ = tx.send(AppEvent::HeadphonesChanged {
                                            name: prev_name.clone(),
                                            battery: 0,
                                            connected: false,
                                        });
                                    }
                                    _ => {}
                                }
                                last_hp = cur_hp;
                            }
                        }
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
            })
            .map_err(|e| e.to_string())?;

        Ok(())
    }

    pub fn get_current_volume(&self) -> Option<(u32, bool)> {
        query_default_sink_volume()
    }
}

impl Drop for VolumeListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

pub fn query_default_sink_volume() -> Option<(u32, bool)> {
    // 1. PipeWire / WirePlumber (`wpctl`)
    if let Ok(out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let muted = text.contains("[MUTED]");
            if let Some(f) = text.split_whitespace().nth(1).and_then(|s| s.parse::<f32>().ok()) {
                return Some(((f * 100.0).round().clamp(0.0, 150.0) as u32, muted));
            }
        }
    }

    // 2. PulseAudio / pipewire-pulse (`pactl`)
    let vol_out = Command::new("pactl")
        .args(["get-sink-volume", "@DEFAULT_SINK@"])
        .output()
        .ok()?;
    if !vol_out.status.success() {
        return None;
    }
    let vol_text = String::from_utf8_lossy(&vol_out.stdout);
    let pct = vol_text
        .split_whitespace()
        .find_map(|tok| tok.strip_suffix('%').and_then(|n| n.parse::<u32>().ok()))?;
    let muted = Command::new("pactl")
        .args(["get-sink-mute", "@DEFAULT_SINK@"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("yes"))
        .unwrap_or(false);
    Some((pct.min(150), muted))
}

fn is_bt_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("bluetooth")
        || lower.contains("bluez")
        || lower.contains("airpod")
        || lower.contains("buds")
        || lower.contains("wh-1000")
        || lower.contains("wf-1000")
        || lower.contains("wireless")
}

fn is_headphone_or_external(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("headphone")
        || lower.contains("headset")
        || lower.contains("earphone")
        || lower.contains("earbud")
        || lower.contains("buds")
        || lower.contains("airpod")
        || lower.contains("wh-1000")
        || lower.contains("wf-1000")
        || lower.contains("bose")
        || lower.contains("wireless")
        || lower.contains("bluetooth")
        || lower.contains("bluez")
}

fn query_active_headphone_name() -> Option<String> {
    let out = Command::new("wpctl")
        .args(["inspect", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut nick = None;
    let mut desc = None;
    let mut node_name = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("node.nick = ") {
            nick = Some(v.trim_matches('"').to_string());
        } else if let Some(v) = t.strip_prefix("node.description = ") {
            desc = Some(v.trim_matches('"').to_string());
        } else if let Some(v) = t.strip_prefix("node.name = ") {
            node_name = Some(v.trim_matches('"').to_string());
        }
    }
    let display = nick.or(desc).unwrap_or_default();
    let check = format!("{} {}", display, node_name.unwrap_or_default());
    if is_headphone_or_external(&check) && !display.is_empty() {
        Some(display)
    } else {
        None
    }
}

fn query_bluetooth_battery(_name: &str) -> Option<u32> {
    // Check UPower devices for headset/headphones battery if exposed
    let out = Command::new("upower").args(["-d"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut in_headset = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("Device:") {
            let l = t.to_lowercase();
            in_headset = l.contains("headset") || l.contains("headphone") || l.contains("bluez");
        } else if in_headset && t.starts_with("percentage:") {
            let pct_str = t.trim_start_matches("percentage:").trim().trim_end_matches('%');
            if let Ok(p) = pct_str.parse::<f32>() {
                return Some(p.round() as u32);
            }
        }
    }
    None
}
