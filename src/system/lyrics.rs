//! Synced Lyrics Fetcher & Synchronizer
//! Uses LRCLIB (open lyrics database) with offline disk cache and Romanization support.

use std::sync::{Arc, Mutex};
use std::thread;

use crate::system::romaji::{contains_cjk_or_hangul, fetch_google_romaji_all, offline_romanize};

#[derive(Clone, Debug, Default)]
pub struct SyncedLyrics {
    #[allow(dead_code)]
    pub track_title: String,
    pub lines: Vec<(f32, String)>,
    pub romaji_lines: Vec<(f32, String)>,
    pub has_cjk: bool,
}

impl SyncedLyrics {
    pub fn has_romaji(&self) -> bool {
        self.has_cjk && !self.romaji_lines.is_empty()
    }

    /// Incorporates a calibrated 0.30s vocal anticipation lead so lyrics highlight right as the singer articulates.
    pub fn get_active_index(&self, position_secs: f32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let effective_time = position_secs + 0.30;
        let mut active_idx = 0;
        for (i, (t, _)) in self.lines.iter().enumerate() {
            if *t <= effective_time {
                active_idx = i;
            } else {
                break;
            }
        }
        active_idx
    }

    #[allow(dead_code)]
    pub fn get_current_lines(&self, position_secs: f32) -> (String, String, String) {
        if self.lines.is_empty() {
            return (
                String::new(),
                "♪ Enjoying the music ♪".to_string(),
                String::new(),
            );
        }

        let active_idx = self.get_active_index(position_secs);
        let prev = if active_idx > 0 {
            self.lines[active_idx - 1].1.clone()
        } else {
            String::new()
        };
        let curr = self.lines[active_idx].1.clone();
        let next = if active_idx + 1 < self.lines.len() {
            self.lines[active_idx + 1].1.clone()
        } else {
            String::new()
        };
        (prev, curr, next)
    }
}

pub struct LyricsManager {
    current: Arc<Mutex<SyncedLyrics>>,
    last_fetched_title: Arc<Mutex<String>>,
}

impl LyricsManager {
    pub fn new() -> Self {
        Self {
            current: Arc::new(Mutex::new(SyncedLyrics::default())),
            last_fetched_title: Arc::new(Mutex::new(String::new())),
        }
    }

    pub fn get_lyrics(&self) -> SyncedLyrics {
        self.current.lock().map(|l| l.clone()).unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut last) = self.last_fetched_title.lock() {
            last.clear();
        }
        if let Ok(mut cur) = self.current.lock() {
            *cur = SyncedLyrics::default();
        }
    }

    pub fn fetch_for_track(&self, title: &str, artist: &str) {
        let title_clean = title.trim().to_string();
        let artist_clean = artist.trim().to_string();

        if title_clean.is_empty() {
            self.clear();
            return;
        }

        {
            let mut last = self.last_fetched_title.lock().unwrap();
            if *last == title_clean {
                return;
            }
            *last = title_clean.clone();
        }

        if let Some(cached) = load_lyrics_from_disk(&title_clean, &artist_clean) {
            if !cached.has_cjk
                || (!cached.romaji_lines.is_empty() && cached.romaji_lines.len() == cached.lines.len())
            {
                if let Ok(mut lock) = self.current.lock() {
                    *lock = cached;
                }
                return;
            }
        }

        let current_arc = self.current.clone();
        thread::spawn(move || {
            let mut lyrics = fetch_lrclib_lyrics(&title_clean, &artist_clean);
            let has_cjk = lyrics.lines.iter().any(|(_, text)| contains_cjk_or_hangul(text));
            lyrics.has_cjk = has_cjk;

            if has_cjk {
                lyrics.romaji_lines = lyrics
                    .lines
                    .iter()
                    .map(|(t, text)| (*t, offline_romanize(text)))
                    .collect();
            }

            if let Ok(mut lock) = current_arc.lock() {
                *lock = lyrics.clone();
            }

            if has_cjk && !lyrics.lines.is_empty() {
                let raw_lines: Vec<String> = lyrics.lines.iter().map(|(_, t)| t.clone()).collect();
                let enriched = fetch_google_romaji_all(&raw_lines);
                if enriched.len() == lyrics.lines.len() {
                    let mut updated_romaji = Vec::with_capacity(lyrics.lines.len());
                    for (i, (t, _)) in lyrics.lines.iter().enumerate() {
                        let text = if !enriched[i].trim().is_empty() {
                            enriched[i].clone()
                        } else {
                            lyrics.romaji_lines[i].1.clone()
                        };
                        updated_romaji.push((*t, text));
                    }
                    lyrics.romaji_lines = updated_romaji.clone();
                    if let Ok(mut lock) = current_arc.lock() {
                        lock.romaji_lines = updated_romaji;
                    }
                    save_lyrics_to_disk(&title_clean, &artist_clean, &lyrics);
                }
            } else if !lyrics.lines.is_empty() {
                save_lyrics_to_disk(&title_clean, &artist_clean, &lyrics);
            }
        });
    }
}

