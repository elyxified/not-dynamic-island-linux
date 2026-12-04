//! Noctalia Shell Live Color Palette Sync & Theme Parser
//! Reads Noctalia / Matugen / KDE / GTK color tokens with zero extra JSON crate dependencies:
//! - `~/.config/noctalia/colors.json`
//! - `~/.cache/noctalia/colors.json`
//! - `~/.config/quickshell/noctalia-shell/colors.json`
//! - `~/.local/share/color-schemes/Noctalia.colors`
//! - `~/.config/matugen/colors.json`
//! - `~/.config/gtk-4.0/colors.css` & `~/.config/gtk-3.0/colors.css`

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
        }
    }

    pub fn to_hex(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub fn mix(self, other: Self, t: f32) -> Self {
        let f = t.clamp(0.0, 1.0);
        Self {
            r: (self.r as f32 + (other.r as f32 - self.r as f32) * f).round().clamp(0.0, 255.0) as u8,
            g: (self.g as f32 + (other.g as f32 - self.g as f32) * f).round().clamp(0.0, 255.0) as u8,
            b: (self.b as f32 + (other.b as f32 - self.b as f32) * f).round().clamp(0.0, 255.0) as u8,
        }
    }

    pub fn shift(self, lighter: bool, amount: f32) -> Self {
        let target = if lighter {
            Self::new(255, 255, 255)
        } else {
            Self::new(0, 0, 0)
        };
        self.mix(target, amount)
    }

    pub fn luminance(self) -> f32 {
        (0.2126 * self.r as f32 + 0.7152 * self.g as f32 + 0.0722 * self.b as f32) / 255.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NoctaliaPalette {
    pub bg: Rgb,
    pub bg_deep: Rgb,
    pub surface: Rgb,
    pub surface_raised: Rgb,
    pub text_primary: Rgb,
    pub text_secondary: Rgb,
    pub text_tertiary: Rgb,
    pub outline: Rgb,
    pub accent: Rgb,
    pub success: Rgb,
    pub warn: Rgb,
    pub danger: Rgb,
    pub is_light: bool,
    pub source_label: String,
    pub source_path: Option<PathBuf>,
    pub modified: Option<SystemTime>,
}

impl Default for NoctaliaPalette {
    fn default() -> Self {
        Self::default_fallback()
    }
}

impl NoctaliaPalette {
    /// Iconic Noctalia Material-Olive Dark fallback when Noctalia isn't running or on disk yet.
    pub fn default_fallback() -> Self {
        Self {
            bg: Rgb::from_hex(0x14140C),
            bg_deep: Rgb::from_hex(0x0F0F09),
            surface: Rgb::from_hex(0x202018),
            surface_raised: Rgb::from_hex(0x2A2A22),
            text_primary: Rgb::from_hex(0xE5E3D6),
            text_secondary: Rgb::from_hex(0xC9C7B6),
            text_tertiary: Rgb::from_hex(0x918F80),
            outline: Rgb::from_hex(0x45453A),
            accent: Rgb::from_hex(0xC7CC79),
            success: Rgb::from_hex(0xA3D0BF),
            warn: Rgb::from_hex(0xE5E5C0),
            danger: Rgb::from_hex(0xFFB4AB),
            is_light: false,
            source_label: "Noctalia Default".to_string(),
            source_path: None,
            modified: None,
        }
    }

    pub fn load_or_default() -> Self {
        Self::load_live().unwrap_or_else(Self::default_fallback)
    }

    pub fn load_live() -> Option<Self> {
        for path in candidate_paths() {
            let Ok(raw) = std::fs::read_to_string(path) else {
                continue;
            };
            let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
            let parsed = match path.extension().and_then(|e| e.to_str()) {
                Some("json") => parse_noctalia_json(&raw),
                Some("colors") => parse_kde_colors(&raw),
                Some("css") => parse_gtk_colors_css(&raw),
                _ => None,
            };
            if let Some(mut pal) = parsed {
                let label = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Noctalia".to_string());
                pal.source_label = label;
                pal.source_path = Some(path.clone());
                pal.modified = modified;
                return Some(pal);
            }
        }
        None
    }

    /// Returns true if the active on-disk source path or mtime changed since this palette was loaded.
    pub fn check_hot_reload(&mut self) -> bool {
        let detected = detect_source();
        let changed = match (&self.source_path, &self.modified, detected) {
            (Some(p1), m1, Some((p2, m2))) => p1 != &p2 || *m1 != m2,
            (None, _, Some(_)) => true,
            (Some(_), _, None) => true,
            (None, _, None) => false,
        };
        if changed {
            *self = Self::load_or_default();
            true
        } else {
            false
        }
    }
}

pub fn candidate_paths() -> &'static [PathBuf] {
    static PATHS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    PATHS.get_or_init(|| {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let cfg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"));
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));

        vec![
            cfg.join("noctalia/colors.json"),
            cache.join("noctalia/colors.json"),
            cfg.join("quickshell/noctalia-shell/colors.json"),
            data.join("color-schemes/Noctalia.colors"),
            data.join("color-schemes/noctalia.colors"),
            cfg.join("matugen/colors.json"),
            cfg.join("gtk-4.0/colors.css"),
            cfg.join("gtk-3.0/colors.css"),
        ]
    })
}

