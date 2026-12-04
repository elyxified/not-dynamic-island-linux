//! File Shelf, Screenshot Watcher (inotify), Clipboard & Thumbnail Engine

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use image::imageops::FilterType;
use image::GenericImageView;
use inotify::{Inotify, WatchMask};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::{pictures_dir, AppEvent};

pub fn cleanup_temp_shelf_snippet() {
    let dir = shelf_captures_dir();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if is_temp_shelf_capture(&p) {
                let _ = fs::remove_file(p);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShelfItemKind {
    File(PathBuf),
    Text(String),
}

#[derive(Clone, Debug)]
pub struct ShelfItem {
    pub kind: ShelfItemKind,
    pub name: String,
    pub size_formatted: String,
    pub icon_pixels: Vec<u32>,
    pub icon_width: usize,
    pub icon_height: usize,
}

#[allow(dead_code)]
pub type ShelfFile = ShelfItem;

impl ShelfItem {
    pub fn from_path(path: PathBuf) -> Option<Self> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Unknown".to_string());

        let metadata = fs::metadata(&path).ok();
        let size_bytes = metadata.map(|m| m.len()).unwrap_or(0);
        let size_formatted = format_file_size(size_bytes);

        let (icon_pixels, icon_width, icon_height) = if is_image_file(&path) {
            create_image_thumbnail_from_path(&path, 48, 32)
                .map(|(px, w, h, _, _)| (px, w, h))
                .unwrap_or_else(create_file_icon)
        } else {
            create_file_icon()
        };

        Some(Self {
            kind: ShelfItemKind::File(path),
            name,
            size_formatted,
            icon_pixels,
            icon_width,
            icon_height,
        })
    }

    pub fn from_image_with_thumb(
        path: PathBuf,
        thumb: (Vec<u32>, usize, usize),
        size_bytes: u64,
    ) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Screenshot.png".to_string());

        Self {
            kind: ShelfItemKind::File(path),
            name,
            size_formatted: format_file_size(size_bytes),
            icon_pixels: thumb.0,
            icon_width: thumb.1,
            icon_height: thumb.2,
        }
    }

    pub fn from_text(text: String) -> Self {
        let trimmed = text.trim();
        let first_line = trimmed.lines().next().unwrap_or("Text");
        let name = if first_line.chars().count() > 22 {
            let truncated: String = first_line.chars().take(20).collect();
            format!("{truncated}...")
        } else if first_line.is_empty() {
            "Text snippet".to_string()
        } else {
            first_line.to_string()
        };

        let char_count = trimmed.chars().count();
        let size_formatted = if char_count == 1 {
            "1 char".to_string()
        } else {
            format!("{} chars", char_count)
        };

        let (icon_pixels, icon_width, icon_height) = create_text_icon();

        Self {
            kind: ShelfItemKind::Text(trimmed.to_string()),
            name,
            size_formatted,
            icon_pixels,
            icon_width,
            icon_height,
        }
    }
}

fn create_file_icon() -> (Vec<u32>, usize, usize) {
    let w = 32;
    let h = 32;
    let mut pixels = vec![0u32; w * h];
    let bg = 0xFF1E293B;
    let border = 0xFF38BDF8;
    let fold = 0xFF60A5FA;
    for y in 3..29 {
        for x in 6..26 {
            if x >= 20 && y <= (3 + (x - 20)) {
                continue;
            }
            let edge = x == 6 || x == 25 || y == 3 || y == 28;
            pixels[y * w + x] = if edge { border } else { bg };
        }
    }
    for y in 3..9 {
        for x in 20..26 {
            if (x - 20) >= (y - 3) {
                pixels[y * w + x] = fold;
            }
        }
    }
    (pixels, w, h)
}

fn create_text_icon() -> (Vec<u32>, usize, usize) {
    let w = 32;
    let h = 32;
    let mut pixels = vec![0u32; w * h];
    let doc_bg = 0xFF2A364F;
    let doc_border = 0xFF60A5FA;
    let fold_color = 0xFF38BDF8;
    let line_white = 0xFFE2E8F0;
    let line_dim = 0xFF94A3B8;
    let line_sky = 0xFF38BDF8;

    for y in 3..29 {
        for x in 6..26 {
            if x >= 21 && y <= (3 + (x - 21)) {
                continue;
            }
            let is_edge = x == 6 || x == 25 || y == 3 || y == 28;
            pixels[y * w + x] = if is_edge { doc_border } else { doc_bg };
        }
    }
    for y in 3..8 {
        for x in 21..26 {
            if (x - 21) >= (y - 3) {
                pixels[y * w + x] = fold_color;
            }
        }
    }
    for y in 11..=12 { for x in 10..22 { pixels[y * w + x] = line_white; } }
    for y in 15..=16 { for x in 10..22 { pixels[y * w + x] = line_dim; } }
    for y in 19..=20 { for x in 10..18 { pixels[y * w + x] = line_sky; } }
    for y in 23..=24 { for x in 10..15 { pixels[y * w + x] = line_dim; } }

    (pixels, w, h)
}

fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

#[derive(Clone, Debug, Default)]
pub struct FileShelf {
    pub items: Vec<ShelfItem>,
}

impl FileShelf {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn add(&mut self, item: ShelfItem) {
        self.items.retain(|i| match (&i.kind, &item.kind) {
            (ShelfItemKind::File(p1), ShelfItemKind::File(p2)) => p1 != p2,
            (ShelfItemKind::Text(t1), ShelfItemKind::Text(t2)) => t1 != t2,
            _ => true,
        });
        if self.items.len() >= 5 {
            self.items.remove(0);
        }
        self.items.push(item);
    }

    pub fn upgrade_recent_temp_capture(&mut self, real_item: ShelfItem) -> Option<PathBuf> {
        if self.items.iter().any(|i| i.kind == real_item.kind) {
            return None;
        }
        for slot in self.items.iter_mut().rev() {
            let old_temp = match &slot.kind {
                ShelfItemKind::File(p) if is_temp_shelf_capture(p) => Some(p.clone()),
                _ => None,
            };
            if let Some(temp_path) = old_temp {
                *slot = real_item;
                return Some(temp_path);
            }
        }
        None
    }

    pub fn remove_at(&mut self, index: usize) {
        if index < self.items.len() {
            self.items.remove(index);
        }
    }

    pub fn latest_image_path(&self) -> Option<PathBuf> {
        self.items.iter().rev().find_map(|item| match &item.kind {
            ShelfItemKind::File(path) if is_image_file(path) => Some(path.clone()),
            _ => None,
        })
    }
}

pub fn is_image_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "webp")
}

pub fn create_image_thumbnail_from_bytes(
    bytes: &[u8],
    tw: usize,
    th: usize,
) -> Option<(Vec<u32>, usize, usize, u32, u32)> {
    let img = image::load_from_memory(bytes).ok()?;
    let (orig_w, orig_h) = img.dimensions();
    let resized = img.resize_exact(tw as u32, th as u32, FilterType::Triangle);
    let rgba = resized.to_rgba8();
    let mut pixels = Vec::with_capacity(tw * th);
    for px in rgba.pixels() {
        pixels.push(
            ((px[3] as u32) << 24)
                | ((px[0] as u32) << 16)
                | ((px[1] as u32) << 8)
                | (px[2] as u32),
        );
    }
    Some((pixels, tw, th, orig_w, orig_h))
}

pub fn create_image_thumbnail_from_path(
    path: &Path,
    tw: usize,
    th: usize,
) -> Option<(Vec<u32>, usize, usize, u32, u32)> {
    let bytes = fs::read(path).ok()?;
    create_image_thumbnail_from_bytes(&bytes, tw, th)
}

pub fn shelf_captures_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("not_dynamic_island_shelf");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn is_temp_shelf_capture(path: &Path) -> bool {
    path.parent().map(|p| p == shelf_captures_dir()).unwrap_or(false)
}

fn generate_screenshot_path(dir: &Path) -> PathBuf {
    dir.join(format!("clip_capture_{}.png", epoch_ms()))
}

fn prune_old_shelf_captures(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else { return; };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.sort();
    while files.len() > keep {
        let old = files.remove(0);
        let _ = fs::remove_file(old);
    }
}

fn pipe_to_cmd(bin: &str, args: &[&str], data: &[u8]) -> bool {
    if let Ok(mut child) = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(data);
        }
        return child.wait().map(|s| s.success()).unwrap_or(false);
    }
    false
}

pub fn copy_text_to_clipboard(text: &str) -> bool {
    let bytes = text.as_bytes();
    let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    if is_wayland && pipe_to_cmd("wl-copy", &[], bytes) {
        return true;
    }
    pipe_to_cmd("xclip", &["-selection", "clipboard"], bytes)
        || pipe_to_cmd("xsel", &["--clipboard", "--input"], bytes)
        || pipe_to_cmd("wl-copy", &[], bytes)
}

pub fn copy_file_to_clipboard_uri(path: &Path) -> bool {
    let uri = format!("file://{}\n", path.display());
    let bytes = uri.as_bytes();
    let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    if is_wayland && pipe_to_cmd("wl-copy", &["--type", "text/uri-list"], bytes) {
        return true;
    }
    pipe_to_cmd("xclip", &["-selection", "clipboard", "-t", "text/uri-list"], bytes)
        || pipe_to_cmd("wl-copy", &["--type", "text/uri-list"], bytes)
}

pub fn copy_image_file_to_clipboard(path: &Path) -> bool {
    if let Ok(bytes) = fs::read(path) {
        let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        if is_wayland && pipe_to_cmd("wl-copy", &["--type", "image/png"], &bytes) {
            return true;
        }
        return pipe_to_cmd("xclip", &["-selection", "clipboard", "-t", "image/png"], &bytes)
            || pipe_to_cmd("wl-copy", &["--type", "image/png"], &bytes);
    }
    false
}

