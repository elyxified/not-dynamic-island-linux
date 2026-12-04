//! Wayland Layer-Shell Window, Surgical Input Passthrough, Screencopy Backdrop,
//! Drag-and-Drop, Keyboard/Pointer Input, and Data-Control Clipboard Listener.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::Mutex;

use rustix::pipe::pipe;
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    data_device_manager::{
        data_device::{DataDevice, DataDeviceHandler},
        data_offer::{DataOfferHandler, DragOffer},
        data_source::DataSourceHandler,
        DataDeviceManagerState, WritePipe,
    },
    delegate_compositor, delegate_data_device, delegate_keyboard, delegate_layer, delegate_output,
    delegate_pointer, delegate_registry, delegate_seat, delegate_shm, delegate_xdg_shell,
    delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler, BTN_LEFT, BTN_RIGHT},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        xdg::{
            window::{Window as XdgWindow, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{
        slot::{Buffer, SlotPool},
        Shm, ShmHandler,
    },
};
use wayland_client::{
    event_created_child,
    globals::GlobalList,
    protocol::{
        wl_data_device::WlDataDevice,
        wl_data_device_manager::DndAction,
        wl_data_source::WlDataSource,
        wl_keyboard::WlKeyboard,
        wl_output::{self, WlOutput},
        wl_pointer::WlPointer,
        wl_seat::WlSeat,
        wl_shm, wl_surface,
    },
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols_wlr::{
    data_control::v1::client::{
        zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
        zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
        zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    },
    screencopy::v1::client::{
        zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
        zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    },
};

pub const CANVAS_W: usize = 820;
pub const CANVAS_H: usize = 340;

#[derive(Clone, Debug)]
pub struct WaylandMonitorInfo {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub refresh_hz: u32,
    pub output: WlOutput,
}

#[derive(Clone, Debug)]
pub enum WaylandAppEvent {
    Configured { #[allow(dead_code)] width: u32, #[allow(dead_code)] height: u32 },
    Closed,
    PointerEnter { x: f32, y: f32 },
    PointerLeave,
    PointerMotion { x: f32, y: f32 },
    PointerButton { button: u32, pressed: bool, x: f32, y: f32 },
    PointerWheel { vertical: f32, horizontal: f32, x: f32, y: f32 },
    KeyPress { keysym: Keysym, utf8: Option<String>, modifiers: Modifiers },
    ModifiersChanged(Modifiers),
    DndEnter,
    DndLeave,
    DndDroppedFiles(Vec<PathBuf>),
    DndDroppedText(String),
    BackdropReady {
        pixels: Vec<u8>,
        width: usize,
        height: usize,
        stride: usize,
        y_invert: bool,
        is_bgr: bool,
    },
    ClipboardText(String),
    ClipboardFiles(Vec<PathBuf>),
    ClipboardImage(Vec<u8>),
    OutputsChanged,
}

#[derive(Clone, Debug)]
pub enum ClipboardAsyncEvent {
    Text(String),
    Files(Vec<PathBuf>),
    Image(Vec<u8>),
}

#[derive(Default)]
pub struct DataControlOfferData {
    mime_types: Mutex<Vec<String>>,
}

struct PendingScreencopy {
    frame: ZwlrScreencopyFrameV1,
    format: Option<wl_shm::Format>,
    width: u32,
    height: u32,
    stride: u32,
    y_invert: bool,
    buffer: Option<Buffer>,
    copy_sent: bool,
}

pub enum WaylandSurfaceMode {
    Layer {
        layer_shell: LayerShell,
        layer: LayerSurface,
    },
    Xdg {
        _xdg_shell: XdgShell,
        _window: XdgWindow,
    },
}

pub struct WaylandWindowState {
    pub registry_state: RegistryState,
    pub seat_state: SeatState,
    pub output_state: OutputState,
    pub compositor: CompositorState,
    pub surface_mode: WaylandSurfaceMode,
    pub shm: Shm,
    pub data_device_manager: DataDeviceManagerState,
    pub qh: QueueHandle<Self>,

    pub wl_surface: wl_surface::WlSurface,
    pub pool: SlotPool,
    pub configured: bool,
    pub exit: bool,

    pub pointer: Option<WlPointer>,
    pub keyboard: Option<WlKeyboard>,
    pub data_device: Option<DataDevice>,
    pub active_dnd_offer: Option<DragOffer>,

    pub modifiers: Modifiers,
    pub last_pointer_pos: (f32, f32),
    pub keyboard_interactive: bool,
    pub last_input_rects: Vec<(i32, i32, i32, i32)>,

    // Outputs & multi-monitor state
    pub monitors: Vec<WaylandMonitorInfo>,
    pub current_output: Option<WlOutput>,
    pub current_monitor_hz: u32,
    pub current_monitor_w: i32,

    // Screencopy backdrop capture
    pub screencopy_mgr: Option<ZwlrScreencopyManagerV1>,
    pub screencopy_pool: Option<SlotPool>,
    pending_screencopy: Option<PendingScreencopy>,

    // Event-driven clipboard listener via wlr-data-control
    pub data_control_mgr: Option<ZwlrDataControlManagerV1>,
    pub data_control_dev: Option<ZwlrDataControlDeviceV1>,
    pub clipboard_sender: Option<Sender<ClipboardAsyncEvent>>,

    pub events: Vec<WaylandAppEvent>,
}

impl WaylandWindowState {
    pub fn new(
        globals: &GlobalList,
        qh: QueueHandle<Self>,
        clipboard_sender: Sender<ClipboardAsyncEvent>,
    ) -> Result<Self, String> {
        let compositor = CompositorState::bind(globals, &qh)
            .map_err(|e| format!("wl_compositor unavailable: {e}"))?;
        let shm = Shm::bind(globals, &qh)
            .map_err(|e| format!("wl_shm unavailable: {e}"))?;
        let data_device_manager = DataDeviceManagerState::bind(globals, &qh)
            .map_err(|e| format!("wl_data_device_manager unavailable: {e}"))?;

        let screencopy_mgr = globals.bind::<ZwlrScreencopyManagerV1, _, _>(&qh, 1..=3, ()).ok();
        let data_control_mgr = globals.bind::<ZwlrDataControlManagerV1, _, _>(&qh, 1..=2, ()).ok();

        let surface = compositor.create_surface(&qh);
        let (surface_mode, wl_surface) = if let Ok(layer_shell) = LayerShell::bind(globals, &qh) {
            let layer = layer_shell.create_layer_surface(
                &qh,
                surface,
                Layer::Overlay,
                Some("not-dynamic-island"),
                None,
            );
            layer.set_anchor(Anchor::TOP);
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_size(CANVAS_W as u32, CANVAS_H as u32);
            layer.commit();
            let wl = layer.wl_surface().clone();
            (WaylandSurfaceMode::Layer { layer_shell, layer }, wl)
        } else {
            // Fallback for GNOME Mutter / Weston / non-wlr compositors
            let xdg_shell = XdgShell::bind(globals, &qh)
                .map_err(|e| format!("Neither zwlr_layer_shell_v1 nor xdg_wm_base available: {e}"))?;
            let window = xdg_shell.create_window(surface, WindowDecorations::None, &qh);
            window.set_title("NotDynamicIsland");
            window.set_app_id("not-dynamic-island");
            window.set_min_size(Some((CANVAS_W as u32, CANVAS_H as u32)));
            window.set_max_size(Some((CANVAS_W as u32, CANVAS_H as u32)));
            window.commit();
            let wl = window.wl_surface().clone();
            (WaylandSurfaceMode::Xdg { _xdg_shell: xdg_shell, _window: window }, wl)
        };

        // Triple-buffered ARGB8888 SlotPool
        let pool = SlotPool::new(CANVAS_W * CANVAS_H * 4 * 3, &shm)
            .map_err(|e| format!("Failed to create wl_shm SlotPool: {e}"))?;

        let screencopy_pool = SlotPool::new(CANVAS_W * 240 * 4 * 2, &shm).ok();

        Ok(Self {
            registry_state: RegistryState::new(globals),
            seat_state: SeatState::new(globals, &qh),
            output_state: OutputState::new(globals, &qh),
            compositor,
            surface_mode,
            shm,
            data_device_manager,
            qh,
            wl_surface,
            pool,
            configured: false,
            exit: false,
            pointer: None,
            keyboard: None,
            data_device: None,
            active_dnd_offer: None,
            modifiers: Modifiers::default(),
            last_pointer_pos: (0.0, 0.0),
            keyboard_interactive: false,
            last_input_rects: Vec::new(),
            monitors: Vec::new(),
            current_output: None,
            current_monitor_hz: 60,
            current_monitor_w: 1920,
            screencopy_mgr,
            screencopy_pool,
            pending_screencopy: None,
            data_control_mgr,
            data_control_dev: None,
            clipboard_sender: Some(clipboard_sender),
            events: Vec::new(),
        })
    }

    pub fn refresh_monitors(&mut self) {
        self.monitors.clear();
        for (idx, output) in self.output_state.outputs().enumerate() {
            if let Some(info) = self.output_state.info(&output) {
                let (w, h, hz) = info
                    .modes
                    .iter()
                    .find(|m| m.current)
                    .or_else(|| info.modes.first())
                    .map(|m| {
                        let hz = if m.refresh_rate > 0 {
                            ((m.refresh_rate as f32) / 1000.0).round() as u32
                        } else {
                            60
                        };
                        (m.dimensions.0, m.dimensions.1, hz.max(30))
                    })
                    .unwrap_or((1920, 1080, 60));

                let logical_w = info.logical_size.map(|s| s.0).unwrap_or(w);
                let logical_h = info.logical_size.map(|s| s.1).unwrap_or(h);
                let (lx, ly) = info.logical_position.unwrap_or(info.location);
                let name = info
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("Monitor {}", idx + 1));

                self.monitors.push(WaylandMonitorInfo {
                    index: idx + 1,
                    name,
                    x: lx,
                    y: ly,
                    width: logical_w,
                    height: logical_h,
                    refresh_hz: hz,
                    output: output.clone(),
                });
            }
        }

        if let Some(cur) = &self.current_output {
            if let Some(mon) = self.monitors.iter().find(|m| &m.output == cur) {
                self.current_monitor_hz = mon.refresh_hz;
                self.current_monitor_w = mon.width;
            }
        } else if let Some(first) = self.monitors.first() {
            self.current_output = Some(first.output.clone());
            self.current_monitor_hz = first.refresh_hz;
            self.current_monitor_w = first.width;
        }
        self.events.push(WaylandAppEvent::OutputsChanged);
    }

    /// Switches the layer surface to a specific Wayland output (recreates layer surface cleanly).
    pub fn move_to_output(&mut self, output: &WlOutput) {
        if self.current_output.as_ref() == Some(output) {
            return;
        }
        self.current_output = Some(output.clone());
        if let Some(mon) = self.monitors.iter().find(|m| &m.output == output) {
            self.current_monitor_hz = mon.refresh_hz;
            self.current_monitor_w = mon.width;
        }

        let WaylandSurfaceMode::Layer { layer_shell, layer } = &mut self.surface_mode else {
            return;
        };

        let surface = self.compositor.create_surface(&self.qh);
        let new_layer = layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some("not-dynamic-island"),
            Some(output),
        );
        new_layer.set_anchor(Anchor::TOP);
        new_layer.set_exclusive_zone(-1);
        new_layer.set_keyboard_interactivity(if self.keyboard_interactive {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        });
        new_layer.set_size(CANVAS_W as u32, CANVAS_H as u32);
        new_layer.commit();

        self.wl_surface = new_layer.wl_surface().clone();
        *layer = new_layer;
        self.configured = false;
        self.last_input_rects.clear();
        self.pending_screencopy = None;
    }

    pub fn set_keyboard_interactive(&mut self, interactive: bool) {
        if self.keyboard_interactive != interactive {
            self.keyboard_interactive = interactive;
            if let WaylandSurfaceMode::Layer { layer, .. } = &self.surface_mode {
                layer.set_keyboard_interactivity(if interactive {
                    KeyboardInteractivity::OnDemand
                } else {
                    KeyboardInteractivity::None
                });
                layer.wl_surface().commit();
            }
        }
    }

    /// Updates Wayland input region so everything outside the active island/pill/menu
    /// passes clicks and hover events directly through to windows behind it.
    pub fn update_input_region(&mut self, rects: &[(i32, i32, i32, i32)]) {
        if self.last_input_rects == rects {
            return;
        }
        self.last_input_rects.clear();
        self.last_input_rects.extend_from_slice(rects);

        if let Ok(region) = Region::new(&self.compositor) {
            for &(x, y, w, h) in rects {
                if w > 0 && h > 0 {
                    region.add(x, y, w, h);
                }
            }
            self.wl_surface.set_input_region(Some(region.wl_region()));
        }
    }

    /// Copies the 32-bit pre-multiplied ARGB8888 PixelBuffer into a Wayland SHM buffer and commits.
    pub fn present_buffer(&mut self, pixels: &[u32]) {
        if !self.configured || pixels.len() != CANVAS_W * CANVAS_H {
            return;
        }
        let stride = (CANVAS_W * 4) as i32;
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            CANVAS_W as i32,
            CANVAS_H as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        // Zero-overhead bulk copy: PixelBuffer uses 0xAARRGGBB which matches Wayland ARGB8888 on little-endian x86_64
        unsafe {
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr() as *const u8,
                canvas.as_mut_ptr(),
                CANVAS_W * CANVAS_H * 4,
            );
        }

        let surface = &self.wl_surface;
        surface.damage_buffer(0, 0, CANVAS_W as i32, CANVAS_H as i32);
        let _ = buffer.attach_to(surface);
        surface.commit();
    }

    /// Triggers an asynchronous screencopy capture of the desktop region directly behind the island.
    pub fn request_backdrop_capture(&mut self) {
        if self.pending_screencopy.is_some() {
            return;
        }
        let Some(mgr) = &self.screencopy_mgr else {
            return;
        };
        let Some(output) = self.current_output.clone().or_else(|| self.output_state.outputs().next()) else {
            return;
        };

        let region_x = ((self.current_monitor_w - CANVAS_W as i32) / 2).max(0);
        let region_y = 0;
        let region_w = CANVAS_W as i32;
        let region_h = 240;

        let frame = mgr.capture_output_region(
            0, // overlay_cursor = 0
            &output,
            region_x,
            region_y,
            region_w,
            region_h,
            &self.qh,
            (),
        );
        self.pending_screencopy = Some(PendingScreencopy {
            frame,
            format: None,
            width: 0,
            height: 0,
            stride: 0,
            y_invert: false,
            buffer: None,
            copy_sent: false,
        });
    }

    fn start_screencopy_transfer(&mut self) {
        let Some(pending) = &mut self.pending_screencopy else {
            return;
        };
        if pending.copy_sent {
            return;
        }
        let (Some(fmt), w, h, stride) = (pending.format, pending.width, pending.height, pending.stride) else {
            return;
        };
        if w == 0 || h == 0 || stride == 0 {
            return;
        }
        let Some(pool) = &mut self.screencopy_pool else {
            pending.frame.destroy();
            self.pending_screencopy = None;
            return;
        };

        let needed = (stride * h) as usize * 2;
        if pool.len() < needed {
            let _ = pool.resize(needed);
        }

        if let Ok((buffer, _)) = pool.create_buffer(w as i32, h as i32, stride as i32, fmt) {
            pending.frame.copy(buffer.wl_buffer());
            pending.buffer = Some(buffer);
            pending.copy_sent = true;
        } else {
            pending.frame.destroy();
            self.pending_screencopy = None;
        }
    }
}