pub fn watch_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for p in candidate_paths() {
        if let Some(parent) = p.parent() {
            let pb = parent.to_path_buf();
            if pb.exists() && !dirs.contains(&pb) {
                dirs.push(pb);
            }
        }
    }
    dirs
}

pub fn detect_source() -> Option<(PathBuf, Option<SystemTime>)> {
    for p in candidate_paths() {
        if let Ok(meta) = std::fs::metadata(p) {
            if meta.is_file() {
                return Some((p.clone(), meta.modified().ok()));
            }
        }
    }
    None
}

fn parse_hex_color(raw: &str) -> Option<Rgb> {
    let s = raw.trim().trim_matches('"').trim_start_matches('#');
    if s.len() >= 6 && s.as_bytes()[..6].iter().all(|b| b.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        return Some(Rgb::new(r, g, b));
    }
    None
}

fn parse_color_str(raw: &str) -> Option<Rgb> {
    let s = raw.trim();
    if let Some(rgb) = parse_hex_color(s) {
        return Some(rgb);
    }
    // KDE `R,G,B` format (e.g. "20,20,12")
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() >= 3 {
        let r = parts[0].trim().parse::<u8>().ok()?;
        let g = parts[1].trim().parse::<u8>().ok()?;
        let b = parts[2].trim().parse::<u8>().ok()?;
        return Some(Rgb::new(r, g, b));
    }
    None
}

fn pick_any(map: &HashMap<String, Rgb>, keys: &[&str]) -> Option<Rgb> {
    for k in keys {
        if let Some(&col) = map.get(&k.to_lowercase()) {
            return Some(col);
        }
    }
    None
}

