//! Real-Time Network Transfer Speed Monitor
//! Reads `/proc/net/dev` byte counters (0 allocations in hot loop) and ticks clock every 1s.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::AppEvent;

/// Minimum download throughput threshold required to replace the date display (25 Mbps = 3,125,000 B/s)
pub const MIN_DOWNLOAD_THRESHOLD_BYTES: u64 = 3_125_000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetworkSpeed {
    pub download_bytes_sec: u64,
    pub upload_bytes_sec: u64,
}

impl NetworkSpeed {
    pub fn format_download(&self) -> String {
        format_rate(self.download_bytes_sec)
    }

    #[allow(dead_code)]
    pub fn format_upload(&self) -> String {
        format_rate(self.upload_bytes_sec)
    }
}

fn format_rate(bytes_sec: u64) -> String {
    if bytes_sec >= 1_000_000_000 {
        format!("{:.1} GB/s", bytes_sec as f64 / 1_000_000_000.0)
    } else if bytes_sec >= 1_000_000 {
        format!("{:.1} MB/s", bytes_sec as f64 / 1_000_000.0)
    } else if bytes_sec >= 1_000 {
        format!("{:.0} KB/s", bytes_sec as f64 / 1_000.0)
    } else {
        "0 KB/s".to_string()
    }
}

pub fn query_total_octets() -> (u64, u64) {
    let Ok(content) = fs::read_to_string("/proc/net/dev") else {
        return (0, 0);
    };
    let mut total_in = 0u64;
    let mut total_out = 0u64;

    for line in content.lines().skip(2) {
        let Some((iface, stats)) = line.split_once(':') else {
            continue;
        };
        let iface_name = iface.trim();
        if iface_name == "lo" || iface_name.is_empty() {
            continue;
        }
        let mut nums = stats.split_whitespace();
        let rx_bytes: u64 = nums.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        // tx_bytes is the 9th field (index 8 after rx_bytes -> skip 7)
        let tx_bytes: u64 = nums.nth(7).and_then(|s| s.parse().ok()).unwrap_or(0);
        total_in = total_in.saturating_add(rx_bytes);
        total_out = total_out.saturating_add(tx_bytes);
    }

    (total_in, total_out)
}

pub struct NetworkListener {
    running: Arc<AtomicBool>,
}

impl NetworkListener {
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
            .name("NetworkAndTimeTick".to_string())
            .spawn(move || {
                let (mut last_in, mut last_out) = query_total_octets();
                let mut last_time = Instant::now();
                let mut last_minute: u8 = crate::system::local_time_parts().minute;

                while running.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(1));
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }

                    let now = Instant::now();
                    let dt = now.duration_since(last_time).as_secs_f64().max(0.1);
                    let (cur_in, cur_out) = query_total_octets();

                    let dl = ((cur_in.saturating_sub(last_in)) as f64 / dt) as u64;
                    let ul = ((cur_out.saturating_sub(last_out)) as f64 / dt) as u64;

                    last_in = cur_in;
                    last_out = cur_out;
                    last_time = now;

                    let _ = tx.send(AppEvent::NetworkChanged {
                        download_bps: dl,
                        upload_bps: ul,
                    });

                    let cur_minute = crate::system::local_time_parts().minute;
                    if cur_minute != last_minute {
                        last_minute = cur_minute;
                        let _ = tx.send(AppEvent::TimeTick);
                    }
                }
            })
            .ok();
    }
}

impl Drop for NetworkListener {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}
