//! Calendar Management with Month Grid, Daily Agenda, and Google Calendar Live Sync

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::{config_dir, http_client, local_time_parts, AppEvent};

#[derive(Clone, Debug, PartialEq)]
pub struct CalendarEvent {
    pub id: u32,
    pub title: String,
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub time_str: String,
    pub color_idx: u8,
    pub is_gcal: bool,
}

pub struct CalendarManager {
    pub events: Vec<CalendarEvent>,
    pub next_id: u32,
    pub view_year: u16,
    pub view_month: u8,
    pub selected_day: u8,
    pub today_year: u16,
    pub today_month: u8,
    pub today_day: u8,
    pub gcal_url: String,
    pub is_syncing: bool,
    pub sync_status: String,
    pub is_input_active: bool,
    pub input: crate::ui::TextInput,
    pub scroll_offset: usize,
    file_path: PathBuf,
    sync_url_path: PathBuf,
    is_sync_running: Arc<AtomicBool>,
}

pub fn is_leap_year(year: u16) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 => 31,
        2 => if is_leap_year(year) { 29 } else { 28 },
        3 => 31,
        4 => 30,
        5 => 31,
        6 => 30,
        7 => 31,
        8 => 31,
        9 => 30,
        10 => 31,
        11 => 30,
        12 => 31,
        _ => 30,
    }
}

/// Tomohiko Sakamoto's algorithm: 0 = Sunday, 1 = Monday, ..., 6 = Saturday
pub fn day_of_week(y: u16, m: u8, d: u8) -> u8 {
    static T: [u16; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut y = y;
    if m < 3 {
        y -= 1;
    }
    ((y + y / 4 - y / 100 + y / 400 + T[(m - 1) as usize] + d as u16) % 7) as u8
}

#[allow(dead_code)]
pub fn month_name(month: u8) -> &'static str {
    match month {
        1 => "JANUARY", 2 => "FEBRUARY", 3 => "MARCH", 4 => "APRIL",
        5 => "MAY", 6 => "JUNE", 7 => "JULY", 8 => "AUGUST",
        9 => "SEPTEMBER", 10 => "OCTOBER", 11 => "NOVEMBER", 12 => "DECEMBER",
        _ => "CALENDAR",
    }
}

pub fn month_short(month: u8) -> &'static str {
    match month {
        1 => "Jan", 2 => "Feb", 3 => "Mar", 4 => "Apr",
        5 => "May", 6 => "Jun", 7 => "Jul", 8 => "Aug",
        9 => "Sep", 10 => "Oct", 11 => "Nov", 12 => "Dec",
        _ => "???",
    }
}

pub fn day_name_short(dow: u8) -> &'static str {
    match dow {
        0 => "Sun", 1 => "Mon", 2 => "Tue", 3 => "Wed",
        4 => "Thu", 5 => "Fri", _ => "Sat",
    }
}

impl CalendarManager {
    pub fn new() -> Self {
        let lt = local_time_parts();
        let (today_year, today_month, today_day) = (lt.year, lt.month, lt.day);

        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let exe_file = exe_dir.join("calendar.json");

        let (file_path, sync_url_path) = if exe_file.exists() {
            (exe_file, exe_dir.join("calendar_sync.txt"))
        } else {
            let dir = config_dir();
            (dir.join("calendar.json"), dir.join("calendar_sync.txt"))
        };

        let mut mgr = Self {
            events: Vec::new(),
            next_id: 1,
            view_year: today_year,
            view_month: today_month,
            selected_day: today_day,
            today_year,
            today_month,
            today_day,
            gcal_url: String::new(),
            is_syncing: false,
            sync_status: "Offline".to_string(),
            is_input_active: false,
            input: crate::ui::TextInput::new(40),
            scroll_offset: 0,
            file_path,
            sync_url_path,
            is_sync_running: Arc::new(AtomicBool::new(false)),
        };

        mgr.load_sync_url();
        mgr.load_local();

        if mgr.events.is_empty() {
            mgr.add_event(
                "Welcome to Dynamic Island Calendar 🏝️".to_string(),
                "All Day".to_string(),
                0,
            );
        }

        mgr
    }

    pub fn update_today(&mut self) {
        let lt = local_time_parts();
        self.today_year = lt.year;
        self.today_month = lt.month;
        self.today_day = lt.day;
    }

    pub fn prev_month(&mut self) {
        if self.view_month == 1 {
            self.view_month = 12;
            self.view_year = self.view_year.saturating_sub(1);
        } else {
            self.view_month -= 1;
        }
        let max_days = days_in_month(self.view_year, self.view_month);
        self.selected_day = self.selected_day.clamp(1, max_days);
        self.scroll_offset = 0;
    }

