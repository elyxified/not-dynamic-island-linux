pub mod app_launcher;
pub mod artwork;
pub mod assistant;
pub mod audio;
pub mod brightness;
pub mod calendar;
pub mod color_picker;
pub mod display;
pub mod eco_qos;
pub mod keyboard;
pub mod lyrics;
pub mod media;
pub mod music;
pub mod network;
pub mod noctalia;
pub mod notifications;
pub mod power;
pub mod privacy;
pub mod romaji;
pub mod screenshot;
pub mod shelf;
pub mod snip;
pub mod timer;
pub mod todo;
pub mod weather;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[allow(unused_imports)]
pub use assistant::{AssistantManager, AssistantState};
#[allow(unused_imports)]
pub use artwork::ArtworkManager;
pub use audio::VolumeListener;
pub use brightness::BrightnessListener;
#[allow(unused_imports)]
pub use calendar::{CalendarEvent, CalendarManager};
#[allow(unused_imports)]
pub use display::{DisplayManager, DisplayTarget, MonitorInfo};
pub use eco_qos::{enable_eco_qos, trim_working_set};
pub use keyboard::KeyboardHook;
#[allow(unused_imports)]
pub use lyrics::{LyricsManager, SyncedLyrics};
#[allow(unused_imports)]
pub use media::{MediaController, MediaTrackInfo};
pub use network::{NetworkListener, NetworkSpeed, MIN_DOWNLOAD_THRESHOLD_BYTES};
pub use notifications::{NotificationListener, ToastNotificationPayload};
pub use power::PowerListener;
#[allow(unused_imports)]
pub use privacy::{PrivacyListener, PrivacyStatus};
#[allow(unused_imports)]
pub use shelf::{FileShelf, ScreenshotWatcher, ShelfItem, ShelfItemKind};
#[allow(unused_imports)]
pub use todo::{TodoItem, TodoList};
#[allow(unused_imports)]
pub use weather::{WeatherCondition, WeatherInfo, WeatherManager};

#[derive(Clone, Debug)]
pub enum AppEvent {
    VolumeChanged { level: u32, muted: bool },
    HeadphonesChanged { name: String, battery: u32, connected: bool },
    MediaChanged,
    PowerChanged { is_charging: bool, is_energy_saver: bool, percent: u32 },
    BrightnessChanged(u32),
    NotificationArrived(ToastNotificationPayload),
    CapsLockChanged(bool),
    PrivacyChanged(PrivacyStatus),
    NetworkChanged { download_bps: u64, upload_bps: u64 },
    TimeTick,
    CalendarUpdated,
    WeatherUpdated(WeatherInfo),
    AssistantReply,
    MusicStatus(music::MusicStatusPayload),
    ShelfItemReady(shelf::PendingShelfItem),
    DisplayCursorMoved,
    DesktopContextChanged,
    NoctaliaColorsChanged,
    ToggleAssistantHotkey,
}

/// Shared config directory: `$XDG_CONFIG_HOME/NotDynamicIsland` or `~/.config/NotDynamicIsland`.
pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("NotDynamicIsland");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Shared pictures directory: `$XDG_PICTURES_DIR` or `~/Pictures`.
pub fn pictures_dir() -> PathBuf {
    std::env::var_os("XDG_PICTURES_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Pictures")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Shared blocking HTTP client with TLS connection pooling.
pub fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(8))
            .user_agent("Mozilla/5.0 (X11; Linux x86_64) NotDynamicIsland/2.1")
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    })
}

/// Decodes a single-byte-to-UTF8 URL-encoded string if needed.
#[derive(Clone, Copy, Debug)]
pub struct LocalTimeParts {
    pub year: u16,
    pub month: u8,     // 1..=12
    pub day: u8,       // 1..=31
    pub weekday: u8,   // 0=Sun..=6=Sat
    pub hour: u8,      // 0..=23
    pub minute: u8,    // 0..=59
    #[allow(dead_code)]
    pub second: u8,    // 0..=59
}

#[repr(C)]
struct LibcTm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    tm_gmtoff: isize,
    tm_zone: *const i8,
}

unsafe extern "C" {
    fn localtime_r(timep: *const i64, result: *mut LibcTm) -> *mut LibcTm;
}

pub fn local_time_parts() -> LocalTimeParts {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    unsafe {
        let mut tm = std::mem::zeroed::<LibcTm>();
        if !localtime_r(&secs, &mut tm).is_null() {
            return LocalTimeParts {
                year: (tm.tm_year + 1900).max(1970) as u16,
                month: (tm.tm_mon + 1).clamp(1, 12) as u8,
                day: tm.tm_mday.clamp(1, 31) as u8,
                weekday: tm.tm_wday.clamp(0, 6) as u8,
                hour: tm.tm_hour.clamp(0, 23) as u8,
                minute: tm.tm_min.clamp(0, 59) as u8,
                second: tm.tm_sec.clamp(0, 59) as u8,
            };
        }
    }
    LocalTimeParts {
        year: 2026,
        month: 1,
        day: 1,
        weekday: 4,
        hour: 0,
        minute: 0,
        second: 0,
    }
}
