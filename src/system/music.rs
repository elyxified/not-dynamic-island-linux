//! Music Playback Automation for AI Assistant (YouTube Music / YouTube / Spotify)

use std::path::PathBuf;
use std::process::{Command, Stdio};

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::app_launcher::sanitize_browser_profile;
use crate::system::weather::url_encode_query;
use crate::system::{config_dir, http_client, AppEvent};

#[derive(Clone, Debug)]
pub struct MusicStatusPayload {
    pub message: String,
    pub is_error: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromiumBrowser {
    Edge,
    Chrome,
    Brave,
}

impl ChromiumBrowser {
    pub fn bin_candidates(&self) -> &'static [&'static str] {
        match self {
            ChromiumBrowser::Edge => &["microsoft-edge", "microsoft-edge-stable"],
            ChromiumBrowser::Chrome => &["google-chrome", "google-chrome-stable", "chromium"],
            ChromiumBrowser::Brave => &["brave", "brave-browser"],
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            ChromiumBrowser::Edge => "Edge",
            ChromiumBrowser::Chrome => "Chrome",
            ChromiumBrowser::Brave => "Brave",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum MusicBrowserMode {
    #[default]
    Default,
    Browser {
        browser: ChromiumBrowser,
        app_mode: bool,
        profile: Option<String>,
    },
}

impl MusicBrowserMode {
    pub fn parse_config(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (mode_raw, profile_raw) = match trimmed.split_once(':') {
            Some((left, right)) => (left, Some(right)),
            None => (trimmed, None),
        };
        let normalized = mode_raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase()
            .replace('_', "-");
        let profile = profile_raw
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(sanitize_browser_profile);

        match normalized.as_str() {
            "default" | "auto" | "system" | "sistem" | "normal" => Some(Self::Default),
            "edge-app" | "edgeapp" | "edge-pwa" | "msedge-app" | "msedge-pwa" => {
                Some(Self::Browser { browser: ChromiumBrowser::Edge, app_mode: true, profile })
            }
            "edge" | "msedge" => {
                Some(Self::Browser { browser: ChromiumBrowser::Edge, app_mode: false, profile })
            }
            "chrome-app" | "chromeapp" | "chrome-pwa" => {
                Some(Self::Browser { browser: ChromiumBrowser::Chrome, app_mode: true, profile })
            }
            "chrome" | "google-chrome" => {
                Some(Self::Browser { browser: ChromiumBrowser::Chrome, app_mode: false, profile })
            }
            "brave-app" | "braveapp" | "brave-pwa" => {
                Some(Self::Browser { browser: ChromiumBrowser::Brave, app_mode: true, profile })
            }
            "brave" => {
                Some(Self::Browser { browser: ChromiumBrowser::Brave, app_mode: false, profile })
            }
            _ => None,
        }
    }

    pub fn to_config_string(&self) -> String {
        match self {
            Self::Default => "default".to_string(),
            Self::Browser { browser, app_mode, profile } => {
                let base = match (browser, app_mode) {
                    (ChromiumBrowser::Edge, true) => "edge-app",
                    (ChromiumBrowser::Edge, false) => "edge",
                    (ChromiumBrowser::Chrome, true) => "chrome-app",
                    (ChromiumBrowser::Chrome, false) => "chrome",
                    (ChromiumBrowser::Brave, true) => "brave-app",
                    (ChromiumBrowser::Brave, false) => "brave",
                };
                if let Some(p) = profile {
                    format!("{}:{}", base, sanitize_browser_profile(p))
                } else {
                    base.to_string()
                }
            }
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::Default => "Browser Default".to_string(),
            Self::Browser { browser, app_mode, profile } => {
                let mode_str = if *app_mode {
                    format!("{} App", browser.display_name())
                } else {
                    browser.display_name().to_string()
                };
                if let Some(p) = profile {
                    format!("{} ({})", mode_str, p)
                } else {
                    mode_str
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicPlatform {
    YouTubeMusic,
    YouTube,
    Spotify,
}

impl MusicPlatform {
    pub fn display_name(&self) -> &'static str {
        match self {
            MusicPlatform::YouTubeMusic => "YouTube Music",
            MusicPlatform::YouTube => "YouTube",
            MusicPlatform::Spotify => "Spotify",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "ytmusic" | "youtube music" | "yt music" | "ytm" => Some(MusicPlatform::YouTubeMusic),
            "youtube" | "yt" | "yutup" => Some(MusicPlatform::YouTube),
            "spotify" | "spoti" => Some(MusicPlatform::Spotify),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayMusicRequest {
    pub query: String,
    pub platform: MusicPlatform,
}

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let sb = s.as_bytes();
    let pb = prefix.as_bytes();
    if sb.len() >= pb.len() && sb[..pb.len()].eq_ignore_ascii_case(pb) && s.is_char_boundary(pb.len()) {
        Some(&s[pb.len()..])
    } else {
        None
    }
}

fn strip_ascii_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let sb = s.as_bytes();
    let xb = suffix.as_bytes();
    if sb.len() >= xb.len() {
        let split = sb.len() - xb.len();
        if sb[split..].eq_ignore_ascii_case(xb) && s.is_char_boundary(split) {
            return Some(&s[..split]);
        }
    }
    None
}

fn strip_trailing_polite_and_punct(mut s: &str) -> &str {
    const POLITE_SUFFIXES: &[&str] = &[
        " dong", " ya", " yah", " pls", " please", " tolong",
        " sekarang", " dulu", " deh", " bro", " gan", " min", " nya",
    ];
    loop {
        let before = s;
        s = s.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '!' | '?' | '.' | ','));
        for suffix in POLITE_SUFFIXES {
            if let Some(rest) = strip_ascii_suffix_ci(s, suffix) {
                s = rest.trim_end();
            }
        }
        if s == before {
            break;
        }
    }
    s
}

fn strip_leading_platform(s: &str) -> (&str, Option<MusicPlatform>) {
    const LEADING_PLATFORMS: &[(&str, MusicPlatform)] = &[
        ("di youtube music ", MusicPlatform::YouTubeMusic),
        ("on youtube music ", MusicPlatform::YouTubeMusic),
        ("di yt music ", MusicPlatform::YouTubeMusic),
        ("on yt music ", MusicPlatform::YouTubeMusic),
        ("di ytmusic ", MusicPlatform::YouTubeMusic),
        ("on ytmusic ", MusicPlatform::YouTubeMusic),
        ("di ytm ", MusicPlatform::YouTubeMusic),
        ("on ytm ", MusicPlatform::YouTubeMusic),
        ("di youtube ", MusicPlatform::YouTube),
        ("on youtube ", MusicPlatform::YouTube),
        ("di yt ", MusicPlatform::YouTube),
        ("on yt ", MusicPlatform::YouTube),
        ("di spotify ", MusicPlatform::Spotify),
        ("on spotify ", MusicPlatform::Spotify),
        ("di spoti ", MusicPlatform::Spotify),
    ];
    for (prefix, platform) in LEADING_PLATFORMS {
        if let Some(rest) = strip_ascii_prefix_ci(s, prefix) {
            return (rest.trim_start(), Some(*platform));
        }
    }
    (s, None)
}

fn strip_trailing_platform(s: &str) -> (&str, Option<MusicPlatform>) {
    const TRAILING_PLATFORMS: &[(&str, MusicPlatform)] = &[
        (" di youtube music", MusicPlatform::YouTubeMusic),
        (" on youtube music", MusicPlatform::YouTubeMusic),
        (" via youtube music", MusicPlatform::YouTubeMusic),
        (" di yt music", MusicPlatform::YouTubeMusic),
        (" on yt music", MusicPlatform::YouTubeMusic),
        (" di ytmusic", MusicPlatform::YouTubeMusic),
        (" on ytmusic", MusicPlatform::YouTubeMusic),
        (" di ytm", MusicPlatform::YouTubeMusic),
        (" on ytm", MusicPlatform::YouTubeMusic),
        (" youtube music", MusicPlatform::YouTubeMusic),
        (" yt music", MusicPlatform::YouTubeMusic),
        (" di youtube", MusicPlatform::YouTube),
        (" on youtube", MusicPlatform::YouTube),
        (" via youtube", MusicPlatform::YouTube),
        (" di yt", MusicPlatform::YouTube),
        (" on yt", MusicPlatform::YouTube),
        (" youtube", MusicPlatform::YouTube),
        (" di spotify", MusicPlatform::Spotify),
        (" on spotify", MusicPlatform::Spotify),
        (" via spotify", MusicPlatform::Spotify),
        (" di spoti", MusicPlatform::Spotify),
        (" spotify", MusicPlatform::Spotify),
    ];
    for (suffix, platform) in TRAILING_PLATFORMS {
        if let Some(rest) = strip_ascii_suffix_ci(s, suffix) {
            return (rest.trim_end(), Some(*platform));
        }
    }
    (s, None)
}

fn clean_music_query(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        if s.len() >= 2
            && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
        {
            s = s[1..s.len() - 1].trim();
        } else {
            break;
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    let mut cleaned_words = Vec::with_capacity(words.len());
    for (idx, word) in words.iter().enumerate() {
        let is_interior = idx > 0 && idx + 1 < words.len();
        if is_interior
            && (word.eq_ignore_ascii_case("dari")
                || word.eq_ignore_ascii_case("oleh")
                || word.eq_ignore_ascii_case("by"))
        {
            continue;
        }
        cleaned_words.push(*word);
    }
    cleaned_words.join(" ")
}

pub fn extract_play_music_intent(prompt: &str) -> Option<PlayMusicRequest> {
    let mut cur = prompt.trim();
    if cur.is_empty() {
        return None;
    }

    const POLITE_WRAPPERS: &[&str] = &["minta tolong ", "tolong ", "minta ", "coba ", "bisa ", "boleh "];
    loop {
        let before = cur;
        for w in POLITE_WRAPPERS {
            if let Some(rest) = strip_ascii_prefix_ci(cur, w) {
                cur = rest.trim_start();
            }
        }
        if cur == before {
            break;
        }
    }

    const MUSIC_PREFIXES: &[&str] = &[
        "putarkan lagu ", "putarin lagu ", "putar lagu ", "mainkan lagu ", "setelkan lagu ", "setel lagu ",
        "play song ", "play track ", "play music ", "putar musik ", "putarin musik ", "setel musik ",
        "carikan lagu ", "cari lagu ", "dengarkan lagu ", "dengerin lagu ",
        "putarkan ", "putarin ", "putar ", "mainkan ", "setelkan ", "setel ", "play ", "lagu ", "musik ",
    ];

    let mut matched = None;
    for prefix in MUSIC_PREFIXES {
        if let Some(rest) = strip_ascii_prefix_ci(cur, prefix) {
            matched = Some(rest.trim_start());
            break;
        }
    }
    let body = strip_trailing_polite_and_punct(matched?);
    let (body, lead_plat) = strip_leading_platform(body);
    let (body, trail_plat) = strip_trailing_platform(body);
    let query = clean_music_query(body);
    if query.is_empty() {
        return None;
    }
    let platform = trail_plat.or(lead_plat).unwrap_or(MusicPlatform::YouTubeMusic);
    Some(PlayMusicRequest { query, platform })
}

pub fn parse_action_play_music(payload: &str) -> Option<PlayMusicRequest> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (raw_query, platform) = if let Some((left, right)) = trimmed.rsplit_once(':') {
        if let Some(p) = MusicPlatform::from_token(right) {
            (left, p)
        } else {
            (trimmed, MusicPlatform::YouTubeMusic)
        }
    } else {
        (trimmed, MusicPlatform::YouTubeMusic)
    };
    let query = clean_music_query(raw_query);
    if query.is_empty() {
        return None;
    }
    Some(PlayMusicRequest { query, platform })
}

pub fn is_valid_youtube_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn extract_first_youtube_video_id_bytes(haystack: &[u8]) -> Option<String> {
    const RENDERER_MARKER: &[u8] = b"\"videoRenderer\":{";
    const VIDEO_ID_MARKER: &[u8] = b"\"videoId\":\"";

    let mut offset = 0usize;
    while let Some(rel_pos) = haystack[offset..].windows(RENDERER_MARKER.len()).position(|w| w == RENDERER_MARKER) {
        let obj_start = offset + rel_pos + RENDERER_MARKER.len();
        let search_limit = (obj_start + 128).min(haystack.len());
        if let Some(id_rel) = haystack[obj_start..search_limit].windows(VIDEO_ID_MARKER.len()).position(|w| w == VIDEO_ID_MARKER) {
            let id_start = obj_start + id_rel + VIDEO_ID_MARKER.len();
            if id_start + 12 <= haystack.len() && haystack[id_start + 11] == b'"' {
                if let Ok(candidate) = std::str::from_utf8(&haystack[id_start..id_start + 11]) {
                    if is_valid_youtube_video_id(candidate) {
                        return Some(candidate.to_string());
                    }
                }
            }
        }
        offset = obj_start;
    }
    None
}

pub fn search_youtube_first_video_id(query: &str) -> Option<String> {
    let clean = query.trim();
    if clean.is_empty() {
        return None;
    }
    let url = format!("https://www.youtube.com/results?search_query={}", url_encode_query(clean));
    let resp = http_client()
        .get(&url)
        .header("Accept-Language", "en-US,en;q=0.9")
        .send()
        .ok()?;
    let bytes = resp.bytes().ok()?;
    extract_first_youtube_video_id_bytes(&bytes)
}

pub fn build_music_target_url(query: &str, platform: MusicPlatform, resolved_video_id: Option<&str>) -> String {
    let valid_id = resolved_video_id.filter(|id| is_valid_youtube_video_id(id));
    match platform {
        MusicPlatform::Spotify => format!("spotify:search:{}", url_encode_query(query)),
        MusicPlatform::YouTubeMusic => valid_id
            .map(|id| format!("https://music.youtube.com/watch?v={}", id))
            .unwrap_or_else(|| format!("https://music.youtube.com/search?q={}", url_encode_query(query))),
        MusicPlatform::YouTube => valid_id
            .map(|id| format!("https://www.youtube.com/watch?v={}", id))
            .unwrap_or_else(|| format!("https://www.youtube.com/results?search_query={}", url_encode_query(query))),
    }
}

fn music_player_config_path() -> PathBuf {
    config_dir().join("music_player.txt")
}

pub fn load_music_browser_mode() -> MusicBrowserMode {
    std::fs::read_to_string(music_player_config_path())
        .ok()
        .and_then(|s| MusicBrowserMode::parse_config(&s))
        .unwrap_or(MusicBrowserMode::Default)
}

pub fn save_music_browser_mode(mode: &MusicBrowserMode) -> bool {
    let path = music_player_config_path();
    if matches!(mode, MusicBrowserMode::Default) {
        return !path.exists() || std::fs::remove_file(path).is_ok();
    }
    std::fs::write(path, mode.to_config_string()).is_ok()
}

pub fn extract_music_player_config_intent(prompt: &str) -> Option<MusicBrowserMode> {
    let trimmed = strip_trailing_polite_and_punct(prompt.trim());
    let lower = trimmed.to_lowercase();
    if matches!(lower.as_str(), "set musik default" | "set music default" | "reset musik" | "reset music" | "musik default" | "music default") {
        return Some(MusicBrowserMode::Default);
    }
    const CONFIG_PREFIXES: &[&str] = &[
        "set pemutar musik ", "ganti pemutar musik ", "set music browser ",
        "music browser ", "atur musik ", "ganti musik ", "set musik ", "set music ", "musik pakai ",
    ];
    let body = CONFIG_PREFIXES.iter().find_map(|p| strip_ascii_prefix_ci(trimmed, p))?;
    let body = strip_trailing_polite_and_punct(body.trim());
    if body.is_empty() {
        return None;
    }
    let normalized = body
        .split_whitespace()
        .map(|w| if w.eq_ignore_ascii_case("pwa") { "app".to_string() } else { w.to_ascii_lowercase() })
        .collect::<Vec<_>>()
        .join("-");
    MusicBrowserMode::parse_config(&normalized)
}

fn open_music_url_with_mode(url: &str, mode: &MusicBrowserMode) -> bool {
    if let MusicBrowserMode::Browser { browser, app_mode, profile } = mode {
        for bin in browser.bin_candidates() {
            let mut cmd = Command::new(bin);
            if *app_mode {
                cmd.arg(format!("--app={}", url));
            } else {
                cmd.arg(url);
            }
            if let Some(p) = profile {
                cmd.arg(format!("--profile-directory={}", p));
            }
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            if cmd.spawn().is_ok() {
                return true;
            }
        }
    }
    Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

pub fn play_music_async(req: PlayMusicRequest, notify_tx: Option<Sender<AppEvent>>) {
    std::thread::Builder::new()
        .name("MusicPlayWorker".to_string())
        .spawn(move || {
            let mode = load_music_browser_mode();
            let (message, is_error) = match req.platform {
                MusicPlatform::Spotify => {
                    let target_url = build_music_target_url(&req.query, MusicPlatform::Spotify, None);
                    if Command::new("xdg-open").arg(&target_url).spawn().is_ok() {
                        (format!("Pencarian \"{}\" berhasil dibuka di Spotify.", req.query), false)
                    } else {
                        ("Gagal membuka Spotify.".to_string(), true)
                    }
                }
                MusicPlatform::YouTubeMusic | MusicPlatform::YouTube => {
                    let video_id = search_youtube_first_video_id(&req.query);
                    let target_url = build_music_target_url(&req.query, req.platform, video_id.as_deref());
                    let launched = open_music_url_with_mode(&target_url, &mode);
                    let mode_tag = if matches!(mode, MusicBrowserMode::Default) {
                        String::new()
                    } else {
                        format!(" via {}", mode.display_label())
                    };
                    if launched {
                        if video_id.is_some() {
                            (format!("Berhasil memutar \"{}\" di {}{}.", req.query, req.platform.display_name(), mode_tag), false)
                        } else {
                            (format!("Hasil pencarian \"{}\" dibuka di {}{}.", req.query, req.platform.display_name(), mode_tag), false)
                        }
                    } else {
                        (format!("Gagal membuka {} untuk \"{}\".", req.platform.display_name(), req.query), true)
                    }
                }
            };
            if let Some(tx) = notify_tx {
                let _ = tx.send(AppEvent::MusicStatus(MusicStatusPayload { message, is_error }));
            }
        })
        .ok();
}