impl CompositorHandler for WaylandWindowState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        output: &WlOutput,
    ) {
        self.current_output = Some(output.clone());
        if let Some(mon) = self.monitors.iter().find(|m| &m.output == output) {
            self.current_monitor_hz = mon.refresh_hz;
            self.current_monitor_w = mon.width;
        }
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandWindowState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {
        self.refresh_monitors();
    }

    fn update_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {
        self.refresh_monitors();
    }

    fn output_destroyed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {
        self.refresh_monitors();
    }
}

impl LayerShellHandler for WaylandWindowState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.exit = true;
        self.events.push(WaylandAppEvent::Closed);
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        self.configured = true;
        self.events.push(WaylandAppEvent::Configured {
            width: configure.new_size.0,
            height: configure.new_size.1,
        });
    }
}

impl WindowHandler for WaylandWindowState {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _window: &XdgWindow) {
        self.exit = true;
        self.events.push(WaylandAppEvent::Closed);
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _window: &XdgWindow,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        self.configured = true;
        self.events.push(WaylandAppEvent::Configured {
            width: configure.new_size.0.map(|w| w.get()).unwrap_or(CANVAS_W as u32),
            height: configure.new_size.1.map(|h| h.get()).unwrap_or(CANVAS_H as u32),
        });
    }
}

