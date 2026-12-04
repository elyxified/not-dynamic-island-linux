//! Event-Driven Display Backlight Listener via `inotify` on `/sys/class/backlight/*/brightness`
//! Zero polling: kernel wakes thread only when backlight hardware changes.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use inotify::{Inotify, WatchMask};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::AppEvent;

pub struct BrightnessListener {
    running: Arc<AtomicBool>,
}

impl BrightnessListener {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn register(&mut self, tx: Sender<AppEvent>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let running = Arc::clone(&self.running);

        thread::Builder::new()
            .name("BrightnessInotify".to_string())
            .spawn(move || {
                let Some((cur_path, max_val)) = find_backlight_device() else {
                    return;
                };

                let mut last_pct = read_brightness_pct(&cur_path, max_val);
                let Ok(mut inotify) = Inotify::init() else {
                    return;
                };
                if inotify
                    .watches()
                    .add(&cur_path, WatchMask::MODIFY | WatchMask::CLOSE_WRITE)
                    .is_err()
                {
                    return;
                }

                let mut buf = [0u8; 1024];
                while running.load(Ordering::Relaxed) {
                    match inotify.read_events_blocking(&mut buf) {
                        Ok(events) => {
                            let mut any = false;
                            for _ in events {
                                any = true;
                            }
                            if any {
                                if let Some(pct) = read_brightness_pct(&cur_path, max_val) {
                                    if Some(pct) != last_pct {
                                        last_pct = Some(pct);
                                        let _ = tx.send(AppEvent::BrightnessChanged(pct));
                                    }
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok();
    }
}

impl Drop for BrightnessListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

fn find_backlight_device() -> Option<(PathBuf, u32)> {
    let dir = Path::new("/sys/class/backlight");
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        let b_path = p.join("brightness");
        let max_path = p.join("max_brightness");
        if b_path.exists() && max_path.exists() {
            if let Ok(max_str) = fs::read_to_string(&max_path) {
                if let Ok(max_val) = max_str.trim().parse::<u32>() {
                    if max_val > 0 {
                        return Some((b_path, max_val));
                    }
                }
            }
        }
    }
    None
}

pub fn read_brightness_pct(path: &Path, max_val: u32) -> Option<u32> {
    let raw = fs::read_to_string(path).ok()?;
    let val: u32 = raw.trim().parse().ok()?;
    let pct = ((val as f32 / max_val as f32) * 100.0).round().clamp(0.0, 100.0) as u32;
    Some(pct)
}

#[allow(dead_code)]
pub fn current_brightness_pct() -> Option<u32> {
    let (p, max_v) = find_backlight_device()?;
    read_brightness_pct(&p, max_v)
}
