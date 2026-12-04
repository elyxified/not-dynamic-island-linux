//! Event-Driven Linux Power, Battery & Energy-Saver Listener
//! Uses UPower D-Bus PropertiesChanged + /sys/class/power_supply/* + PowerProfiles.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::MatchRule;

use crate::system::AppEvent;

pub struct PowerListener {
    running: Arc<AtomicBool>,
}

impl PowerListener {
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
            .name("PowerListener".to_string())
            .spawn(move || {
                let mut last = query_power_status_all();
                let _ = tx.send(AppEvent::PowerChanged {
                    is_charging: last.1,
                    is_energy_saver: last.2,
                    percent: last.0,
                });

                if let Ok(conn) = Connection::system() {
                    let rule_upower = MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender("org.freedesktop.UPower")
                        .and_then(|b| b.interface("org.freedesktop.DBus.Properties"))
                        .and_then(|b| b.member("PropertiesChanged"))
                        .map(|b| b.build());
                    let rule_pp = MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .sender("net.hadess.PowerProfiles")
                        .and_then(|b| b.interface("org.freedesktop.DBus.Properties"))
                        .and_then(|b| b.member("PropertiesChanged"))
                        .map(|b| b.build());

                    if let (Ok(ru), Ok(rpp)) = (rule_upower, rule_pp) {
                        let _ = MessageIterator::for_match_rule(rpp, &conn, Some(8));
                        if let Ok(mut iter) = MessageIterator::for_match_rule(ru, &conn, Some(16)) {
                            for msg in &mut iter {
                                if !running.load(Ordering::Relaxed) {
                                    break;
                                }
                                if msg.is_ok() {
                                    let cur = query_power_status_all();
                                    if cur != last {
                                        last = cur;
                                        let _ = tx.send(AppEvent::PowerChanged {
                                            is_charging: cur.1,
                                            is_energy_saver: cur.2,
                                            percent: cur.0,
                                        });
                                    }
                                }
                            }
                            return;
                        }
                    }
                }

                // Fallback low-frequency sysfs check if UPower D-Bus is unavailable
                while running.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(5));
                    let cur = query_power_status_all();
                    if cur != last {
                        last = cur;
                        let _ = tx.send(AppEvent::PowerChanged {
                            is_charging: cur.1,
                            is_energy_saver: cur.2,
                            percent: cur.0,
                        });
                    }
                }
            })
            .ok();
    }
}

impl Drop for PowerListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

/// Returns (percent, is_charging, is_energy_saver)
pub fn query_power_status_all() -> (u32, bool, bool) {
    let (bat, chg) = query_sysfs_battery();
    let saver = query_power_saver_profile();
    (bat, chg, saver)
}

pub fn query_sysfs_battery() -> (u32, bool) {
    let ps_dir = Path::new("/sys/class/power_supply");
    let Ok(entries) = fs::read_dir(ps_dir) else {
        return (100, false);
    };

    let mut percent: Option<u32> = None;
    let mut is_charging = false;

    for entry in entries.flatten() {
        let path = entry.path();
        let supply_type = fs::read_to_string(path.join("type")).unwrap_or_default();
        let st = supply_type.trim();
        if st == "Battery" {
            if let Ok(cap) = fs::read_to_string(path.join("capacity")) {
                if let Ok(p) = cap.trim().parse::<u32>() {
                    percent = Some(p.min(100));
                }
            }
            if let Ok(status) = fs::read_to_string(path.join("status")) {
                let s = status.trim();
                if s == "Charging" || s == "Full" {
                    // Check AC online separately too
                }
                if s == "Charging" {
                    is_charging = true;
                }
            }
        } else if st == "Mains" {
            if let Ok(online) = fs::read_to_string(path.join("online")) {
                if online.trim() == "1" {
                    is_charging = true;
                }
            }
        }
    }

    (percent.unwrap_or(100), is_charging)
}

fn query_power_saver_profile() -> bool {
    let Ok(conn) = Connection::system() else {
        return false;
    };
    let Ok(proxy) = Proxy::new(
        &conn,
        "net.hadess.PowerProfiles",
        "/net/hadess/PowerProfiles",
        "net.hadess.PowerProfiles",
    ) else {
        return false;
    };
    proxy
        .get_property::<String>("ActiveProfile")
        .map(|p| p == "power-saver")
        .unwrap_or(false)
}
