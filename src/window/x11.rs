//! Pure-Rust X11 Overlay Window Backend (`x11rb`)
//! Supports i3, bspwm, dwm, awesomewm, openbox, XFCE4, MATE, Cinnamon, KDE X11, GNOME X11, LXQt.
//! Features: 32-bit ARGB TrueColor visual, surgical XShape click-through, RandR multi-monitor,
//! dynamic keyboard focus, chunked `PutImage` presentation, and safe unoccluded root backdrop capture.

use std::os::fd::AsRawFd;

use smithay_client_toolkit::seat::keyboard::{Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{BTN_LEFT, BTN_RIGHT};
use x11rb::connection::Connection;
use x11rb::protocol::randr;
use x11rb::protocol::shape::{self, SK, SO};
use x11rb::protocol::xproto::{
    self, AtomEnum, ClipOrdering, Colormap, ConnectionExt as _, CreateWindowAux, EventMask,
    Gcontext, ImageFormat, InputFocus, PropMode, Rectangle as XRect, VisualClass, Window,
    WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{WaylandAppEvent, CANVAS_H, CANVAS_W};

#[derive(Clone, Debug)]
pub struct X11MonitorInfo {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub refresh_hz: u32,
}

pub struct X11WindowState {
    pub conn: RustConnection,
    pub root: Window,
    pub window: Window,
    pub gc: Gcontext,
    pub depth: u8,
    pub _colormap: Colormap,
    pub has_shape: bool,
    pub has_randr: bool,

    pub configured: bool,
    pub exit: bool,
    pub last_pointer_pos: (f32, f32),
    pub keyboard_interactive: bool,
    pub last_input_rects: Vec<(i32, i32, i32, i32)>,

    pub monitors: Vec<X11MonitorInfo>,
    pub current_monitor_idx: usize,
    pub current_monitor_hz: u32,
    pub current_monitor_w: i32,
    pub window_x: i32,
    pub window_y: i32,

    // Keycode -> keysyms lookup table
    min_keycode: u8,
    keysyms_per_keycode: usize,
    keysyms: Vec<u32>,
    last_modifiers: Modifiers,

    pub events: Vec<WaylandAppEvent>,
}

impl X11WindowState {
    pub fn new() -> Result<Self, String> {
        let (conn, screen_num) =
            RustConnection::connect(None).map_err(|e| format!("X11 connect failed: {e}"))?;
        let setup = conn.setup();
        let screen = setup
            .roots
            .get(screen_num)
            .ok_or_else(|| "No X11 screen found".to_string())?;
        let root = screen.root;

        // Prefer 32-bit ARGB TrueColor visual for translucent liquid glass
        let (depth, visual) = find_argb_visual(screen).unwrap_or((screen.root_depth, screen.root_visual));

        let colormap = conn
            .generate_id()
            .map_err(|e| format!("X11 id gen failed: {e}"))?;
        conn.create_colormap(xproto::ColormapAlloc::NONE, colormap, root, visual)
            .map_err(|e| format!("X11 create_colormap failed: {e}"))?
            .check()
            .map_err(|e| format!("X11 colormap error: {e}"))?;

        let monitors = query_randr_monitors(&conn, root, screen.width_in_pixels as i32, screen.height_in_pixels as i32);
        let first_mon = monitors.first().cloned().unwrap_or(X11MonitorInfo {
            index: 1,
            name: "Screen 1".to_string(),
            x: 0,
            y: 0,
            width: screen.width_in_pixels as i32,
            height: screen.height_in_pixels as i32,
            refresh_hz: 60,
        });

        let win_x = first_mon.x + ((first_mon.width - CANVAS_W as i32) / 2).max(0);
        let win_y = first_mon.y;

        let window = conn
            .generate_id()
            .map_err(|e| format!("X11 id gen failed: {e}"))?;

        let ev_mask = EventMask::EXPOSURE
            | EventMask::POINTER_MOTION
            | EventMask::ENTER_WINDOW
            | EventMask::LEAVE_WINDOW
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::KEY_PRESS
            | EventMask::STRUCTURE_NOTIFY;

        let aux = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .colormap(colormap)
            .override_redirect(1)
            .event_mask(ev_mask);

        conn.create_window(
            depth,
            window,
            root,
            win_x as i16,
            win_y as i16,
            CANVAS_W as u16,
            CANVAS_H as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &aux,
        )
        .map_err(|e| format!("X11 create_window failed: {e}"))?
        .check()
        .map_err(|e| format!("X11 window error: {e}"))?;

        // Set EWMH dock / overlay properties for WMs
        if let Ok(atom_type) = intern_atom(&conn, "_NET_WM_WINDOW_TYPE") {
            if let Ok(atom_dock) = intern_atom(&conn, "_NET_WM_WINDOW_TYPE_DOCK") {
                let _ = conn.change_property32(PropMode::REPLACE, window, atom_type, AtomEnum::ATOM, &[atom_dock]);
            }
        }
        if let Ok(atom_state) = intern_atom(&conn, "_NET_WM_STATE") {
            let mut states = Vec::new();
            for name in [
                "_NET_WM_STATE_ABOVE",
                "_NET_WM_STATE_STICKY",
                "_NET_WM_STATE_SKIP_TASKBAR",
                "_NET_WM_STATE_SKIP_PAGER",
            ] {
                if let Ok(a) = intern_atom(&conn, name) {
                    states.push(a);
                }
            }
            if !states.is_empty() {
                let _ = conn.change_property32(PropMode::REPLACE, window, atom_state, AtomEnum::ATOM, &states);
            }
        }
        let _ = conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"NotDynamicIsland",
        );
        let _ = conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"not-dynamic-island\0NotDynamicIsland\0",
        );

        let gc = conn
            .generate_id()
            .map_err(|e| format!("X11 gc id failed: {e}"))?;
        conn.create_gc(gc, window, &Default::default())
            .map_err(|e| format!("X11 create_gc failed: {e}"))?;

        let has_shape = shape::query_version(&conn)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();
        let has_randr = randr::query_version(&conn, 1, 5)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();

        // Cache keymap
        let min_keycode = setup.min_keycode;
        let max_keycode = setup.max_keycode;
        let count = max_keycode.saturating_sub(min_keycode).saturating_add(1);
        let (keysyms_per_keycode, keysyms) = conn
            .get_keyboard_mapping(min_keycode, count)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| (r.keysyms_per_keycode as usize, r.keysyms))
            .unwrap_or((0, Vec::new()));

        let _ = conn.map_window(window);
        let _ = conn.flush();

        let st = Self {
            conn,
            root,
            window,
            gc,
            depth,
            _colormap: colormap,
            has_shape,
            has_randr,
            configured: true,
            exit: false,
            last_pointer_pos: (0.0, 0.0),
            keyboard_interactive: false,
            last_input_rects: Vec::new(),
            monitors: if monitors.is_empty() { vec![first_mon.clone()] } else { monitors },
            current_monitor_idx: first_mon.index,
            current_monitor_hz: first_mon.refresh_hz,
            current_monitor_w: first_mon.width,
            window_x: win_x,
            window_y: win_y,
            min_keycode,
            keysyms_per_keycode,
            keysyms,
            last_modifiers: Modifiers::default(),
            events: vec![
                WaylandAppEvent::OutputsChanged,
                WaylandAppEvent::Configured {
                    width: CANVAS_W as u32,
                    height: CANVAS_H as u32,
                },
            ],
        };
        let _ = st.conn.flush();
        Ok(st)
    }

    pub fn raw_fd(&self) -> std::os::fd::RawFd {
        self.conn.stream().as_raw_fd()
    }

    pub fn set_keyboard_interactive(&mut self, interactive: bool) {
        if self.keyboard_interactive != interactive {
            self.keyboard_interactive = interactive;
            if interactive {
                let _ = self.conn.set_input_focus(
                    InputFocus::POINTER_ROOT,
                    self.window,
                    x11rb::CURRENT_TIME,
                );
            } else {
                let _ = self.conn.set_input_focus(
                    InputFocus::POINTER_ROOT,
                    x11rb::CURRENT_TIME,
                    x11rb::CURRENT_TIME,
                );
            }
            let _ = self.conn.flush();
        }
    }

    pub fn update_input_region(&mut self, rects: &[(i32, i32, i32, i32)]) {
        if !self.has_shape || self.last_input_rects == rects {
            return;
        }
        self.last_input_rects.clear();
        self.last_input_rects.extend_from_slice(rects);

        let xrects: Vec<XRect> = rects
            .iter()
            .filter(|&&(.., w, h)| w > 0 && h > 0)
            .map(|&(x, y, w, h)| XRect {
                x: x.clamp(0, CANVAS_W as i32) as i16,
                y: y.clamp(0, CANVAS_H as i32) as i16,
                width: w.clamp(1, CANVAS_W as i32) as u16,
                height: h.clamp(1, CANVAS_H as i32) as u16,
            })
            .collect();

        let _ = shape::rectangles(
            &self.conn,
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            self.window,
            0,
            0,
            &xrects,
        );
        let _ = self.conn.flush();
    }

    pub fn move_to_monitor(&mut self, monitor_idx: usize) {
        if self.current_monitor_idx == monitor_idx {
            return;
        }
        if let Some(mon) = self.monitors.iter().find(|m| m.index == monitor_idx).cloned() {
            self.current_monitor_idx = mon.index;
            self.current_monitor_hz = mon.refresh_hz;
            self.current_monitor_w = mon.width;
            self.window_x = mon.x + ((mon.width - CANVAS_W as i32) / 2).max(0);
            self.window_y = mon.y;
            let cfg = xproto::ConfigureWindowAux::new()
                .x(self.window_x)
                .y(self.window_y);
            let _ = self.conn.configure_window(self.window, &cfg);
            let _ = self.conn.flush();
        }
    }

    pub fn query_cursor_monitor(&self) -> Option<usize> {
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        let cx = reply.root_x as i32;
        let cy = reply.root_y as i32;
        self.monitors
            .iter()
            .find(|m| cx >= m.x && cx < m.x + m.width && cy >= m.y && cy < m.y + m.height)
            .map(|m| m.index)
    }

    pub fn capture_root_backdrop(&self) -> Option<(Vec<u8>, usize, usize, usize)> {
        let cap_h = 240u16;
        let reply = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                self.window_x as i16,
                self.window_y as i16,
                CANVAS_W as u16,
                cap_h,
                u32::MAX,
            )
            .ok()?
            .reply()
            .ok()?;
        if reply.data.len() >= CANVAS_W * (cap_h as usize) * 4 {
            Some((reply.data, CANVAS_W, cap_h as usize, CANVAS_W * 4))
        } else {
            None
        }
    }

    pub fn present_buffer(&mut self, pixels: &[u32]) {
        if !self.configured || pixels.len() != CANVAS_W * CANVAS_H {
            return;
        }
        // Upload in 32-row chunks so it safely fits below even unextended X11 request size limits
        let rows_per_chunk = 32usize;
        let byte_slice = unsafe {
            std::slice::from_raw_parts(pixels.as_ptr() as *const u8, CANVAS_W * CANVAS_H * 4)
        };
        let mut y = 0usize;
        while y < CANVAS_H {
            let chunk_h = (CANVAS_H - y).min(rows_per_chunk);
            let start = y * CANVAS_W * 4;
            let end = (y + chunk_h) * CANVAS_W * 4;
            let _ = self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                CANVAS_W as u16,
                chunk_h as u16,
                0,
                y as i16,
                0,
                self.depth,
                &byte_slice[start..end],
            );
            y += chunk_h;
        }
        let _ = self.conn.flush();
    }

    pub fn poll_events(&mut self) {
        while let Ok(Some(ev)) = self.conn.poll_for_event() {
            match ev {
                Event::MotionNotify(e) => {
                    let x = e.event_x as f32;
                    let y = e.event_y as f32;
                    self.last_pointer_pos = (x, y);
                    self.events.push(WaylandAppEvent::PointerMotion { x, y });
                }
                Event::EnterNotify(e) => {
                    let x = e.event_x as f32;
                    let y = e.event_y as f32;
                    self.last_pointer_pos = (x, y);
                    self.events.push(WaylandAppEvent::PointerEnter { x, y });
                }
                Event::LeaveNotify(_) => {
                    self.events.push(WaylandAppEvent::PointerLeave);
                }
                Event::ButtonPress(e) => {
                    let x = e.event_x as f32;
                    let y = e.event_y as f32;
                    self.last_pointer_pos = (x, y);
                    match e.detail {
                        1 => self.events.push(WaylandAppEvent::PointerButton {
                            button: BTN_LEFT,
                            pressed: true,
                            x,
                            y,
                        }),
                        3 => self.events.push(WaylandAppEvent::PointerButton {
                            button: BTN_RIGHT,
                            pressed: true,
                            x,
                            y,
                        }),
                        4 => self.events.push(WaylandAppEvent::PointerWheel {
                            vertical: 120.0,
                            horizontal: 0.0,
                            x,
                            y,
                        }),
                        5 => self.events.push(WaylandAppEvent::PointerWheel {
                            vertical: -120.0,
                            horizontal: 0.0,
                            x,
                            y,
                        }),
                        6 => self.events.push(WaylandAppEvent::PointerWheel {
                            vertical: 0.0,
                            horizontal: -120.0,
                            x,
                            y,
                        }),
                        7 => self.events.push(WaylandAppEvent::PointerWheel {
                            vertical: 0.0,
                            horizontal: 120.0,
                            x,
                            y,
                        }),
                        _ => {}
                    }
                }
                Event::ButtonRelease(e) => {
                    let x = e.event_x as f32;
                    let y = e.event_y as f32;
                    self.last_pointer_pos = (x, y);
                    match e.detail {
                        1 => self.events.push(WaylandAppEvent::PointerButton {
                            button: BTN_LEFT,
                            pressed: false,
                            x,
                            y,
                        }),
                        3 => self.events.push(WaylandAppEvent::PointerButton {
                            button: BTN_RIGHT,
                            pressed: false,
                            x,
                            y,
                        }),
                        _ => {}
                    }
                }
                Event::KeyPress(e) => {
                    let st = e.state.bits();
                    let mods = Modifiers {
                        shift: (st & 1) != 0,
                        caps_lock: (st & 2) != 0,
                        ctrl: (st & 4) != 0,
                        alt: (st & 8) != 0,
                        logo: (st & 64) != 0,
                        num_lock: (st & 16) != 0,
                    };
                    if mods.caps_lock != self.last_modifiers.caps_lock {
                        self.last_modifiers = mods;
                        self.events.push(WaylandAppEvent::ModifiersChanged(mods));
                    }
                    let (keysym, utf8) = self.translate_keycode(e.detail, mods.shift, mods.caps_lock);
                    self.events.push(WaylandAppEvent::KeyPress {
                        keysym,
                        utf8,
                        modifiers: mods,
                    });
                }
                Event::DestroyNotify(_) => {
                    self.exit = true;
                    self.events.push(WaylandAppEvent::Closed);
                }
                Event::Expose(_) => {
                    self.events.push(WaylandAppEvent::Configured {
                        width: CANVAS_W as u32,
                        height: CANVAS_H as u32,
                    });
                }
                Event::RandrScreenChangeNotify(_) if self.has_randr => {
                    let mon_list = query_randr_monitors(
                        &self.conn,
                        self.root,
                        self.current_monitor_w,
                        1080,
                    );
                    if !mon_list.is_empty() {
                        self.monitors = mon_list;
                        self.events.push(WaylandAppEvent::OutputsChanged);
                    }
                }
                _ => {}
            }
        }
    }

    fn translate_keycode(&self, keycode: u8, shift: bool, caps: bool) -> (Keysym, Option<String>) {
        if self.keysyms_per_keycode == 0 || keycode < self.min_keycode {
            return (Keysym::new(0), None);
        }
        let idx = (keycode - self.min_keycode) as usize * self.keysyms_per_keycode;
        if idx >= self.keysyms.len() {
            return (Keysym::new(0), None);
        }
        let base = self.keysyms[idx];
        let shifted = if self.keysyms_per_keycode > 1 {
            let s = self.keysyms[idx + 1];
            if s != 0 { s } else { base }
        } else {
            base
        };
        let mut sym = if shift { shifted } else { base };
        if caps && !shift && sym >= b'a' as u32 && sym <= b'z' as u32 {
            sym -= 32;
        }
        let utf8 = if (0x20..=0x7E).contains(&sym) {
            Some(char::from(sym as u8).to_string())
        } else {
            None
        };
        (Keysym::new(sym), utf8)
    }
}