impl SeatHandler for WaylandWindowState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: WlSeat) {
        if self.data_device.is_none() {
            self.data_device = Some(self.data_device_manager.get_data_device(qh, &seat));
        }
        if self.data_control_dev.is_none() {
            if let Some(mgr) = &self.data_control_mgr {
                self.data_control_dev = Some(mgr.get_data_device(&seat, qh, ()));
            }
        }
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kbd) = self.seat_state.get_keyboard(qh, &seat, None) {
                self.keyboard = Some(kbd);
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(ptr);
            }
        }
        if self.data_device.is_none() {
            self.data_device = Some(self.data_device_manager.get_data_device(qh, &seat));
        }
        if self.data_control_dev.is_none() {
            if let Some(mgr) = &self.data_control_mgr {
                self.data_control_dev = Some(mgr.get_data_device(&seat, qh, ()));
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            if let Some(kbd) = self.keyboard.take() {
                kbd.release();
            }
        }
        if capability == Capability::Pointer {
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: WlSeat) {}
}

impl KeyboardHandler for WaylandWindowState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.events.push(WaylandAppEvent::KeyPress {
            keysym: event.keysym,
            utf8: event.utf8,
            modifiers: self.modifiers,
        });
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.events.push(WaylandAppEvent::KeyPress {
            keysym: event.keysym,
            utf8: event.utf8,
            modifiers: self.modifiers,
        });
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
        self.modifiers = modifiers;
        self.events.push(WaylandAppEvent::ModifiersChanged(modifiers));
    }
}