/// Zero-dependency parser for Noctalia / Matugen / M3 `colors.json`.
/// Supports:
/// 1) Flat JSON (`{"mSurface": "#14140C", "mPrimary": "#C7CC79", ...}`)
/// 2) Format 2 (`{"version": 2, "dark": {"surface": "#...", "primary": "#..."}, "light": {...}}`)
/// 3) Nested Matugen (`{"colors": {"primary": {"default": {"hex": "#..."}}}}`)
pub fn parse_noctalia_json(raw: &str) -> Option<NoctaliaPalette> {
    let mut flat: HashMap<String, Rgb> = HashMap::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut section_stack: Vec<String> = Vec::new();
    let mut last_key: Option<String> = None;

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'{' => {
                if let Some(k) = last_key.take() {
                    section_stack.push(k);
                } else {
                    section_stack.push(String::new());
                }
                i += 1;
            }
            b'}' => {
                let _ = section_stack.pop();
                last_key = None;
                i += 1;
            }
            b':' => {
                i += 1;
            }
            b'"' => {
                i += 1;
                let start = i;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        break;
                    }
                    i += 1;
                }
                let token = &raw[start..i.min(raw.len())];
                if i < bytes.len() {
                    i += 1;
                }

                // Look ahead for ':' -> this string is a key; otherwise a string value
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    last_key = Some(token.to_lowercase());
                } else if let Some(key) = last_key.take() {
                    if let Some(col) = parse_hex_color(token) {
                        let in_light_only = section_stack.iter().any(|s| s == "light");
                        // Prefer top-level / dark / default over light-only override when both present
                        if !in_light_only || !flat.contains_key(&key) {
                            flat.insert(key.clone(), col);
                        }
                        // Also handle nested Matugen role -> { default / dark -> { hex: "#..." } }
                        if key == "hex" || key == "color" || key == "value" {
                            for parent in section_stack.iter().rev() {
                                if !parent.is_empty()
                                    && parent != "default"
                                    && parent != "dark"
                                    && parent != "light"
                                    && parent != "colors"
                                {
                                    let is_light_branch = section_stack.iter().any(|s| s == "light");
                                    if !is_light_branch || !flat.contains_key(parent) {
                                        flat.insert(parent.clone(), col);
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            _ => i += 1,
        }
    }

    let bg = pick_any(
        &flat,
        &[
            "mSurface",
            "surface_dim",
            "surface",
            "background",
            "surface_container_lowest",
        ],
    )?;
    let is_light = bg.luminance() > 0.45;
    let accent = pick_any(
        &flat,
        &["mPrimary", "primary", "accent", "mSecondary", "secondary"],
    )
    .unwrap_or_else(|| Rgb::from_hex(0xC7CC79));
    let surface = pick_any(
        &flat,
        &[
            "surface_container",
            "mSurfaceVariant",
            "surface_variant",
            "surface",
        ],
    )
    .unwrap_or_else(|| bg.shift(!is_light, 0.06));
    let surface_raised = pick_any(
        &flat,
        &[
            "surface_container_high",
            "mHover",
            "surface_container_highest",
        ],
    )
    .unwrap_or_else(|| surface.shift(!is_light, 0.06));
    let text_primary = pick_any(&flat, &["mOnSurface", "on_surface", "foreground"])
        .unwrap_or_else(|| {
            if is_light {
                Rgb::from_hex(0x1B1A19)
            } else {
                Rgb::from_hex(0xE5E3D6)
            }
        });
    let text_secondary = pick_any(&flat, &["mOnSurfaceVariant", "on_surface_variant"])
        .unwrap_or_else(|| text_primary.mix(surface, 0.25));
    let text_tertiary = text_secondary.mix(surface, 0.35);
    let outline = pick_any(&flat, &["mOutline", "outline", "outline_variant"])
        .unwrap_or_else(|| text_secondary.mix(surface, 0.65));
    let danger = pick_any(&flat, &["mError", "error"]).unwrap_or_else(|| Rgb::from_hex(0xFFB4AB));
    let success =
        pick_any(&flat, &["mTertiary", "tertiary"]).unwrap_or_else(|| Rgb::from_hex(0xA3D0BF));
    let warn =
        pick_any(&flat, &["mSecondary", "secondary"]).unwrap_or_else(|| Rgb::from_hex(0xE0A030));

    Some(NoctaliaPalette {
        bg,
        bg_deep: bg.shift(false, 0.14),
        surface,
        surface_raised,
        text_primary,
        text_secondary,
        text_tertiary,
        outline,
        accent,
        success,
        warn,
        danger,
        is_light,
        source_label: "Noctalia JSON".to_string(),
        source_path: None,
        modified: None,
    })
}

pub fn parse_kde_colors(raw: &str) -> Option<NoctaliaPalette> {
    let mut section = String::new();
    let mut entries: HashMap<(String, String), Rgb> = HashMap::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].to_lowercase();
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            if let Some(col) = parse_color_str(v) {
                entries.insert((section.clone(), k.trim().to_lowercase()), col);
            }
        }
    }
    let get = |sec: &str, key: &str| entries.get(&(sec.to_lowercase(), key.to_lowercase())).copied();
    let bg = get("colors:view", "backgroundnormal")
        .or_else(|| get("colors:window", "backgroundnormal"))?;
    let is_light = bg.luminance() > 0.45;
    let surface = get("colors:window", "backgroundnormal")
        .or_else(|| get("colors:view", "backgroundalternate"))
        .unwrap_or_else(|| bg.shift(!is_light, 0.06));
    let surface_raised = get("colors:button", "backgroundnormal")
        .unwrap_or_else(|| surface.shift(!is_light, 0.06));
    let accent = get("colors:selection", "backgroundnormal")
        .or_else(|| get("colors:window", "decorationfocus"))
        .unwrap_or_else(|| Rgb::from_hex(0xC7CC79));
    let text_primary = get("colors:view", "foregroundnormal")
        .or_else(|| get("colors:window", "foregroundnormal"))
        .unwrap_or_else(|| if is_light { Rgb::from_hex(0x1B1A19) } else { Rgb::from_hex(0xE5E3D6) });
    let text_secondary = get("colors:view", "foregroundinactive")
        .unwrap_or_else(|| text_primary.mix(surface, 0.25));
    let danger = get("colors:view", "foregroundnegative").unwrap_or_else(|| Rgb::from_hex(0xFFB4AB));
    let success = get("colors:view", "foregroundpositive").unwrap_or_else(|| Rgb::from_hex(0xA3D0BF));
    let warn = get("colors:view", "foregroundvisited").unwrap_or_else(|| Rgb::from_hex(0xE0A030));
    Some(NoctaliaPalette {
        bg,
        bg_deep: bg.shift(false, 0.16),
        surface,
        surface_raised,
        text_primary,
        text_secondary,
        text_tertiary: text_secondary.mix(surface, 0.35),
        outline: text_secondary.mix(surface, 0.72),
        accent,
        success,
        warn,
        danger,
        is_light,
        source_label: "Noctalia KDE".to_string(),
        source_path: None,
        modified: None,
    })
}