fn get_cache_file_path(title: &str, artist: &str) -> Option<std::path::PathBuf> {
    let cache_dir = crate::system::config_dir().join("lyrics_cache");
    let _ = std::fs::create_dir_all(&cache_dir);

    let clean_artist = artist.trim();
    let clean_title = title.trim();
    let mut safe_name = String::with_capacity(clean_artist.len() + clean_title.len() + 1);
    for c in format!("{}_{}", clean_artist, clean_title).chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            safe_name.push(c);
        } else if !safe_name.ends_with('_') {
            safe_name.push('_');
        }
    }
    let truncated: String = safe_name.chars().take(80).collect();
    let trimmed = truncated.trim_matches('_');
    if trimmed.is_empty() {
        return None;
    }
    Some(cache_dir.join(format!("{}.txt", trimmed)))
}

fn load_lyrics_from_path(path: &std::path::Path, title: &str) -> Option<SyncedLyrics> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut lines = Vec::new();
    let mut romaji_lines = Vec::new();
    let mut has_cjk = false;

    for line in content.lines() {
        if let Some(val) = line.strip_prefix("HAS_CJK=") {
            has_cjk = val.trim() == "1";
        } else if let Some(val) = line.strip_prefix("LINE=") {
            let parts: Vec<&str> = val.splitn(3, '|').collect();
            if parts.len() >= 2 {
                if let Ok(t) = parts[0].parse::<f32>() {
                    let orig = parts[1].to_string();
                    let ro = if parts.len() == 3 && !parts[2].is_empty() {
                        parts[2].to_string()
                    } else {
                        orig.clone()
                    };
                    lines.push((t, orig));
                    romaji_lines.push((t, ro));
                }
            }
        }
    }

    if lines.is_empty() {
        return None;
    }

    Some(SyncedLyrics {
        track_title: title.to_string(),
        lines,
        romaji_lines,
        has_cjk,
    })
}

fn load_lyrics_from_disk(title: &str, artist: &str) -> Option<SyncedLyrics> {
    let path = get_cache_file_path(title, artist)?;
    load_lyrics_from_path(&path, title)
}

fn save_lyrics_to_path(path: &std::path::Path, title: &str, lyrics: &SyncedLyrics) {
    if lyrics.lines.is_empty() {
        return;
    }
    let mut content = String::with_capacity(lyrics.lines.len() * 64);
    content.push_str(&format!("TITLE={}\n", title));
    content.push_str(&format!("HAS_CJK={}\n", if lyrics.has_cjk { "1" } else { "0" }));
    for (i, (t, orig)) in lyrics.lines.iter().enumerate() {
        let ro = if i < lyrics.romaji_lines.len() {
            &lyrics.romaji_lines[i].1
        } else {
            orig
        };
        content.push_str(&format!("LINE={:.2}|{}|{}\n", t, orig, ro));
    }
    let _ = std::fs::write(path, content);
}