impl PointerHandler for WaylandWindowState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let x = event.position.0 as f32;
            let y = event.position.1 as f32;
            self.last_pointer_pos = (x, y);

            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.events.push(WaylandAppEvent::PointerEnter { x, y });
                }
                PointerEventKind::Leave { .. } => {
                    self.events.push(WaylandAppEvent::PointerLeave);
                }
                PointerEventKind::Motion { .. } => {
                    self.events.push(WaylandAppEvent::PointerMotion { x, y });
                }
                PointerEventKind::Press { button, .. } => {
                    if button == BTN_LEFT || button == BTN_RIGHT {
                        self.events.push(WaylandAppEvent::PointerButton {
                            button,
                            pressed: true,
                            x,
                            y,
                        });
                    }
                }
                PointerEventKind::Release { button, .. } => {
                    if button == BTN_LEFT || button == BTN_RIGHT {
                        self.events.push(WaylandAppEvent::PointerButton {
                            button,
                            pressed: false,
                            x,
                            y,
                        });
                    }
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    let v = if vertical.discrete != 0 {
                        vertical.discrete as f32 * 120.0
                    } else {
                        -vertical.absolute as f32 * 8.0
                    };
                    let h = if horizontal.discrete != 0 {
                        horizontal.discrete as f32 * 120.0
                    } else {
                        -horizontal.absolute as f32 * 8.0
                    };
                    if v.abs() > 0.01 || h.abs() > 0.01 {
                        self.events.push(WaylandAppEvent::PointerWheel {
                            vertical: v,
                            horizontal: h,
                            x,
                            y,
                        });
                    }
                }
            }
        }
    }
}