pub fn parse_gtk_colors_css(raw: &str) -> Option<NoctaliaPalette> {
    let mut map: HashMap<String, Rgb> = HashMap::new();
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("@define-color ") {
            if let Some((k, v)) = rest.split_once(' ') {
                let val_clean = v.trim().trim_end_matches(';').trim();
                if let Some(col) = parse_color_str(val_clean) {
                    map.insert(k.trim().to_lowercase(), col);
                }
            }
        }
    }
    let bg = pick_any(&map, &["window_bg_color", "view_bg_color", "theme_bg_color"])?;
    let is_light = bg.luminance() > 0.45;
    let surface = pick_any(&map, &["headerbar_bg_color", "card_bg_color", "view_bg_color"])
        .unwrap_or_else(|| bg.shift(!is_light, 0.06));
    let text_primary = pick_any(&map, &["window_fg_color", "view_fg_color", "theme_fg_color"])
        .unwrap_or_else(|| if is_light { Rgb::from_hex(0x1B1A19) } else { Rgb::from_hex(0xE5E3D6) });
    let accent = pick_any(&map, &["accent_bg_color", "accent_color", "theme_selected_bg_color"])
        .unwrap_or_else(|| Rgb::from_hex(0xC7CC79));
    let text_secondary = text_primary.mix(surface, 0.25);
    Some(NoctaliaPalette {
        bg,
        bg_deep: bg.shift(false, 0.14),
        surface,
        surface_raised: surface.shift(!is_light, 0.06),
        text_primary,
        text_secondary,
        text_tertiary: text_secondary.mix(surface, 0.35),
        outline: text_secondary.mix(surface, 0.72),
        accent,
        success: Rgb::from_hex(0xA3D0BF),
        warn: Rgb::from_hex(0xE0A030),
        danger: Rgb::from_hex(0xFFB4AB),
        is_light,
        source_label: "Noctalia GTK".to_string(),
        source_path: None,
        modified: None,
    })
}