fn save_lyrics_to_disk(title: &str, artist: &str, lyrics: &SyncedLyrics) {
    if let Some(path) = get_cache_file_path(title, artist) {
        save_lyrics_to_path(&path, title, lyrics);
    }
}

fn fetch_lrclib_lyrics(title: &str, artist: &str) -> SyncedLyrics {
    let mut result = SyncedLyrics {
        track_title: title.to_string(),
        lines: Vec::new(),
        romaji_lines: Vec::new(),
        has_cjk: false,
    };

    let url = format!(
        "https://lrclib.net/api/get?track_name={}&artist_name={}",
        url_encode(title),
        url_encode(artist)
    );
    if let Ok(resp) = crate::system::http_client().get(&url).send() {
        if let Ok(json_str) = resp.text() {
            result.lines = parse_lrc_json(&json_str);
        }
    }

    result
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn parse_lrc_json(json: &str) -> Vec<(f32, String)> {
    let mut lines = Vec::new();
    let marker = "\"syncedLyrics\":\"";
    if let Some(start_idx) = json.find(marker) {
        let content = &json[start_idx + marker.len()..];
        let end_idx = content.find("\",\"").unwrap_or(content.len());
        let lrc_raw = &content[..end_idx];

        let unescaped = lrc_raw.replace("\\n", "\n").replace("\\\"", "\"");
        let mut global_offset_secs: f32 = 0.0;

        for line in unescaped.lines() {
            let line = line.trim();
            if line.to_lowercase().starts_with("[offset:") {
                if let Some(close) = line.find(']') {
                    let offset_str = line[8..close].trim();
                    if let Ok(ms) = offset_str.parse::<f32>() {
                        global_offset_secs = ms / 1000.0;
                    }
                }
                continue;
            }

            if line.starts_with('[') {
                if let Some(close_bracket) = line.find(']') {
                    let time_part = &line[1..close_bracket];
                    let text_part = line[close_bracket + 1..].trim();

                    if let Some(secs) = parse_lrc_time(time_part) {
                        if !text_part.is_empty() {
                            let adjusted = (secs + global_offset_secs).max(0.0);
                            lines.push((adjusted, text_part.to_string()));
                        }
                    }
                }
            }
        }
    }
    lines
}

fn parse_lrc_time(t: &str) -> Option<f32> {
    let parts: Vec<&str> = t.split(':').collect();
    if parts.len() == 2 {
        let mins: f32 = parts[0].trim().parse().ok()?;
        let secs: f32 = parts[1].trim().parse().ok()?;
        Some(mins * 60.0 + secs)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lyrics_cache_roundtrip() {
        let test_lyrics = SyncedLyrics {
            track_title: "Test Song".to_string(),
            lines: vec![
                (1.5, "君に出会う前の自分を忘れたみたいに".to_string()),
                (4.2, "君が居た頃の記憶を忘れられたなら".to_string()),
            ],
            romaji_lines: vec![
                (1.5, "Kimi ni deau mae no jibun o wasureta mitai ni".to_string()),
                (4.2, "kimi ga ita koro no kioku o wasure raretanara".to_string()),
            ],
            has_cjk: true,
        };

        let tmp_path = std::env::temp_dir().join("ndi_test_lyrics_cache.txt");
        save_lyrics_to_path(&tmp_path, "Test Song", &test_lyrics);
        let loaded = load_lyrics_from_path(&tmp_path, "Test Song").expect("Must load cached lyrics");
        let _ = std::fs::remove_file(&tmp_path);

        assert_eq!(loaded.track_title, "Test Song");
        assert!(loaded.has_cjk);
        assert_eq!(loaded.lines.len(), 2);
        assert_eq!(loaded.romaji_lines.len(), 2);
        assert_eq!(loaded.romaji_lines[0].1, "Kimi ni deau mae no jibun o wasureta mitai ni");
    }
}