    pub fn next_month(&mut self) {
        if self.view_month == 12 {
            self.view_month = 1;
            self.view_year = self.view_year.saturating_add(1);
        } else {
            self.view_month += 1;
        }
        let max_days = days_in_month(self.view_year, self.view_month);
        self.selected_day = self.selected_day.clamp(1, max_days);
        self.scroll_offset = 0;
    }

    pub fn jump_to_today(&mut self) {
        self.update_today();
        self.view_year = self.today_year;
        self.view_month = self.today_month;
        self.selected_day = self.today_day;
        self.scroll_offset = 0;
    }

    pub fn select_day(&mut self, day: u8) {
        let max_days = days_in_month(self.view_year, self.view_month);
        self.selected_day = day.clamp(1, max_days);
        self.scroll_offset = 0;
    }

    pub fn get_events_for_selected(&self) -> Vec<&CalendarEvent> {
        self.events
            .iter()
            .filter(|e| {
                e.year == self.view_year
                    && e.month == self.view_month
                    && e.day == self.selected_day
            })
            .collect()
    }

    pub fn has_events_on_day(&self, year: u16, month: u8, day: u8) -> bool {
        self.events
            .iter()
            .any(|e| e.year == year && e.month == month && e.day == day)
    }

    pub fn add_event(&mut self, title: String, time_str: String, color_idx: u8) {
        let id = self.next_id;
        self.next_id += 1;
        self.events.push(CalendarEvent {
            id,
            title,
            year: self.view_year,
            month: self.view_month,
            day: self.selected_day,
            time_str,
            color_idx: color_idx % 5,
            is_gcal: false,
        });
        self.save_local();
    }

    pub fn delete_event(&mut self, id: u32) {
        self.events.retain(|e| e.id != id);
        self.save_local();
    }

    pub fn start_input(&mut self) {
        self.is_input_active = true;
        self.input.clear();
    }

    pub fn cancel_input(&mut self) {
        self.is_input_active = false;
        self.input.clear();
    }

    pub fn commit_input(&mut self) {
        let clean = self.input.text.trim().to_string();
        if !clean.is_empty() {
            let (time_str, title) = parse_user_event_input(&clean);
            let color = ((self.selected_day as usize + self.events.len()) % 5) as u8;
            self.add_event(title, time_str, color);
        }
        self.is_input_active = false;
        self.input.clear();
    }

    #[allow(dead_code)]
    pub fn input_char(&mut self, c: char) {
        self.input.insert_char(c);
    }

    #[allow(dead_code)]
    pub fn input_backspace(&mut self) {
        self.input.backspace();
    }