impl ShmHandler for WaylandWindowState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl DataDeviceHandler for WaylandWindowState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        data_device: &WlDataDevice,
        _x: f64,
        _y: f64,
        _wl_surface: &wl_surface::WlSurface,
    ) {
        if let Some(offer) = data_device
            .data::<smithay_client_toolkit::data_device_manager::data_device::DataDeviceData>()
            .and_then(|d| d.drag_offer())
        {
            offer.set_actions(DndAction::Copy, DndAction::Copy);
            let accepted = Cell::new(false);
            offer.with_mime_types(|mimes| {
                for m in mimes {
                    if m == "text/uri-list" || m == "text/plain;charset=utf-8" || m == "text/plain" {
                        offer.accept_mime_type(offer.serial, Some(m.clone()));
                        accepted.set(true);
                        break;
                    }
                }
            });
            if accepted.get() {
                self.active_dnd_offer = Some(offer);
                self.events.push(WaylandAppEvent::DndEnter);
            }
        }
    }

    fn leave(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _data_device: &WlDataDevice) {
        self.active_dnd_offer = None;
        self.events.push(WaylandAppEvent::DndLeave);
    }

    fn motion(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &WlDataDevice,
        _x: f64,
        _y: f64,
    ) {
    }

    fn selection(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &WlDataDevice,
    ) {
    }

    fn drop_performed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &WlDataDevice,
    ) {
        if let Some(offer) = self.active_dnd_offer.take() {
            let chosen_mime = RefCell::new(None);
            offer.with_mime_types(|mimes| {
                if mimes.iter().any(|m| m == "text/uri-list") {
                    *chosen_mime.borrow_mut() = Some("text/uri-list".to_string());
                } else if mimes.iter().any(|m| m == "text/plain;charset=utf-8") {
                    *chosen_mime.borrow_mut() = Some("text/plain;charset=utf-8".to_string());
                } else if mimes.iter().any(|m| m == "text/plain") {
                    *chosen_mime.borrow_mut() = Some("text/plain".to_string());
                }
            });

            if let Some(mime) = chosen_mime.into_inner() {
                if let Ok(mut pipe) = offer.receive(mime.clone()) {
                    let mut buf = Vec::new();
                    let _ = pipe.read_to_end(&mut buf);
                    let raw = String::from_utf8_lossy(&buf).to_string();
                    if mime == "text/uri-list" {
                        let paths = parse_uri_list(&raw);
                        if !paths.is_empty() {
                            self.events.push(WaylandAppEvent::DndDroppedFiles(paths));
                        }
                    } else if !raw.trim().is_empty() {
                        self.events.push(WaylandAppEvent::DndDroppedText(raw));
                    }
                }
            }
            offer.finish();
            offer.destroy();
        }
    }
}

