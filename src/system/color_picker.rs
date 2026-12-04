//! Screen Eyedropper Color Picker on Wayland (`hyprpicker` or `slurp`+`grim`)

use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl ScreenColor {
    pub fn hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn rgb_string(&self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    pub fn pick_interactive() -> Option<Self> {
        // 1. Hyprland (`hyprpicker`)
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            if let Ok(out) = Command::new("hyprpicker").args(["-n"]).output() {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if let Some(c) = Self::from_hex(&s) {
                        return Some(c);
                    }
                }
            }
        }

        // 2. Wayland (`slurp -p` + `grim` 1x1 PPM)
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            if let Ok(slurp) = Command::new("slurp").args(["-p"]).output() {
                if slurp.status.success() {
                    let pt = String::from_utf8_lossy(&slurp.stdout).trim().to_string();
                    if !pt.is_empty() {
                        if let Ok(grim) = Command::new("grim")
                            .args(["-g", &pt, "-t", "ppm", "-"])
                            .output()
                        {
                            if grim.status.success() {
                                if let Some(c) = parse_ppm_first_pixel(&grim.stdout) {
                                    return Some(c);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 3. X11 tools (`xcolor`, `grabc`)
        for bin in ["xcolor", "grabc"] {
            if let Ok(out) = Command::new(bin).output() {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if let Some(c) = Self::from_hex(&s) {
                        return Some(c);
                    }
                }
            }
        }

        // 4. Universal pure-Rust X11 root-pixel click sampler fallback (`x11rb`)
        pick_x11_pixel_under_click()
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        let hex = s.trim().trim_start_matches('#');
        if hex.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    pub fn copy_to_clipboard(&self) {
        crate::system::shelf::copy_text_to_clipboard(&self.hex());
    }
}

fn parse_ppm_first_pixel(ppm: &[u8]) -> Option<ScreenColor> {
    // P6 header: "P6\nW H\n255\n" followed by RGB bytes
    let mut newlines = 0;
    let mut idx = 0;
    while idx < ppm.len() && newlines < 3 {
        if ppm[idx] == b'\n' {
            newlines += 1;
        }
        idx += 1;
    }
    if idx + 3 <= ppm.len() {
        Some(ScreenColor {
            r: ppm[idx],
            g: ppm[idx + 1],
            b: ppm[idx + 2],
        })
    } else {
        None
    }
}

fn pick_x11_pixel_under_click() -> Option<ScreenColor> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, EventMask, GrabMode, ImageFormat};
    use x11rb::protocol::Event;

    let (conn, screen_num) = x11rb::rust_connection::RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;
    let reply = conn
        .grab_pointer(
            false,
            root,
            EventMask::BUTTON_PRESS,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            x11rb::NONE,
            x11rb::NONE,
            x11rb::CURRENT_TIME,
        )
        .ok()?
        .reply()
        .ok()?;
    if reply.status != x11rb::protocol::xproto::GrabStatus::SUCCESS {
        return None;
    }
    let _ = conn.flush();
    loop {
        match conn.wait_for_event().ok()? {
            Event::ButtonPress(ev) => {
                let _ = conn.ungrab_pointer(x11rb::CURRENT_TIME);
                let _ = conn.flush();
                if ev.detail == 3 {
                    return None; // right-click cancels
                }
                let img = conn
                    .get_image(
                        ImageFormat::Z_PIXMAP,
                        root,
                        ev.root_x,
                        ev.root_y,
                        1,
                        1,
                        u32::MAX,
                    )
                    .ok()?
                    .reply()
                    .ok()?;
                if img.data.len() >= 3 {
                    return Some(ScreenColor {
                        r: img.data[2],
                        g: img.data[1],
                        b: img.data[0],
                    });
                }
                return None;
            }
            _ => {}
        }
    }
}