pub fn watch_noctalia_files(tx: smithay_client_toolkit::reexports::calloop::channel::Sender<crate::system::AppEvent>) {
    let dirs = watch_dirs();
    if dirs.is_empty() {
        return;
    }
    std::thread::Builder::new()
        .name("NoctaliaWatcher".to_string())
        .spawn(move || {
            let Ok(mut inotify) = inotify::Inotify::init() else {
                return;
            };
            for dir in &dirs {
                let _ = inotify.watches().add(
                    dir,
                    inotify::WatchMask::CLOSE_WRITE
                        | inotify::WatchMask::MOVED_TO
                        | inotify::WatchMask::CREATE,
                );
            }
            let mut buffer = [0u8; 4096];
            loop {
                if let Ok(events) = inotify.read_events_blocking(&mut buffer) {
                    let mut relevant = false;
                    for ev in events {
                        if let Some(name) = ev.name.and_then(|n| n.to_str()) {
                            if name == "colors.json"
                                || name == "Noctalia.colors"
                                || name == "noctalia.colors"
                                || name == "colors.css"
                            {
                                relevant = true;
                            }
                        }
                    }
                    if relevant {
                        let _ = tx.send(crate::system::AppEvent::NoctaliaColorsChanged);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
        })
        .ok();
}

#[allow(dead_code)]
fn _path_exists(p: &Path) -> bool {
    p.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flat_noctalia_and_matugen_json() {
        let flat = r##"{
            "mSurface": "#14140C",
            "mSurfaceVariant": "#202018",
            "mPrimary": "#C7CC79",
            "mOnSurface": "#E5E3D6",
            "mOutline": "#45453A"
        }"##;
        let pal = parse_noctalia_json(flat).unwrap();
        assert_eq!(pal.bg.to_hex(), 0x14140C);
        assert_eq!(pal.accent.to_hex(), 0xC7CC79);
        assert!(!pal.is_light);

        let matugen = r##"{
            "colors": {
                "surface": { "default": { "hex": "#181825" } },
                "primary": { "default": { "hex": "#CBA6F7" } },
                "on_surface": { "default": { "hex": "#CDD6F4" } }
            }
        }"##;
        let pal2 = parse_noctalia_json(matugen).unwrap();
        assert_eq!(pal2.bg.to_hex(), 0x181825);
        assert_eq!(pal2.accent.to_hex(), 0xCBA6F7);
        assert_eq!(pal2.text_primary.to_hex(), 0xCDD6F4);
    }

    #[test]
    fn parses_format_v2_and_kde_colors() {
        let v2 = r##"{
            "version": 2,
            "dark": {
                "surface": "#1D2021",
                "primary": "#A9B665",
                "on_surface": "#EBDBB2"
            },
            "light": {
                "surface": "#FBF1C7",
                "primary": "#6F8342"
            }
        }"##;
        let pal = parse_noctalia_json(v2).unwrap();
        assert_eq!(pal.bg.to_hex(), 0x1D2021);
        assert_eq!(pal.accent.to_hex(), 0xA9B665);

        let kde = "[Colors:View]\nBackgroundNormal=20,20,12\nForegroundNormal=229,227,214\n[Colors:Selection]\nBackgroundNormal=199,204,121\n";
        let pal_kde = parse_kde_colors(kde).unwrap();
        assert_eq!(pal_kde.bg.to_hex(), 0x14140C);
        assert_eq!(pal_kde.accent.to_hex(), 0xC7CC79);
    }
}