impl DataOfferHandler for WaylandWindowState {
    fn source_actions(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _offer: &mut DragOffer,
        _actions: DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _offer: &mut DragOffer,
        _actions: DndAction,
    ) {
    }
}

impl DataSourceHandler for WaylandWindowState {
    fn accept_mime(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &WlDataSource,
        _mime: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &WlDataSource,
        _mime: String,
        _fd: WritePipe,
    ) {
    }

    fn cancelled(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _source: &WlDataSource) {}
    fn dnd_dropped(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _source: &WlDataSource) {}
    fn dnd_finished(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _source: &WlDataSource) {}
    fn action(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _source: &WlDataSource, _action: DndAction) {}
}

impl ProvidesRegistryState for WaylandWindowState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// --- wlr-screencopy Dispatch ---

impl Dispatch<ZwlrScreencopyManagerV1, ()> for WaylandWindowState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrScreencopyManagerV1,
        _event: <ZwlrScreencopyManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for WaylandWindowState {
    fn event(
        state: &mut Self,
        frame: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let wayland_client::WEnum::Value(fmt) = format {
                    if let Some(pending) = &mut state.pending_screencopy {
                        if pending.frame == *frame {
                            pending.format = Some(fmt);
                            pending.width = width;
                            pending.height = height;
                            pending.stride = stride;
                        }
                    }
                    if frame.version() < 3 {
                        state.start_screencopy_transfer();
                    }
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                state.start_screencopy_transfer();
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                if let wayland_client::WEnum::Value(f) = flags {
                    if let Some(pending) = &mut state.pending_screencopy {
                        if pending.frame == *frame {
                            pending.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
                        }
                    }
                }
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                if let Some(mut pending) = state.pending_screencopy.take() {
                    if pending.frame == *frame {
                        if let (Some(buf), Some(pool), Some(fmt)) = (
                            pending.buffer.take(),
                            state.screencopy_pool.as_mut(),
                            pending.format,
                        ) {
                            if let Some(slice) = buf.canvas(pool) {
                                let is_bgr = matches!(
                                    fmt,
                                    wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888
                                );
                                state.events.push(WaylandAppEvent::BackdropReady {
                                    pixels: slice.to_vec(),
                                    width: pending.width as usize,
                                    height: pending.height as usize,
                                    stride: pending.stride as usize,
                                    y_invert: pending.y_invert,
                                    is_bgr,
                                });
                            }
                        }
                    }
                    pending.frame.destroy();
                }
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                if let Some(pending) = state.pending_screencopy.take() {
                    pending.frame.destroy();
                }
            }
            _ => {}
        }
    }
}