fn find_argb_visual(screen: &xproto::Screen) -> Option<(u8, xproto::Visualid)> {
    for depth_info in &screen.allowed_depths {
        if depth_info.depth == 32 {
            for vis in &depth_info.visuals {
                if vis.class == VisualClass::TRUE_COLOR {
                    return Some((32, vis.visual_id));
                }
            }
        }
    }
    None
}

fn intern_atom(conn: &RustConnection, name: &str) -> Result<u32, String> {
    conn.intern_atom(false, name.as_bytes())
        .map_err(|e| format!("{e}"))?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| format!("{e}"))
}

fn query_randr_monitors(
    conn: &RustConnection,
    root: Window,
    fallback_w: i32,
    fallback_h: i32,
) -> Vec<X11MonitorInfo> {
    let mut out = Vec::new();
    let Ok(res) = randr::get_screen_resources_current(conn, root)
        .ok()
        .and_then(|c| c.reply().ok())
        .ok_or(())
    else {
        out.push(X11MonitorInfo {
            index: 1,
            name: "Screen 1".to_string(),
            x: 0,
            y: 0,
            width: fallback_w.max(800),
            height: fallback_h.max(600),
            refresh_hz: 60,
        });
        return out;
    };

    for output_id in &res.outputs {
        let Ok(info) = randr::get_output_info(conn, *output_id, res.config_timestamp)
            .ok()
            .and_then(|c| c.reply().ok())
            .ok_or(())
        else {
            continue;
        };
        if info.crtc == 0 || info.connection != randr::Connection::CONNECTED {
            continue;
        }
        let Ok(crtc) = randr::get_crtc_info(conn, info.crtc, res.config_timestamp)
            .ok()
            .and_then(|c| c.reply().ok())
            .ok_or(())
        else {
            continue;
        };
        if crtc.width == 0 || crtc.height == 0 {
            continue;
        }
        let hz = res
            .modes
            .iter()
            .find(|m| m.id == crtc.mode)
            .and_then(|m| {
                let total = (m.htotal as u64) * (m.vtotal as u64);
                if total > 0 && m.dot_clock > 0 {
                    Some(((m.dot_clock as f64) / (total as f64)).round() as u32)
                } else {
                    None
                }
            })
            .unwrap_or(60)
            .max(30);
        let name = String::from_utf8_lossy(&info.name).to_string();
        let idx = out.len() + 1;
        out.push(X11MonitorInfo {
            index: idx,
            name: if name.is_empty() { format!("Display {idx}") } else { name },
            x: crtc.x as i32,
            y: crtc.y as i32,
            width: crtc.width as i32,
            height: crtc.height as i32,
            refresh_hz: hz,
        });
    }

    if out.is_empty() {
        out.push(X11MonitorInfo {
            index: 1,
            name: "Screen 1".to_string(),
            x: 0,
            y: 0,
            width: fallback_w.max(800),
            height: fallback_h.max(600),
            refresh_hz: 60,
        });
    }
    out
}