    pub fn load_sync_url(&mut self) {
        if self.sync_url_path.exists() {
            if let Ok(content) = fs::read_to_string(&self.sync_url_path) {
                for line in content.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        continue;
                    }
                    if trimmed.starts_with("https://") {
                        self.gcal_url = trimmed.to_string();
                        self.sync_status = "GCal Ready".to_string();
                        return;
                    }
                }
            }
            return;
        }

        let help = "# Paste your Google Calendar secret HTTPS iCal URL below:\n# Example: https://calendar.google.com/calendar/ical/.../basic.ics\n";
        let _ = fs::write(&self.sync_url_path, help);
    }

    pub fn load_local(&mut self) {
        if self.file_path.exists() {
            if let Ok(content) = fs::read_to_string(&self.file_path) {
                let mut loaded = Vec::new();
                let mut rest = content.as_str();

                while let Some(start_obj) = rest.find('{') {
                    let after_start = &rest[start_obj..];
                    if let Some(end_obj) = find_matching_brace(after_start) {
                        let obj_str = &after_start[..=end_obj];
                        let id = extract_json_num(obj_str, "\"id\":").unwrap_or(0);
                        let year = extract_json_num(obj_str, "\"year\":").unwrap_or(2026) as u16;
                        let month = extract_json_num(obj_str, "\"month\":").unwrap_or(10) as u8;
                        let day = extract_json_num(obj_str, "\"day\":").unwrap_or(1) as u8;
                        let color_idx = extract_json_num(obj_str, "\"color\":").unwrap_or(0) as u8;
                        let is_gcal = obj_str.contains("\"gcal\":true");
                        let title = extract_json_str(obj_str, "\"title\":").unwrap_or_default();
                        let time_str = extract_json_str(obj_str, "\"time\":").unwrap_or_else(|| "All Day".to_string());

                        if !title.is_empty() && id > 0 {
                            if id >= self.next_id {
                                self.next_id = id + 1;
                            }
                            loaded.push(CalendarEvent {
                                id,
                                title,
                                year,
                                month,
                                day,
                                time_str,
                                color_idx,
                                is_gcal,
                            });
                        }
                        rest = &after_start[end_obj + 1..];
                    } else {
                        break;
                    }
                }

                if !loaded.is_empty() {
                    self.events = loaded;
                }
            }
        }
    }

    pub fn save_local(&self) {
        let mut json = String::from("[\n");
        for (i, e) in self.events.iter().enumerate() {
            let comma = if i + 1 < self.events.len() { "," } else { "" };
            let escaped_title = e.title.replace('\\', "\\\\").replace('"', "\\\"");
            let escaped_time = e.time_str.replace('\\', "\\\\").replace('"', "\\\"");
            json.push_str(&format!(
                "  {{\"id\":{},\"year\":{},\"month\":{},\"day\":{},\"color\":{},\"gcal\":{},\"time\":\"{}\",\"title\":\"{}\"}}{}\n",
                e.id, e.year, e.month, e.day, e.color_idx, e.is_gcal, escaped_time, escaped_title, comma
            ));
        }
        json.push_str("]\n");
        let _ = fs::write(&self.file_path, json);
    }

    pub fn trigger_sync(&mut self, tx: Sender<AppEvent>) {
        if self.gcal_url.is_empty() {
            self.load_sync_url();
        }
        if self.gcal_url.is_empty() {
            self.sync_status = "No URL (see calendar_sync.txt)".to_string();
            return;
        }

        if self.is_sync_running.swap(true, Ordering::SeqCst) {
            return;
        }

        self.is_syncing = true;
        self.sync_status = "Syncing...".to_string();
        let running_flag = Arc::clone(&self.is_sync_running);
        let url = self.gcal_url.clone();
        let file_path = self.file_path.clone();

        thread::Builder::new()
            .name("calendar-sync".to_string())
            .spawn(move || {
                match fetch_url_native(&url) {
                    Ok(ics_content) => {
                        let parsed_events = parse_ics_feed(&ics_content);
                        if !parsed_events.is_empty() {
                            merge_gcal_events(&file_path, parsed_events);
                        }
                    }
                    Err(e) => {
                        eprintln!("[Calendar] Google Calendar sync failed: {}", e);
                    }
                }
                running_flag.store(false, Ordering::SeqCst);
                let _ = tx.send(AppEvent::CalendarUpdated);
            })
            .ok();
    }

    pub fn on_sync_completed(&mut self) {
        self.is_syncing = false;
        self.load_local();
        self.sync_status = "Google Calendar Synced".to_string();
    }
}

fn parse_user_event_input(text: &str) -> (String, String) {
    let parts: Vec<&str> = text.splitn(2, ' ').collect();
    if parts.len() == 2 {
        let first = parts[0];
        if (first.contains(':') || first.contains('.')) && first.chars().any(|c| c.is_ascii_digit()) {
            return (first.to_string(), parts[1].to_string());
        }
    }
    ("All Day".to_string(), text.to_string())
}

fn find_matching_brace(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut in_str = false;
    let mut escape = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if b == b'}' {
            return Some(i);
        }
    }
    None
}

fn extract_json_str(source: &str, key: &str) -> Option<String> {
    let key_pos = source.find(key)?;
    let val_start = key_pos + key.len();
    let quote1 = source[val_start..].find('"')? + val_start + 1;
    let mut quote2 = quote1;
    let bytes = source.as_bytes();
    while quote2 < bytes.len() {
        if bytes[quote2] == b'"' && (quote2 == 0 || bytes[quote2 - 1] != b'\\') {
            break;
        }
        quote2 += 1;
    }
    if quote2 >= bytes.len() {
        return None;
    }
    Some(source[quote1..quote2].replace("\\\"", "\"").replace("\\\\", "\\"))
}

fn extract_json_num(source: &str, key: &str) -> Option<u32> {
    let key_pos = source.find(key)?;
    let val_start = key_pos + key.len();
    let num_str: String = source[val_start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    num_str.parse::<u32>().ok()
}

pub fn fetch_url_native(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("URL must start with http:// or https://".to_string());
    }
    let resp = http_client()
        .get(trimmed)
        .send()
        .map_err(|e| format!("HTTP error: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP status {}", resp.status()));
    }
    resp.text().map_err(|e| format!("Body decode error: {}", e))
}