// --- wlr-data-control Dispatch (0%-polling clipboard monitor) ---

impl Dispatch<ZwlrDataControlManagerV1, ()> for WaylandWindowState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrDataControlManagerV1,
        _event: <ZwlrDataControlManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for WaylandWindowState {
    event_created_child!(WaylandWindowState, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, DataControlOfferData::default())
    ]);

    fn event(
        state: &mut Self,
        _proxy: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _data: &(),
        conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::Selection { id: Some(offer) } => {
                let mimes = offer
                    .data::<DataControlOfferData>()
                    .map(|d| d.mime_types.lock().unwrap().clone())
                    .unwrap_or_default();

                let sender = state.clipboard_sender.clone();
                let chosen = if mimes.iter().any(|m| m == "image/png") {
                    Some(("image/png".to_string(), 2u8))
                } else if mimes.iter().any(|m| m == "text/uri-list") {
                    Some(("text/uri-list".to_string(), 1u8))
                } else if mimes.iter().any(|m| m == "text/plain;charset=utf-8") {
                    Some(("text/plain;charset=utf-8".to_string(), 0u8))
                } else if mimes.iter().any(|m| m == "UTF8_STRING") {
                    Some(("UTF8_STRING".to_string(), 0u8))
                } else if mimes.iter().any(|m| m == "text/plain") {
                    Some(("text/plain".to_string(), 0u8))
                } else {
                    None
                };

                if let (Some((mime, kind)), Some(tx)) = (chosen, sender) {
                    if let Ok((read_fd, write_fd)) = pipe() {
                        offer.receive(mime, write_fd.as_fd());
                        let _ = conn.flush();
                        drop(write_fd);
                        std::thread::spawn(move || {
                            let file = std::fs::File::from(read_fd);
                            let mut buf = Vec::new();
                            let _ = file.take(15 * 1024 * 1024).read_to_end(&mut buf);
                            match kind {
                                2 if !buf.is_empty() => {
                                    let _ = tx.send(ClipboardAsyncEvent::Image(buf));
                                }
                                1 => {
                                    let s = String::from_utf8_lossy(&buf);
                                    let paths = parse_uri_list(&s);
                                    if !paths.is_empty() {
                                        let _ = tx.send(ClipboardAsyncEvent::Files(paths));
                                    }
                                }
                                0 => {
                                    let s = String::from_utf8_lossy(&buf).trim().to_string();
                                    if !s.is_empty() {
                                        let _ = tx.send(ClipboardAsyncEvent::Text(s));
                                    }
                                }
                                _ => {}
                            }
                            offer.destroy();
                        });
                    } else {
                        offer.destroy();
                    }
                } else {
                    offer.destroy();
                }
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                offer.destroy();
            }
            zwlr_data_control_device_v1::Event::Finished => {
                state.data_control_dev = None;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrDataControlOfferV1, DataControlOfferData> for WaylandWindowState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        data: &DataControlOfferData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
            if let Ok(mut list) = data.mime_types.lock() {
                list.push(mime_type);
            }
        }
    }
}

delegate_compositor!(WaylandWindowState);
delegate_output!(WaylandWindowState);
delegate_shm!(WaylandWindowState);
delegate_seat!(WaylandWindowState);
delegate_keyboard!(WaylandWindowState);
delegate_pointer!(WaylandWindowState);
delegate_layer!(WaylandWindowState);
delegate_xdg_shell!(WaylandWindowState);
delegate_xdg_window!(WaylandWindowState);
delegate_data_device!(WaylandWindowState);
delegate_registry!(WaylandWindowState);

pub fn parse_uri_list(raw: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("file://") {
            let decoded = percent_decode(rest);
            let p = PathBuf::from(decoded);
            if p.exists() {
                paths.push(p);
            }
        } else {
            let p = PathBuf::from(trimmed);
            if p.exists() {
                paths.push(p);
            }
        }
    }
    paths
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
