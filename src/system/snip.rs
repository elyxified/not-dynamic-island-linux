//! Linux Wayland Screen Snip (`slurp` + `grim` -> `wl-copy`) & Markup Opener

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use crate::system::pictures_dir;

pub fn trigger_screen_snip() {
    thread::spawn(|| {
        let ss_dir = pictures_dir().join("Screenshots");
        let _ = std::fs::create_dir_all(&ss_dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let file_path = ss_dir.join(format!("Screenshot_{}.png", ts));

        // 1. wlroots / Hyprland / Sway / Niri (`slurp` + `grim`)
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            if let Ok(slurp_out) = Command::new("slurp").output() {
                if slurp_out.status.success() {
                    let geom = String::from_utf8_lossy(&slurp_out.stdout).trim().to_string();
                    if !geom.is_empty() {
                        if let Ok(grim_out) = Command::new("grim").args(["-g", &geom, "-"]).output() {
                            if grim_out.status.success() && !grim_out.stdout.is_empty() {
                                let _ = std::fs::write(&file_path, &grim_out.stdout);
                                crate::system::shelf::copy_image_file_to_clipboard(&file_path);
                                return;
                            }
                        }
                    }
                }
            }
        }

        // 2. Universal DE / X11 tools (KDE Spectacle, GNOME Screenshot, XFCE, maim, scrot, ImageMagick)
        let fp_str = file_path.to_string_lossy().to_string();
        let candidates: &[(&str, &[&str])] = &[
            ("spectacle", &["-b", "-r", "-n", "-o", &fp_str]),
            ("gnome-screenshot", &["-a", "-f", &fp_str]),
            ("xfce4-screenshooter", &["-r", "-s", &fp_str]),
            ("maim", &["-s", &fp_str]),
            ("scrot", &["-s", &fp_str]),
            ("import", &[&fp_str]),
        ];
        for (bin, args) in candidates {
            if let Ok(status) = Command::new(bin).args(*args).status() {
                if status.success() && file_path.exists() {
                    crate::system::shelf::copy_image_file_to_clipboard(&file_path);
                    return;
                }
            }
        }
    });
}

pub fn resolve_latest_screenshot_path(shelf_hint: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = shelf_hint {
        if p.exists() {
            return Some(p);
        }
    }
    let dir = crate::system::shelf::resolve_screenshots_folder()?;
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if crate::system::shelf::is_image_file(&p) {
            if let Ok(meta) = entry.metadata() {
                if let Ok(mod_t) = meta.modified() {
                    if best.as_ref().map(|(t, _)| mod_t > *t).unwrap_or(true) {
                        best = Some((mod_t, p));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

pub fn open_image_in_snipping_tool_markup(path: &Path) -> bool {
    for tool in ["satty", "swappy"] {
        let arg = if tool == "satty" { "--filename" } else { "-f" };
        if Command::new(tool).args([arg]).arg(path).spawn().is_ok() {
            return true;
        }
    }
    Command::new("xdg-open").arg(path).spawn().is_ok()
}

pub fn open_latest_screenshot_markup_async(shelf_hint: Option<PathBuf>) {
    thread::spawn(move || {
        if let Some(path) = resolve_latest_screenshot_path(shelf_hint) {
            let _ = open_image_in_snipping_tool_markup(&path);
        }
    });
}