pub fn parse_ics_feed(content: &str) -> Vec<CalendarEvent> {
    let mut events = Vec::new();
    let mut cur_title = String::new();
    let mut cur_dtstart = String::new();
    let mut in_vevent = false;
    let mut event_id = 1000u32;

    let mut unfolded: Vec<String> = Vec::new();
    for line in content.lines() {
        if (line.starts_with(' ') || line.starts_with('\t')) && !unfolded.is_empty() {
            let last = unfolded.last_mut().unwrap();
            last.push_str(&line[1..]);
        } else {
            unfolded.push(line.to_string());
        }
    }

    for line in unfolded {
        let trimmed = line.trim();
        if trimmed == "BEGIN:VEVENT" {
            in_vevent = true;
            cur_title.clear();
            cur_dtstart.clear();
        } else if trimmed == "END:VEVENT" {
            if in_vevent && !cur_title.is_empty() && !cur_dtstart.is_empty() {
                if let Some((year, month, day, time_str)) = parse_ics_dtstart(&cur_dtstart) {
                    event_id += 1;
                    events.push(CalendarEvent {
                        id: event_id,
                        title: cur_title.clone(),
                        year,
                        month,
                        day,
                        time_str,
                        color_idx: (events.len() % 5) as u8,
                        is_gcal: true,
                    });
                }
            }
            in_vevent = false;
        } else if in_vevent {
            if trimmed.starts_with("SUMMARY:") || trimmed.starts_with("SUMMARY;") {
                if let Some(colon) = trimmed.find(':') {
                    let raw = &trimmed[colon + 1..];
                    cur_title = raw
                        .replace(r"\,", ",")
                        .replace(r"\;", ";")
                        .replace(r"\\", "\\")
                        .replace(r"\n", " ")
                        .replace(r"\N", " ")
                        .trim()
                        .to_string();
                }
            } else if trimmed.starts_with("DTSTART") {
                if let Some(colon) = trimmed.find(':') {
                    cur_dtstart = trimmed[colon + 1..].to_string();
                }
            }
        }
    }
    events
}

fn parse_ics_dtstart(val: &str) -> Option<(u16, u8, u8, String)> {
    if val.len() < 8 {
        return None;
    }
    let year = val[0..4].parse::<u16>().ok()?;
    let month = val[4..6].parse::<u8>().ok()?;
    let day = val[6..8].parse::<u8>().ok()?;

    if val.contains('T') {
        let t_pos = val.find('T')?;
        if val.len() >= t_pos + 5 {
            let mut hh = val[t_pos + 1..t_pos + 3].parse::<i32>().ok()?;
            let mm = val[t_pos + 3..t_pos + 5].parse::<u32>().ok()?;

            let (mut y, mut m, mut d) = (year, month, day);
            if val.ends_with('Z') {
                let offset_hours = get_local_tz_offset_hours();
                hh += offset_hours;
                if hh >= 24 {
                    hh -= 24;
                    d += 1;
                    let max_d = days_in_month(y, m);
                    if d > max_d {
                        d = 1;
                        m += 1;
                        if m > 12 {
                            m = 1;
                            y += 1;
                        }
                    }
                } else if hh < 0 {
                    hh += 24;
                    if d > 1 {
                        d -= 1;
                    } else {
                        if m > 1 {
                            m -= 1;
                        } else {
                            m = 12;
                            y -= 1;
                        }
                        d = days_in_month(y, m);
                    }
                }
            }
            return Some((y, m, d, format!("{:02}:{:02}", hh, mm)));
        }
    }

    Some((year, month, day, "All Day".to_string()))
}

#[repr(C)]
struct LibcTmTz {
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
    #[link_name = "localtime_r"]
    fn localtime_r_tz(timep: *const i64, result: *mut LibcTmTz) -> *mut LibcTmTz;
}

fn get_local_tz_offset_hours() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    unsafe {
        let mut tm = std::mem::zeroed::<LibcTmTz>();
        if !localtime_r_tz(&secs, &mut tm).is_null() {
            return (tm.tm_gmtoff / 3600) as i32;
        }
    }
    0
}