pub fn reveal_file_in_manager(path: &Path) {
    let p = path.to_path_buf();
    thread::spawn(move || {
        let uri = format!("file://{}", p.display());
        let ok = Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.FileManager1",
                "--object-path",
                "/org/freedesktop/FileManager1",
                "--method",
                "org.freedesktop.FileManager1.ShowItems",
                &format!("['{}']", uri),
                "",
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            if let Some(parent) = p.parent() {
                let _ = Command::new("xdg-open").arg(parent).spawn();
            }
        }
    });
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct PendingShelfItem {
    pub item: ShelfItem,
    pub upgrade_recent_temp: bool,
    pub dimensions: Option<(u32, u32)>,
}

static LAST_CLIPBOARD_SCREENSHOT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CLIPBOARD_IMAGE_HASH: AtomicU64 = AtomicU64::new(0);

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn handle_clipboard_image_async(tx: Sender<AppEvent>, raw_bytes: Vec<u8>) {
    if raw_bytes.len() < 32 {
        return;
    }

    let now_ms = epoch_ms();
    let hash = fnv1a_64(&raw_bytes);
    let prev_hash = LAST_CLIPBOARD_IMAGE_HASH.load(Ordering::Relaxed);
    let prev_ms = LAST_CLIPBOARD_SCREENSHOT_MS.load(Ordering::Relaxed);
    if hash == prev_hash && now_ms.saturating_sub(prev_ms) < 3000 {
        return;
    }
    LAST_CLIPBOARD_IMAGE_HASH.store(hash, Ordering::Relaxed);
    LAST_CLIPBOARD_SCREENSHOT_MS.store(now_ms, Ordering::Relaxed);

    thread::Builder::new()
        .name("ShelfImageWorker".to_string())
        .spawn(move || {
            let dir = shelf_captures_dir();
            let out_path = generate_screenshot_path(&dir);
            let Some((thumb_pixels, tw, th, orig_w, orig_h)) =
                create_image_thumbnail_from_bytes(&raw_bytes, 48, 32)
            else {
                return;
            };
            if fs::write(&out_path, &raw_bytes).is_err() {
                return;
            }
            prune_old_shelf_captures(&dir, 10);
            let file_len = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
            let item = ShelfItem::from_image_with_thumb(out_path, (thumb_pixels, tw, th), file_len);
            LAST_CLIPBOARD_SCREENSHOT_MS.store(epoch_ms(), Ordering::Relaxed);
            let _ = tx.send(AppEvent::ShelfItemReady(PendingShelfItem {
                item,
                upgrade_recent_temp: false,
                dimensions: Some((orig_w, orig_h)),
            }));
            crate::system::trim_working_set();
        })
        .ok();
}

pub fn enqueue_shelf_image_file(tx: Sender<AppEvent>, path: PathBuf, upgrade_recent_temp: bool) {
    thread::Builder::new()
        .name("ShelfFileThumb".to_string())
        .spawn(move || {
            let Some((px, w, h, orig_w, orig_h)) = create_image_thumbnail_from_path(&path, 48, 32) else {
                return;
            };
            let file_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let item = ShelfItem::from_image_with_thumb(path, (px, w, h), file_len);
            let _ = tx.send(AppEvent::ShelfItemReady(PendingShelfItem {
                item,
                upgrade_recent_temp,
                dimensions: Some((orig_w, orig_h)),
            }));
            crate::system::trim_working_set();
        })
        .ok();
}

pub fn resolve_screenshots_folder() -> Option<PathBuf> {
    let pics = pictures_dir();
    let candidates = [pics.join("Screenshots"), pics.clone()];
    candidates.into_iter().find(|p| p.exists())
}

pub struct ScreenshotWatcher {
    running: Arc<AtomicBool>,
}

impl ScreenshotWatcher {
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
            .name("ScreenshotInotifyWatcher".to_string())
            .spawn(move || {
                let Some(folder) = resolve_screenshots_folder() else {
                    return;
                };
                let Ok(mut inotify) = Inotify::init() else {
                    return;
                };
                if inotify
                    .watches()
                    .add(&folder, WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO)
                    .is_err()
                {
                    return;
                }
                let mut buf = [0u8; 4096];
                while running.load(Ordering::Relaxed) {
                    let Ok(events) = inotify.read_events_blocking(&mut buf) else {
                        break;
                    };
                    for ev in events {
                        if let Some(name) = ev.name {
                            let path = folder.join(name);
                            if is_image_file(&path) && path.exists() {
                                enqueue_shelf_image_file(tx.clone(), path, true);
                            }
                        }
                    }
                }
            })
            .ok();
    }
}

impl Drop for ScreenshotWatcher {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}
