//! CapsLock Hardware LED & Wayland Modifier Listener

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::AppEvent;

pub struct KeyboardHook {
    running: Arc<AtomicBool>,
}

impl KeyboardHook {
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
            .name("CapsLockLedWatcher".to_string())
            .spawn(move || {
                let mut last_state = query_capslock_led();
                while running.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(120));
                    let cur = query_capslock_led();
                    if let (Some(prev), Some(now)) = (last_state, cur) {
                        if prev != now {
                            last_state = Some(now);
                            let _ = tx.send(AppEvent::CapsLockChanged(now));
                        }
                    } else if cur.is_some() {
                        last_state = cur;
                    }
                }
            })
            .ok();
    }
}

impl Drop for KeyboardHook {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

pub fn query_capslock_led() -> Option<bool> {
    let leds_dir = Path::new("/sys/class/leds");
    let entries = fs::read_dir(leds_dir).ok()?;
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.ends_with("::capslock"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();

    for p in paths {
        if let Ok(val) = fs::read_to_string(p.join("brightness")) {
            if let Ok(num) = val.trim().parse::<u32>() {
                return Some(num > 0);
            }
        }
    }
    None
}
