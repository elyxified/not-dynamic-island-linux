pub mod wayland;
pub mod x11;

pub use wayland::{
    WaylandAppEvent, WaylandMonitorInfo, WaylandWindowState, CANVAS_H, CANVAS_W,
};
pub use x11::X11WindowState;

pub enum WindowBackend {
    Wayland(WaylandWindowState),
    X11(X11WindowState),
}

impl WindowBackend {
    pub fn events_take(&mut self) -> Vec<WaylandAppEvent> {
        match self {
            Self::Wayland(w) => std::mem::take(&mut w.events),
            Self::X11(x) => {
                x.poll_events();
                std::mem::take(&mut x.events)
            }
        }
    }

    pub fn last_pointer_pos(&self) -> (f32, f32) {
        match self {
            Self::Wayland(w) => w.last_pointer_pos,
            Self::X11(x) => x.last_pointer_pos,
        }
    }

    pub fn current_monitor_hz(&self) -> u32 {
        match self {
            Self::Wayland(w) => w.current_monitor_hz,
            Self::X11(x) => x.current_monitor_hz,
        }
    }

    pub fn set_keyboard_interactive(&mut self, interactive: bool) {
        match self {
            Self::Wayland(w) => w.set_keyboard_interactive(interactive),
            Self::X11(x) => x.set_keyboard_interactive(interactive),
        }
    }

    pub fn update_input_region(&mut self, rects: &[(i32, i32, i32, i32)]) {
        match self {
            Self::Wayland(w) => w.update_input_region(rects),
            Self::X11(x) => x.update_input_region(rects),
        }
    }

    pub fn present_buffer(&mut self, pixels: &[u32]) {
        match self {
            Self::Wayland(w) => w.present_buffer(pixels),
            Self::X11(x) => x.present_buffer(pixels),
        }
    }

    pub fn request_backdrop_capture(&mut self) {
        match self {
            Self::Wayland(w) => w.request_backdrop_capture(),
            Self::X11(x) => {
                if let Some((pixels, width, height, stride)) = x.capture_root_backdrop() {
                    x.events.push(WaylandAppEvent::BackdropReady {
                        pixels,
                        width,
                        height,
                        stride,
                        y_invert: false,
                        is_bgr: true,
                    });
                }
            }
        }
    }

    pub fn should_exit(&self) -> bool {
        match self {
            Self::Wayland(w) => w.exit,
            Self::X11(x) => x.exit,
        }
    }

    pub fn set_exit(&mut self, exit: bool) {
        match self {
            Self::Wayland(w) => w.exit = exit,
            Self::X11(x) => x.exit = exit,
        }
    }

    pub fn shift_held(&self) -> bool {
        match self {
            Self::Wayland(w) => w.modifiers.shift,
            Self::X11(_) => false,
        }
    }

    pub fn monitor_count(&self) -> usize {
        match self {
            Self::Wayland(w) => w.monitors.len(),
            Self::X11(x) => x.monitors.len(),
        }
    }

    pub fn move_to_monitor_index(&mut self, idx: usize) {
        match self {
            Self::Wayland(w) => {
                if let Some(m) = w.monitors.iter().find(|m| m.index == idx).cloned() {
                    w.move_to_output(&m.output);
                }
            }
            Self::X11(x) => x.move_to_monitor(idx),
        }
    }

    pub fn query_x11_cursor_monitor(&self) -> Option<usize> {
        match self {
            Self::Wayland(_) => None,
            Self::X11(x) => x.query_cursor_monitor(),
        }
    }
}
