//! Online Artwork Fetcher & Cacher
//! Fetches posters/thumbnails for streaming media using TVMaze & Wikipedia APIs
//! and decodes images to 48x48 ARGB8888 pixels using the `image` crate.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::thread;

use image::imageops::FilterType;
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::media::MediaTrackInfo;
use crate::system::AppEvent;

pub fn decode_image_bytes(bytes: &[u8], target_w: usize, target_h: usize) -> Option<(Vec<u32>, usize, usize)> {
    let img = image::load_from_memory(bytes).ok()?;
    let resized = img.resize_exact(target_w as u32, target_h as u32, FilterType::Triangle);
    let rgba = resized.to_rgba8();
    let mut pixels = Vec::with_capacity(target_w * target_h);
    for px in rgba.pixels() {
        let a = px[3] as u32;
        let r = px[0] as u32;
        let g = px[1] as u32;
        let b = px[2] as u32;
        pixels.push((a << 24) | (r << 16) | (g << 8) | b);
    }
    Some((pixels, target_w, target_h))
}

pub struct ArtworkManager {
    cache: Arc<Mutex<HashMap<String, Option<(Vec<u32>, usize, usize)>>>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl ArtworkManager {
    pub fn new() -> Self {
        Self {
            cache: Arc::new(Mutex::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn get_cached(&self, title: &str) -> Option<(Vec<u32>, usize, usize)> {
        let clean = clean_media_title(title);
        if clean.is_empty() {
            return None;
        }
        let cache = self.cache.lock().ok()?;
        cache.get(&clean).cloned().flatten()
    }

    pub fn fetch_for_media(
        &self,
        tx: Sender<AppEvent>,
        raw_title: &str,
        raw_artist: &str,
        info_arc: Arc<Mutex<MediaTrackInfo>>,
    ) {
        let clean = clean_media_title(raw_title);
        if clean.is_empty() {
            return;
        }

        {
            if let Ok(cache) = self.cache.lock() {
                if cache.contains_key(&clean) {
                    return;
                }
            }
            let mut in_flight = match self.in_flight.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if in_flight.contains(&clean) {
                return;
            }
            in_flight.insert(clean.clone());
        }

        let cache_arc = self.cache.clone();
        let in_flight_arc = self.in_flight.clone();
        let target_title = raw_title.to_string();
        let target_artist = raw_artist.to_string();

        thread::spawn(move || {
            let result = fetch_artwork_online(&clean, &target_artist);

            if let Ok(mut cache) = cache_arc.lock() {
                cache.insert(clean.clone(), result.clone());
            }
            if let Ok(mut in_flight) = in_flight_arc.lock() {
                in_flight.remove(&clean);
            }

            if let Some((pixels, w, h)) = result {
                let mut updated = false;
                if let Ok(mut info) = info_arc.lock() {
                    if info.title == target_title {
                        info.artwork_pixels = Some(pixels);
                        info.artwork_w = w;
                        info.artwork_h = h;
                        updated = true;
                    }
                }
                if updated {
                    let _ = tx.send(AppEvent::MediaChanged);
                }
            }
        });
    }
}

pub fn clean_media_title(raw: &str) -> String {
    let mut title = raw.trim().to_string();

    let suffixes = [
        " - Netflix", " | Netflix", " - Watch on Netflix", " | Watch on Netflix",
        " - YouTube", " | YouTube", " - Disney+", " | Disney+",
        " - Prime Video", " | Prime Video", " - HBO Max", " | HBO Max",
        " - Apple TV", " | Apple TV", " - Hulu", " | Hulu",
    ];
    for suf in &suffixes {
        let lower_title = title.to_lowercase();
        let lower_suf = suf.to_lowercase();
        if lower_title.ends_with(&lower_suf) {
            let mut cut = title.len().saturating_sub(suf.len());
            while cut > 0 && !title.is_char_boundary(cut) {
                cut -= 1;
            }
            if cut > 0 {
                title = title[..cut].trim().to_string();
            }
        }
    }

    if title.to_lowercase().starts_with("watch ") {
        title = title[6..].trim().to_string();
    }

    if title.ends_with(')') {
        if let Some(open) = title.rfind('(') {
            let inner = title[open + 1..title.len() - 1].trim();
            if inner.len() == 4 && inner.chars().all(|c| c.is_ascii_digit()) {
                title = title[..open].trim().to_string();
            }
        }
    }

    let season_markers = [
        ": Season", " - Season", ": season", " - season",
        ": Series", " - Series", ": Part", " - Part",
        ": Chapter", " - Chapter", ": Episode", " - Episode",
        " - S0", " - S1", " - S2", " - S3", " - S4", " - S5",
        ": S0", ": S1", ": S2", ": S3", ": S4", ": S5",
        " S0", " S1", " S2", " S3", " S4", " S5",
    ];
    for marker in &season_markers {
        if let Some(pos) = title.find(marker) {
            let candidate = title[..pos].trim();
            if candidate.len() >= 2 {
                title = candidate.to_string();
                break;
            }
        }
    }

    let lower = title.to_lowercase();
    if matches!(lower.as_str(), "netflix" | "chrome" | "msedge" | "firefox" | "opera" | "chromium" | "") {
        return String::new();
    }
    title
}

fn fetch_artwork_online(title: &str, _artist: &str) -> Option<(Vec<u32>, usize, usize)> {
    if title.is_empty() {
        return None;
    }

    let tvmaze_url = format!("https://api.tvmaze.com/singlesearch/shows?q={}", url_encode(title));
    if let Some(body) = http_get_bytes(&tvmaze_url) {
        if let Ok(json) = std::str::from_utf8(&body) {
            if let Some(img_url) = extract_tvmaze_image(json) {
                if let Some(img_bytes) = http_get_bytes(&img_url) {
                    if let Some(decoded) = decode_image_bytes(&img_bytes, 48, 48) {
                        return Some(decoded);
                    }
                }
            }
        }
    }

    let wiki_title = title.replace(' ', "_");
    let wiki_url = format!(
        "https://en.wikipedia.org/api/rest_v1/page/summary/{}",
        url_encode(&wiki_title)
    );
    if let Some(body) = http_get_bytes(&wiki_url) {
        if let Ok(json) = std::str::from_utf8(&body) {
            if let Some(img_url) = extract_wikipedia_thumbnail(json) {
                if let Some(img_bytes) = http_get_bytes(&img_url) {
                    if let Some(decoded) = decode_image_bytes(&img_bytes, 48, 48) {
                        return Some(decoded);
                    }
                }
            }
        }
    }

    let search_url = format!(
        "https://en.wikipedia.org/w/api.php?action=opensearch&search={}&limit=1&format=json",
        url_encode(title)
    );
    if let Some(body) = http_get_bytes(&search_url) {
        if let Ok(json) = std::str::from_utf8(&body) {
            if let Some(best_title) = extract_wikipedia_opensearch_title(json) {
                let best_wiki = best_title.replace(' ', "_");
                let sum_url = format!(
                    "https://en.wikipedia.org/api/rest_v1/page/summary/{}",
                    url_encode(&best_wiki)
                );
                if let Some(sum_body) = http_get_bytes(&sum_url) {
                    if let Ok(sum_json) = std::str::from_utf8(&sum_body) {
                        if let Some(img_url) = extract_wikipedia_thumbnail(sum_json) {
                            if let Some(img_bytes) = http_get_bytes(&img_url) {
                                if let Some(decoded) = decode_image_bytes(&img_bytes, 48, 48) {
                                    return Some(decoded);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    None
}

pub fn http_get_bytes(url: &str) -> Option<Vec<u8>> {
    let resp = crate::system::http_client().get(url).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().ok()?;
    if bytes.is_empty() || bytes.len() > 5 * 1024 * 1024 {
        return None;
    }
    Some(bytes.to_vec())
}

fn extract_tvmaze_image(json: &str) -> Option<String> {
    let img_pos = json.find("\"image\":")?;
    let sub = &json[img_pos..];
    if let Some(m_pos) = sub.find("\"medium\":\"") {
        let url_part = &sub[m_pos + 10..];
        let end = url_part.find('"')?;
        return Some(url_part[..end].replace("\\/", "/"));
    }
    if let Some(o_pos) = sub.find("\"original\":\"") {
        let url_part = &sub[o_pos + 12..];
        let end = url_part.find('"')?;
        return Some(url_part[..end].replace("\\/", "/"));
    }
    None
}

fn extract_wikipedia_thumbnail(json: &str) -> Option<String> {
    let thumb_pos = json.find("\"thumbnail\":")?;
    let sub = &json[thumb_pos..];
    let src_pos = sub.find("\"source\":\"")?;
    let url_part = &sub[src_pos + 10..];
    let end = url_part.find('"')?;
    Some(url_part[..end].replace("\\/", "/"))
}

fn extract_wikipedia_opensearch_title(json: &str) -> Option<String> {
    let first_comma = json.find(",[")?;
    let titles_sub = &json[first_comma + 2..];
    let start_quote = titles_sub.find('"')?;
    let title_part = &titles_sub[start_quote + 1..];
    let end_quote = title_part.find('"')?;
    let title = &title_part[..end_quote];
    if !title.is_empty() {
        Some(title.to_string())
    } else {
        None
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_media_title() {
        assert_eq!(clean_media_title("Stranger Things: Season 4: Chapter One - Netflix"), "Stranger Things");
        assert_eq!(clean_media_title("Squid Game: Season 1"), "Squid Game");
        assert_eq!(clean_media_title("Glass Onion: A Knives Out Mystery - Netflix"), "Glass Onion: A Knives Out Mystery");
        assert_eq!(clean_media_title("Watch Extraction 2 | Netflix"), "Extraction 2");
        assert_eq!(clean_media_title("Avatar: The Way of Water (2022)"), "Avatar: The Way of Water");
    }
}