fn merge_gcal_events(file_path: &PathBuf, gcal_events: Vec<CalendarEvent>) {
    let mut all_events: Vec<CalendarEvent> = Vec::new();
    if file_path.exists() {
        if let Ok(content) = fs::read_to_string(file_path) {
            let mut rest = content.as_str();
            while let Some(start_obj) = rest.find('{') {
                let after_start = &rest[start_obj..];
                if let Some(end_obj) = find_matching_brace(after_start) {
                    let obj_str = &after_start[..=end_obj];
                    let is_gcal = obj_str.contains("\"gcal\":true");
                    if !is_gcal {
                        let id = extract_json_num(obj_str, "\"id\":").unwrap_or(0);
                        let year = extract_json_num(obj_str, "\"year\":").unwrap_or(2026) as u16;
                        let month = extract_json_num(obj_str, "\"month\":").unwrap_or(10) as u8;
                        let day = extract_json_num(obj_str, "\"day\":").unwrap_or(1) as u8;
                        let color_idx = extract_json_num(obj_str, "\"color\":").unwrap_or(0) as u8;
                        let title = extract_json_str(obj_str, "\"title\":").unwrap_or_default();
                        let time_str = extract_json_str(obj_str, "\"time\":").unwrap_or_else(|| "All Day".to_string());
                        if !title.is_empty() {
                            all_events.push(CalendarEvent {
                                id,
                                title,
                                year,
                                month,
                                day,
                                time_str,
                                color_idx,
                                is_gcal: false,
                            });
                        }
                    }
                    rest = &after_start[end_obj + 1..];
                } else {
                    break;
                }
            }
        }
    }

    all_events.extend(gcal_events);

    let mut json = String::from("[\n");
    for (i, e) in all_events.iter().enumerate() {
        let comma = if i + 1 < all_events.len() { "," } else { "" };
        let escaped_title = e.title.replace('\\', "\\\\").replace('"', "\\\"");
        let escaped_time = e.time_str.replace('\\', "\\\\").replace('"', "\\\"");
        json.push_str(&format!(
            "  {{\"id\":{},\"year\":{},\"month\":{},\"day\":{},\"color\":{},\"gcal\":{},\"time\":\"{}\",\"title\":\"{}\"}}{}\n",
            e.id, e.year, e.month, e.day, e.color_idx, e.is_gcal, escaped_time, escaped_title, comma
        ));
    }
    json.push_str("]\n");
    let _ = fs::write(file_path, json);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_ics_feed_with_folding_and_utc() {
        let sample_ics = r#"BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
DTSTART;TZID=Asia/Jakarta:20261111T170000
SUMMARY:Sprint Planning: Architecture and Collaboration: Think\, Create\, and 
 Collaborate
END:VEVENT
BEGIN:VEVENT
DTSTART:20261103T020000Z
SUMMARY:Morning Sync Session
END:VEVENT
END:VCALENDAR"#;

        let events = parse_ics_feed(sample_ics);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].title, "Sprint Planning: Architecture and Collaboration: Think, Create, and Collaborate");
        assert_eq!(events[0].year, 2026);
        assert_eq!(events[0].month, 11);
        assert_eq!(events[0].day, 11);
        assert_eq!(events[0].time_str, "17:00");
        assert!(events[0].is_gcal);

        assert_eq!(events[1].title, "Morning Sync Session");
        assert_eq!(events[1].year, 2026);
        assert_eq!(events[1].month, 11);
        assert!(events[1].is_gcal);
    }

    #[test]
    fn test_parse_user_event_input() {
        let (time, title) = parse_user_event_input("14:30 Meeting with Prof");
        assert_eq!(time, "14:30");
        assert_eq!(title, "Meeting with Prof");

        let (time2, title2) = parse_user_event_input("No Time Event");
        assert_eq!(time2, "All Day");
        assert_eq!(title2, "No Time Event");
    }

    #[test]
    fn test_load_sync_url_rejects_comments_and_http() {
        let temp_sync = std::env::temp_dir().join("ndi_test_calendar_sync_security.txt");
        let temp_cal = std::env::temp_dir().join("ndi_test_calendar_events_security.json");
        let _ = fs::write(
            &temp_sync,
            "# Example: https://example.com/ignored.ics\n# https://example.com/commented_out.ics\nhttp://example.com/insecure.ics\n",
        );

        let mut mgr = CalendarManager {
            events: Vec::new(),
            next_id: 1,
            view_year: 2026,
            view_month: 1,
            selected_day: 1,
            today_year: 2026,
            today_month: 1,
            today_day: 1,
            gcal_url: String::new(),
            is_syncing: false,
            sync_status: String::new(),
            is_input_active: false,
            input: crate::ui::TextInput::new(64),
            scroll_offset: 0,
            file_path: temp_cal,
            sync_url_path: temp_sync.clone(),
            is_sync_running: Arc::new(AtomicBool::new(false)),
        };

        mgr.load_sync_url();
        assert_eq!(mgr.gcal_url, "");

        let _ = fs::write(&temp_sync, "https://example.com/valid/calendar.ics\n");
        mgr.load_sync_url();
        assert_eq!(mgr.gcal_url, "https://example.com/valid/calendar.ics");

        let _ = fs::remove_file(&temp_sync);
    }
}
