//! NotDynamicIsland for Linux (Universal Wayland & X11)
//! Supports Hyprland, Sway, Niri, River, Wayfire, LabWC, KDE, GNOME, COSMIC, XFCE, i3, bspwm, dwm, etc.
//! Architecture: Pure Rust, portable glibc heap tuning, CPU Software SDF Rasterizer,
//! surgical input-region passthrough, masked zero-feedback backdrop blur, `calloop` event-driven loop.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::BorrowedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use smithay_client_toolkit::reexports::calloop::channel::{self, Sender};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::seat::keyboard::Keysym;
use smithay_client_toolkit::seat::pointer::{BTN_LEFT, BTN_RIGHT};
use wayland_client::globals::registry_queue_init;
use wayland_client::Connection;

mod physics;
mod render;
mod system;
mod ui;
mod window;

use physics::SpringRect;
use render::{BackdropBlur, PixelBuffer, TextRenderer};
use system::{
    enable_eco_qos, trim_working_set, AppEvent, AssistantManager, BrightnessListener,
    DisplayManager, DisplayTarget, KeyboardHook, MediaController, NetworkListener,
    NotificationListener, PowerListener, PrivacyListener, ScreenshotWatcher, VolumeListener,
    WeatherManager,
};
use ui::{
    ClickAction, ClipboardKind, ContextMenuAction, ContextMenuState, ExpandedPage, GlassTheme,
    IslandMode, IslandShape, IslandState, LayoutManager, Rect,
};
use window::{WaylandAppEvent, WaylandWindowState, WindowBackend, X11WindowState, CANVAS_H, CANVAS_W};

struct App {
    window: WindowBackend,
    tx: Sender<AppEvent>,
    springs: SpringRect,
    island_state: IslandState,
    layout: LayoutManager,
    context_menu: ContextMenuState,
    text_renderer: TextRenderer,
    pixel_buffer: PixelBuffer,
    backdrop: BackdropBlur,
    last_backdrop_capture: Instant,
    last_island_rect: Option<(f32, f32, f32, f32)>,
    desktop_context_dirty: bool,
    last_noctalia_check: Instant,
    media_ctrl: Option<MediaController>,
    _volume_listener: Option<VolumeListener>,
    _power_listener: Option<PowerListener>,
    _brightness_listener: Option<BrightnessListener>,
    _notification_listener: Option<NotificationListener>,
    _keyboard_hook: Option<KeyboardHook>,
    _privacy_listener: Option<PrivacyListener>,
    _network_listener: Option<NetworkListener>,
    _screenshot_watcher: Option<ScreenshotWatcher>,
    weather_manager: Option<WeatherManager>,
    assistant_manager: AssistantManager,
    display_manager: DisplayManager,
    is_animating: bool,
    needs_render: bool,
    last_tick: Instant,
    settled_since: Option<Instant>,
    last_trim: Instant,
    last_clipboard_self_text: String,
    last_follow_cursor_check: Instant,
    last_caps_lock: Option<bool>,
}

impl App {
    fn wake_animation(&mut self) {
        let now = Instant::now();
        self.settled_since = None;
        self.needs_render = true;
        if !self.is_animating {
            self.is_animating = true;
            self.last_tick = now;
        }
    }

    fn current_anim_interval(&self) -> Duration {
        let hz = self.window.current_monitor_hz().max(60);
        let ms = system::display::hz_to_interval(hz) as u64;
        Duration::from_millis(ms)
    }

    fn process_window_events(&mut self) {
        let events = self.window.events_take();
        for ev in events {
            match ev {
                WaylandAppEvent::Configured { .. } => {
                    self.needs_render = true;
                    self.window.request_backdrop_capture();
                    self.tick_and_render();
                }
                WaylandAppEvent::Closed => {
                    self.window.set_exit(true);
                }
                WaylandAppEvent::OutputsChanged => {
                    match &self.window {
                        WindowBackend::Wayland(w) => self.display_manager.sync_from_wayland(&w.monitors),
                        WindowBackend::X11(x) => self.display_manager.sync_from_x11(&x.monitors),
                    }
                    if let DisplayTarget::Specific(idx) = self.display_manager.target {
                        self.window.move_to_monitor_index(idx);
                    }
                    self.wake_animation();
                }
                WaylandAppEvent::PointerEnter { x, y } => {
                    if !self.context_menu.is_open {
                        let in_island = self.point_in_island(x, y);
                        if in_island && !self.island_state.is_hovered {
                            self.island_state.on_mouse_enter();
                            self.wake_animation();
                        }
                    }
                }
                WaylandAppEvent::PointerLeave => {
                    if !self.context_menu.is_open && !self.island_state.is_dragging_slider {
                        if self.island_state.is_hovered {
                            self.island_state.on_mouse_leave();
                            self.wake_animation();
                        }
                    }
                }
                WaylandAppEvent::PointerMotion { x, y } => {
                    if self.context_menu.is_open {
                        self.context_menu.handle_hover(x, y);
                        self.needs_render = true;
                        continue;
                    }
                    if self.island_state.is_dragging_slider {
                        let cur_x = self.springs.x.current;
                        let cur_w = self.springs.width.current;
                        let progress_x = cur_x + 56.0;
                        let progress_w = (cur_w - 112.0).max(1.0);
                        let frac = ((x - progress_x) / progress_w).clamp(0.0, 1.0);
                        let dur = self.island_state.media_info.duration_secs;
                        if dur > 0 {
                            self.island_state.drag_seek_secs = Some((frac * dur as f32) as u32);
                        }
                        self.wake_animation();
                    } else {
                        let in_island = self.point_in_island(x, y);
                        if in_island && !self.island_state.is_hovered {
                            self.island_state.on_mouse_enter();
                        } else if !in_island && self.island_state.is_hovered && !self.island_state.is_pinned_open {
                            self.island_state.on_mouse_leave();
                        }
                        self.needs_render = true;
                    }
                }
                WaylandAppEvent::PointerButton { button, pressed, x, y } => {
                    if button == BTN_LEFT && pressed {
                        self.handle_left_down(x, y);
                    } else if button == BTN_LEFT && !pressed {
                        self.handle_left_up(x, y);
                    } else if button == BTN_RIGHT && !pressed {
                        self.context_menu.open_at(x, y);
                        self.wake_animation();
                    }
                }
                WaylandAppEvent::PointerWheel { vertical, horizontal, x, y } => {
                    if horizontal.abs() > 0.1 {
                        self.handle_hwheel(horizontal as i32);
                    }
                    if vertical.abs() > 0.1 {
                        self.handle_vwheel(vertical as i32, x, y);
                    }
                }
                WaylandAppEvent::KeyPress { keysym, utf8, modifiers } => {
                    self.handle_key_press(keysym, utf8, modifiers);
                }
                WaylandAppEvent::ModifiersChanged(mods) => {
                    if let Some(prev) = self.last_caps_lock {
                        if prev != mods.caps_lock {
                            self.last_caps_lock = Some(mods.caps_lock);
                            self.island_state.set_caps_lock(mods.caps_lock);
                            self.wake_animation();
                        }
                    } else {
                        self.last_caps_lock = Some(mods.caps_lock);
                    }
                }
                WaylandAppEvent::DndEnter => {
                    self.island_state.on_mouse_enter();
                    self.island_state.select_page(ExpandedPage::Shelf);
                    self.wake_animation();
                }
                WaylandAppEvent::DndLeave => {
                    self.island_state.on_mouse_leave();
                    self.wake_animation();
                }
                WaylandAppEvent::DndDroppedFiles(paths) => {
                    for p in paths {
                        if let Some(item) = system::shelf::ShelfItem::from_path(p) {
                            self.island_state.shelf.add(item);
                        }
                    }
                    self.island_state.select_page(ExpandedPage::Shelf);
                    self.wake_animation();
                }
                WaylandAppEvent::DndDroppedText(text) => {
                    let item = system::shelf::ShelfItem::from_text(text);
                    self.island_state.shelf.add(item);
                    self.island_state.select_page(ExpandedPage::Shelf);
                    self.wake_animation();
                }
                WaylandAppEvent::BackdropReady { pixels, width, height, stride, y_invert, is_bgr } => {
                    self.backdrop.ingest_screencopy_masked(
                        &pixels,
                        width,
                        height,
                        stride,
                        y_invert,
                        is_bgr,
                        self.last_island_rect,
                        CANVAS_W,
                        240,
                    );
                    self.needs_render = true;
                }
                WaylandAppEvent::ClipboardText(text) => {
                    if !text.is_empty() && text != self.last_clipboard_self_text {
                        let preview = text.lines().next().unwrap_or("").trim().to_string();
                        let preview_short: String = preview.chars().take(48).collect();
                        let item = system::shelf::ShelfItem::from_text(text);
                        self.island_state.shelf.add(item);
                        self.island_state.show_clipboard_pulse(preview_short, 1, ClipboardKind::Text);
                        self.wake_animation();
                    }
                }
                WaylandAppEvent::ClipboardFiles(paths) => {
                    let count = paths.len();
                    let first_name = paths
                        .first()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "File".to_string());
                    for p in paths {
                        if let Some(item) = system::shelf::ShelfItem::from_path(p) {
                            self.island_state.shelf.add(item);
                        }
                    }
                    self.island_state.show_clipboard_pulse(first_name, count, ClipboardKind::File);
                    self.wake_animation();
                }
                WaylandAppEvent::ClipboardImage(bytes) => {
                    system::shelf::handle_clipboard_image_async(self.tx.clone(), bytes);
                }
            }
        }
    }

    fn process_app_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::VolumeChanged { level, muted } => {
                self.island_state.set_volume(level, muted);
                self.wake_animation();
            }
            AppEvent::HeadphonesChanged { name, battery, connected } => {
                self.island_state.set_headphones(name, battery, connected);
                self.wake_animation();
            }
            AppEvent::MediaChanged => {
                if let Some(mc) = &self.media_ctrl {
                    let info = mc.get_info();
                    self.island_state.update_media(info);
                    self.island_state.media_progress_accum = 0.0;
                    self.wake_animation();
                }
            }
            AppEvent::PowerChanged { is_charging, is_energy_saver, percent } => {
                self.island_state.set_power_status(is_charging, is_energy_saver, percent);
                self.wake_animation();
            }
            AppEvent::BrightnessChanged(level) => {
                if !self.island_state.has_initialized_brightness {
                    self.island_state.has_initialized_brightness = true;
                    self.island_state.brightness_level = level;
                } else {
                    self.island_state.set_brightness(level);
                    self.wake_animation();
                }
            }
            AppEvent::NotificationArrived(payload) => {
                self.island_state.show_banner(payload.app_name, payload.title, payload.message);
                self.wake_animation();
            }
            AppEvent::CapsLockChanged(enabled) => {
                if self.last_caps_lock != Some(enabled) {
                    self.last_caps_lock = Some(enabled);
                    self.island_state.set_caps_lock(enabled);
                    self.wake_animation();
                }
            }
            AppEvent::PrivacyChanged(status) => {
                let prev = self.island_state.privacy.clone();
                self.island_state.privacy = status.clone();

                let call_app = if status.mic_active && system::privacy::is_call_app(&status.mic_app) {
                    Some(status.mic_app.clone())
                } else if status.camera_active && system::privacy::is_call_app(&status.camera_app) {
                    Some(status.camera_app.clone())
                } else if (status.mic_active && system::privacy::is_browser_app(&status.mic_app))
                    || (status.camera_active && system::privacy::is_browser_app(&status.camera_app))
                {
                    system::privacy::detect_call_app_from_browser()
                } else {
                    None
                };

                if let Some(app_name) = call_app {
                    self.island_state.set_call_active(true, status.camera_active, app_name);
                } else {
                    self.island_state.set_call_active(false, false, String::new());
                }

                if status.camera_active && !prev.camera_active {
                    self.island_state.show_privacy_alert(true, status.camera_app);
                } else if status.mic_active && !prev.mic_active {
                    self.island_state.show_privacy_alert(false, status.mic_app);
                }
                self.wake_animation();
            }
            AppEvent::NetworkChanged { download_bps, upload_bps } => {
                self.island_state.network_speed = system::NetworkSpeed {
                    download_bytes_sec: download_bps,
                    upload_bytes_sec: upload_bps,
                };
                if download_bps >= system::MIN_DOWNLOAD_THRESHOLD_BYTES {
                    self.wake_animation();
                }
            }
            AppEvent::TimeTick => {
                self.island_state.calendar.update_today();
                self.needs_render = true;
            }
            AppEvent::CalendarUpdated => {
                self.island_state.calendar.on_sync_completed();
                self.wake_animation();
            }
            AppEvent::WeatherUpdated(info) => {
                self.island_state.weather = info;
                self.wake_animation();
            }
            AppEvent::AssistantReply => {
                if let Some((resp, err)) = self.assistant_manager.take_reply() {
                    let clean = if err.is_none() {
                        process_assistant_actions(&resp, self)
                    } else {
                        resp
                    };
                    self.island_state.assistant.on_reply(clean, err);
                    self.wake_animation();
                }
            }
            AppEvent::MusicStatus(payload) => {
                if payload.is_error {
                    self.island_state.assistant.set_action_error(payload.message, 6);
                } else {
                    self.island_state.assistant.set_action_done(payload.message, 5);
                }
                self.wake_animation();
            }
            AppEvent::ShelfItemReady(pending) => {
                let name = pending.item.name.clone();
                let mut old_temp = None;
                if pending.upgrade_recent_temp {
                    old_temp = self.island_state.shelf.upgrade_recent_temp_capture(pending.item.clone());
                }
                if old_temp.is_none() && !pending.upgrade_recent_temp {
                    self.island_state.shelf.add(pending.item);
                    self.island_state.show_clipboard_pulse(name, 1, ClipboardKind::Screenshot);
                } else if let Some(temp_path) = old_temp {
                    std::thread::spawn(move || {
                        let _ = std::fs::remove_file(temp_path);
                    });
                }
                self.wake_animation();
            }
            AppEvent::DisplayCursorMoved => {
                if self.display_manager.target == DisplayTarget::FollowCursor {
                    if let Some(idx) = self
                        .window
                        .query_x11_cursor_monitor()
                        .or_else(|| self.display_manager.get_cursor_monitor_index())
                    {
                        self.window.move_to_monitor_index(idx);
                        self.wake_animation();
                    }
                }
            }
            AppEvent::DesktopContextChanged => {
                self.desktop_context_dirty = true;
            }
            AppEvent::NoctaliaColorsChanged => {
                if self.island_state.noctalia.check_hot_reload()
                    && self.island_state.glass_theme == GlassTheme::Noctalia
                {
                    let target = if self.island_state.noctalia.is_light { 0.0 } else { 1.0 };
                    self.island_state.theme_spring.set_target(target);
                    self.wake_animation();
                }
            }
            AppEvent::ToggleAssistantHotkey => {
                let is_already = self.island_state.mode == IslandMode::Expanded(ExpandedPage::Assistant);
                if is_already && self.island_state.is_pinned_open {
                    self.island_state.is_pinned_open = false;
                    self.island_state.assistant.is_input_active = false;
                    self.island_state.restore_previous_mode();
                } else {
                    self.island_state.select_page(ExpandedPage::Assistant);
                    self.island_state.assistant.is_input_active = true;
                    self.island_state.is_pinned_open = true;
                    self.island_state.unhover_deadline = None;
                }
                self.wake_animation();
            }
        }
    }

    fn point_in_island(&self, px: f32, py: f32) -> bool {
        let cx = self.springs.x.current;
        let cy = self.springs.y.current;
        let cw = self.springs.width.current;
        let ch = self.springs.height.current;
        let r_top = self.springs.corner_radius.current.min(cw * 0.5).min(ch * 0.5);
        let margin = 6.0;
        let min_y = if cy > 2.0 { cy - margin } else { 0.0 };
        if px >= cx - r_top - margin && px <= cx + cw + r_top + margin && py >= min_y && py <= cy + ch + margin {
            return true;
        }
        if let Some(sub) = &self.island_state.sub_notification {
            let p = self.island_state.sub_notif_spring.current;
            if p > 0.3 && !sub.is_dismissing {
                let sub_w = 340.0 + (400.0 - 340.0) * p.min(1.0);
                let sub_h = 44.0;
                let sub_x = (CANVAS_W as f32 - sub_w) * 0.5;
                let sub_y = (cy + ch + 8.0) - (1.0 - p.min(1.0)) * 18.0;
                if px >= sub_x - margin && px <= sub_x + sub_w + margin && py >= sub_y - margin && py <= sub_y + sub_h + margin {
                    return true;
                }
            }
        }
        false
    }

    fn handle_left_down(&mut self, cx: f32, cy: f32) {
        if self.context_menu.is_open {
            return;
        }
        let cur_x = self.springs.x.current;
        let cur_y = self.springs.y.current;
        let cur_w = self.springs.width.current;

        if matches!(self.island_state.mode, IslandMode::Expanded(ExpandedPage::Music)) {
            let progress_x = cur_x + 56.0;
            let progress_w = cur_w - 112.0;
            let bar_y = cur_y + 108.0;
            let bar_rect = Rect {
                x: progress_x - 8.0,
                y: bar_y - 10.0,
                w: progress_w + 16.0,
                h: 20.0,
            };
            if bar_rect.contains(cx, cy) && self.island_state.media_info.duration_secs > 0 {
                self.island_state.is_dragging_slider = true;
                let frac = ((cx - progress_x) / progress_w).clamp(0.0, 1.0);
                self.island_state.drag_seek_secs =
                    Some((frac * self.island_state.media_info.duration_secs as f32) as u32);
                self.wake_animation();
            }
        }
    }

    fn handle_left_up(&mut self, cx: f32, cy: f32) {
        if self.context_menu.is_open {
            if let Some(menu_action) = self.context_menu.handle_click(cx, cy) {
                self.execute_context_menu_action(menu_action);
            }
            self.wake_animation();
            return;
        }

        if self.island_state.is_dragging_slider {
            self.island_state.is_dragging_slider = false;
            if let Some(seek_secs) = self.island_state.drag_seek_secs.take() {
                if let Some(mc) = &self.media_ctrl {
                    mc.seek_to(seek_secs);
                }
                self.island_state.media_info.position_secs = seek_secs;
            }
            self.wake_animation();
            return;
        }

        let action = self.layout.handle_click(cx, cy);
        if self.island_state.assistant.is_input_active
            && !matches!(action, Some(ClickAction::AssistantFocusInput | ClickAction::AssistantSubmitPrompt))
        {
            self.island_state.assistant.is_input_active = false;
        }

        match action {
            Some(ClickAction::PrevPage) => {
                self.island_state.cycle_page(false);
                if self.island_state.active_page == ExpandedPage::Weather && self.island_state.weather.is_stale() {
                    if let Some(wm) = &self.weather_manager { wm.trigger_refresh(); }
                }
            }
            Some(ClickAction::NextPage) => {
                self.island_state.cycle_page(true);
                if self.island_state.active_page == ExpandedPage::Weather && self.island_state.weather.is_stale() {
                    if let Some(wm) = &self.weather_manager { wm.trigger_refresh(); }
                }
            }
            Some(ClickAction::SelectPage(page)) => {
                if page == ExpandedPage::Weather && self.island_state.weather.is_stale() {
                    if let Some(wm) = &self.weather_manager { wm.trigger_refresh(); }
                }
                self.island_state.select_page(page);
            }
            Some(ClickAction::ToggleLyrics) => self.island_state.toggle_lyrics(),
            Some(ClickAction::ToggleRomaji) => self.island_state.show_romaji = !self.island_state.show_romaji,
            Some(ClickAction::ToggleGlassTheme) => self.island_state.toggle_glass_theme(),
            Some(ClickAction::SeekRelative(delta)) => {
                let cur_pos = self.island_state.media_info.position_secs;
                let dur = self.island_state.media_info.duration_secs;
                let new_pos = if delta < 0 {
                    cur_pos.saturating_sub((-delta) as u32)
                } else if dur > 0 {
                    (cur_pos + delta as u32).min(dur)
                } else {
                    cur_pos + delta as u32
                };
                if let Some(mc) = &self.media_ctrl { mc.seek_to(new_pos); }
                self.island_state.media_info.position_secs = new_pos;
                self.island_state.media_progress_accum = 0.0;
                self.island_state.reset_lyrics_manual_scroll();
            }
            Some(ClickAction::TogglePlayPause) => {
                if let Some(mc) = &self.media_ctrl { mc.toggle_play_pause(); }
            }
            Some(ClickAction::SkipNext) => {
                if let Some(mc) = &self.media_ctrl { mc.skip_next(); }
            }
            Some(ClickAction::SkipPrev) => {
                if let Some(mc) = &self.media_ctrl { mc.skip_previous(); }
            }
            Some(ClickAction::SeekMedia(secs)) => {
                if let Some(mc) = &self.media_ctrl { mc.seek_to(secs); }
                self.island_state.media_info.position_secs = secs;
                self.island_state.media_progress_accum = 0.0;
                self.island_state.reset_lyrics_manual_scroll();
            }
            Some(ClickAction::OpenShelfItem(idx)) => {
                if let Some(item) = self.island_state.shelf.items.get(idx).cloned() {
                    copy_shelf_item_to_clipboard(&item, &mut self.island_state, &mut self.last_clipboard_self_text);
                    if let system::shelf::ShelfItemKind::File(ref p) = item.kind {
                        system::shelf::reveal_file_in_manager(p);
                    }
                }
            }
            Some(ClickAction::RemoveShelfItem(idx)) => self.island_state.shelf.remove_at(idx),
            Some(ClickAction::ToggleTodo(id)) => self.island_state.todo.toggle(id),
            Some(ClickAction::PromptAddTask) => self.island_state.todo.start_input(),
            Some(ClickAction::CommitAddTask) => {
                self.island_state.todo.commit_input();
                self.island_state.todo.is_input_active = false;
            }
            Some(ClickAction::CancelAddTask) => {
                self.island_state.todo.cancel_input();
                self.island_state.todo.is_input_active = false;
            }
            Some(ClickAction::ClearDoneTodo) => self.island_state.todo.clear_done(),
            Some(ClickAction::ToggleTimer) => self.island_state.focus_timer.toggle(),
            Some(ClickAction::ResetTimer) => self.island_state.focus_timer.reset(),
            Some(ClickAction::SetTimerMode(mode)) => self.island_state.focus_timer.set_mode(mode),
            Some(ClickAction::AdjustTimerMins(delta)) => {
                let cur_mins = self.island_state.focus_timer.total_seconds / 60;
                let new_mins = if delta < 0 {
                    cur_mins.saturating_sub((-delta) as u32).max(1)
                } else {
                    (cur_mins + delta as u32).min(180)
                };
                self.island_state.focus_timer.set_duration_mins(new_mins);
            }
            Some(ClickAction::CalendarPrevMonth) => self.island_state.calendar.prev_month(),
            Some(ClickAction::CalendarNextMonth) => self.island_state.calendar.next_month(),
            Some(ClickAction::CalendarJumpToToday) => self.island_state.calendar.jump_to_today(),
            Some(ClickAction::CalendarSelectDay(d)) => self.island_state.calendar.select_day(d),
            Some(ClickAction::CalendarPromptAddEvent) => self.island_state.calendar.start_input(),
            Some(ClickAction::CalendarCommitAddEvent) => self.island_state.calendar.commit_input(),
            Some(ClickAction::CalendarCancelAddEvent) => self.island_state.calendar.cancel_input(),
            Some(ClickAction::CalendarDeleteEvent(id)) => self.island_state.calendar.delete_event(id),
            Some(ClickAction::CalendarSyncGoogle) => self.island_state.calendar.trigger_sync(self.tx.clone()),
            Some(ClickAction::ToggleMicMute) => {
                if let Some(muted) = system::privacy::toggle_default_mic_mute() {
                    self.island_state.privacy.mic_muted = muted;
                }
            }
            Some(ClickAction::TriggerSnip) => system::snip::trigger_screen_snip(),
            Some(ClickAction::StartColorPicker) => {
                self.trigger_color_picker_async();
            }
            Some(ClickAction::RefreshWeather) => {
                if let Some(wm) = &self.weather_manager {
                    wm.trigger_refresh();
                    self.island_state.show_banner(
                        "Weather".to_string(),
                        "Refreshing Weather".to_string(),
                        "Fetching live forecast for current location...".to_string(),
                    );
                }
            }
            Some(ClickAction::AssistantFocusInput) => {
                self.island_state.assistant.start_input();
                let is_shift = self.window.shift_held();
                let cur_x = self.springs.x.current;
                let cur_w = self.springs.width.current;
                self.island_state.assistant.input.set_cursor_from_x(
                    cx,
                    LayoutManager::assistant_input_text_start_x(cur_x),
                    &self.text_renderer,
                    LayoutManager::ASSISTANT_INPUT_FONT_SIZE,
                    false,
                    is_shift,
                );
                self.island_state.assistant.input.update_scroll(
                    &self.text_renderer,
                    LayoutManager::ASSISTANT_INPUT_FONT_SIZE,
                    false,
                    LayoutManager::assistant_input_visible_w(cur_w),
                    16.0,
                );
            }
            Some(ClickAction::TodoFocusInput) => {
                let is_shift = self.window.shift_held();
                let cur_x = self.springs.x.current;
                self.island_state.todo.input.set_cursor_from_x(
                    cx,
                    LayoutManager::todo_input_text_start_x(cur_x),
                    &self.text_renderer,
                    10.0,
                    false,
                    is_shift,
                );
                self.island_state.todo.input.update_scroll(
                    &self.text_renderer,
                    10.0,
                    false,
                    LayoutManager::todo_input_visible_w(),
                    12.0,
                );
            }
            Some(ClickAction::CalendarFocusInput) => {
                let is_shift = self.window.shift_held();
                let cur_x = self.springs.x.current;
                let cur_w = self.springs.width.current;
                self.island_state.calendar.input.set_cursor_from_x(
                    cx,
                    LayoutManager::calendar_input_text_start_x(cur_x),
                    &self.text_renderer,
                    10.0,
                    false,
                    is_shift,
                );
                self.island_state.calendar.input.update_scroll(
                    &self.text_renderer,
                    10.0,
                    false,
                    LayoutManager::calendar_input_visible_w(cur_w),
                    12.0,
                );
            }
            Some(ClickAction::AssistantSubmitPrompt) => self.submit_assistant_prompt(),
            Some(ClickAction::AssistantClear) => self.island_state.assistant.clear(),
            Some(ClickAction::AssistantCopyResponse) => {
                let text = self.island_state.assistant.last_response.clone();
                if !text.is_empty() {
                    self.last_clipboard_self_text = text.clone();
                    system::shelf::copy_text_to_clipboard(&text);
                    self.island_state.show_banner(
                        "Gemini Assistant".to_string(),
                        "Response Copied".to_string(),
                        "AI response copied to clipboard".to_string(),
                    );
                }
            }
            Some(ClickAction::ActivateApp { app_name }) => {
                self.island_state.dismiss_sub_notification();
                if matches!(self.island_state.mode, IslandMode::Notification(_)) {
                    self.island_state.restore_previous_mode();
                }
                system::app_launcher::launch_or_activate_app_async(app_name);
            }
            Some(ClickAction::OpenLatestScreenshotMarkup) => {
                self.island_state.dismiss_sub_notification();
                if matches!(self.island_state.mode, IslandMode::Notification(_)) {
                    self.island_state.restore_previous_mode();
                }
                let hint = self.island_state.shelf.latest_image_path();
                system::snip::open_latest_screenshot_markup_async(hint);
            }
            None => {
                if matches!(self.island_state.mode, IslandMode::Resting | IslandMode::Closed) {
                    self.island_state.on_mouse_enter();
                }
            }
        }
        self.wake_animation();
    }

    fn execute_context_menu_action(&mut self, action: ContextMenuAction) {
        match action {
            ContextMenuAction::ToggleExpand => {
                if matches!(self.island_state.mode, IslandMode::Expanded(_) | IslandMode::Lyrics) {
                    self.island_state.mode = IslandMode::Closed;
                } else {
                    self.island_state.mode = IslandMode::Expanded(self.island_state.active_page);
                }
            }
            ContextMenuAction::SelectPage(page) => {
                if page == ExpandedPage::Weather && self.island_state.weather.is_stale() {
                    if let Some(wm) = &self.weather_manager { wm.trigger_refresh(); }
                }
                self.island_state.select_page(page);
            }
            ContextMenuAction::ToggleLyrics => self.island_state.toggle_lyrics(),
            ContextMenuAction::TriggerSnip => system::snip::trigger_screen_snip(),
            ContextMenuAction::StartColorPicker => self.trigger_color_picker_async(),
            ContextMenuAction::ToggleMicMute => {
                if let Some(muted) = system::privacy::toggle_default_mic_mute() {
                    self.island_state.privacy.mic_muted = muted;
                }
            }
            ContextMenuAction::SetDisplayFollow => {
                self.display_manager.set_target(DisplayTarget::FollowCursor);
                let _ = self.tx.send(AppEvent::DisplayCursorMoved);
            }
            ContextMenuAction::SetDisplayMonitor(idx) => {
                self.display_manager.set_target(DisplayTarget::Specific(idx));
                self.window.move_to_monitor_index(idx);
            }
            ContextMenuAction::SetShape(shape) => self.island_state.set_shape(shape),
            ContextMenuAction::SetTheme(theme) => self.island_state.set_glass_theme(theme),
            ContextMenuAction::ToggleTheme => self.island_state.toggle_glass_theme(),
            ContextMenuAction::SaveScreenshot => {
                let pixels = self.pixel_buffer.data.clone();
                let w = self.pixel_buffer.width;
                let h = self.pixel_buffer.height;
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    if let Some(path) = system::screenshot::save_island_screenshot(&pixels, w, h) {
                        system::shelf::enqueue_shelf_image_file(tx, path, false);
                    }
                });
            }
            ContextMenuAction::RefreshWeather => {
                if let Some(wm) = &self.weather_manager {
                    wm.trigger_refresh();
                    self.island_state.show_banner(
                        "Weather".to_string(),
                        "Refreshing Weather".to_string(),
                        "Fetching live forecast for current location...".to_string(),
                    );
                }
            }
            ContextMenuAction::ResetWeatherLocation => {
                if let Some(wm) = &self.weather_manager {
                    wm.clear_manual_location();
                    self.island_state.show_banner(
                        "Weather".to_string(),
                        "Auto Location Enabled".to_string(),
                        "Detecting weather for current location...".to_string(),
                    );
                }
            }
            ContextMenuAction::OpenGitHub => {
                std::thread::spawn(|| {
                    let _ = Command::new("xdg-open")
                        .arg("https://github.com/Sarashinaa/NotDynamicIsland")
                        .spawn();
                });
            }
            ContextMenuAction::ExitApp => {
                self.window.set_exit(true);
            }
            ContextMenuAction::OpenSubmenu(_) => {}
        }
        self.wake_animation();
    }

    fn trigger_color_picker_async(&mut self) {
        let tx = self.tx.clone();
        self.island_state.show_banner(
            "Eyedropper".to_string(),
            "Color Picker Active".to_string(),
            "Click anywhere on screen to copy hex color".to_string(),
        );
        std::thread::spawn(move || {
            if let Some(c) = system::color_picker::ScreenColor::pick_interactive() {
                c.copy_to_clipboard();
                let _ = tx.send(AppEvent::NotificationArrived(system::ToastNotificationPayload {
                    app_name: "Eyedropper".to_string(),
                    title: format!("Copied {}", c.hex()),
                    message: c.rgb_string(),
                }));
            }
        });
    }

    fn submit_assistant_prompt(&mut self) {
        if let Some(prompt) = self.island_state.assistant.commit_prompt() {
            if !handle_assistant_local_command(&prompt, self) {
                let history: Vec<system::assistant::ChatMessage> =
                    if self.island_state.assistant.messages.len() > 1 {
                        let all = &self.island_state.assistant.messages;
                        let count = all.len() - 1;
                        let start = count.saturating_sub(6);
                        all[start..count].to_vec()
                    } else {
                        Vec::new()
                    };
                self.assistant_manager
                    .submit_prompt(prompt, history, self.tx.clone());
            }
        }
    }

    fn handle_vwheel(&mut self, delta: i32, mouse_x: f32, mouse_y: f32) {
        let cur_x = self.springs.x.current;
        let cur_y = self.springs.y.current;
        let cur_w = self.springs.width.current;
        let is_shift = self.window.shift_held();

        macro_rules! do_page_nav {
            ($d:expr) => {
                self.island_state.vwheel_accum += $d;
                if self.island_state.vwheel_accum.abs() >= 120 {
                    let forward = self.island_state.vwheel_accum < 0;
                    self.island_state.vwheel_accum = 0;
                    if matches!(self.island_state.mode, IslandMode::Resting | IslandMode::Closed) {
                        self.island_state.on_mouse_enter();
                    }
                    self.island_state.navigate_page_clamped(forward);
                    if self.island_state.active_page == ExpandedPage::Weather && self.island_state.weather.is_stale() {
                        if let Some(wm) = &self.weather_manager { wm.trigger_refresh(); }
                    }
                    self.wake_animation();
                }
            };
        }

        if is_shift {
            do_page_nav!(delta);
            return;
        }

        match self.island_state.mode {
            IslandMode::Expanded(ExpandedPage::ToDo) => {
                let over_list = mouse_x >= cur_x + 28.0
                    && mouse_x <= cur_x + 270.0
                    && mouse_y >= cur_y + 48.0
                    && mouse_y <= cur_y + 152.0;
                if over_list {
                    self.island_state.vwheel_accum += delta;
                    if self.island_state.vwheel_accum.abs() >= 60 {
                        if self.island_state.vwheel_accum > 0 {
                            self.island_state.todo.scroll_up();
                        } else {
                            self.island_state.todo.scroll_down();
                        }
                        self.island_state.vwheel_accum = 0;
                        self.wake_animation();
                    }
                } else {
                    do_page_nav!(delta);
                }
            }
            IslandMode::Expanded(ExpandedPage::Calendar) => {
                let over_grid = mouse_x >= cur_x + 28.0
                    && mouse_x <= cur_x + 226.0
                    && mouse_y >= cur_y + 48.0
                    && mouse_y <= cur_y + 152.0;
                if over_grid {
                    self.island_state.vwheel_accum += delta;
                    if self.island_state.vwheel_accum.abs() >= 80 {
                        if self.island_state.vwheel_accum > 0 {
                            self.island_state.calendar.prev_month();
                        } else {
                            self.island_state.calendar.next_month();
                        }
                        self.island_state.vwheel_accum = 0;
                        self.wake_animation();
                    }
                } else {
                    do_page_nav!(delta);
                }
            }
            IslandMode::Expanded(ExpandedPage::Assistant) => {
                let input_rect = LayoutManager::assistant_input_rect(cur_x, cur_y, cur_w);
                let resp_rect = LayoutManager::assistant_card_rect(cur_x, cur_y, cur_w);
                if input_rect.contains(mouse_x, mouse_y) {
                    if delta > 0 {
                        self.island_state.assistant.scroll_input_left();
                    } else {
                        self.island_state.assistant.scroll_input_right();
                    }
                    self.wake_animation();
                } else if resp_rect.contains(mouse_x, mouse_y) {
                    let max_text_w = LayoutManager::assistant_response_max_w(cur_w);
                    let lines = LayoutManager::wrap_text_lines(
                        &self.island_state.assistant.last_response,
                        max_text_w,
                        &self.text_renderer,
                        LayoutManager::ASSISTANT_BODY_FONT_SIZE,
                        160,
                    );
                    let max_s = lines.len().saturating_sub(LayoutManager::ASSISTANT_VISIBLE_LINES);
                    self.island_state.assistant.max_scroll = max_s;
                    if max_s > 0 {
                        self.island_state.vwheel_accum += delta;
                        if self.island_state.vwheel_accum.abs() >= 45 {
                            if self.island_state.vwheel_accum > 0 {
                                self.island_state.assistant.scroll_up();
                            } else {
                                self.island_state.assistant.scroll_down();
                            }
                            self.island_state.vwheel_accum = 0;
                            self.wake_animation();
                        }
                    } else {
                        do_page_nav!(delta);
                    }
                } else {
                    do_page_nav!(delta);
                }
            }
            IslandMode::Lyrics => {
                if mouse_x >= cur_x + 230.0 {
                    self.island_state.scroll_lyrics(delta as f32);
                    self.wake_animation();
                } else {
                    do_page_nav!(delta);
                }
            }
            _ => {
                do_page_nav!(delta);
            }
        }
    }

    fn handle_hwheel(&mut self, delta: i32) {
        self.island_state.wheel_accum += delta;
        if self.island_state.wheel_accum.abs() >= 80 {
            let forward = self.island_state.wheel_accum < 0;
            self.island_state.wheel_accum = 0;
            if matches!(self.island_state.mode, IslandMode::Resting | IslandMode::Closed) {
                self.island_state.on_mouse_enter();
            }
            self.island_state.navigate_page_clamped(forward);
            if self.island_state.active_page == ExpandedPage::Weather && self.island_state.weather.is_stale() {
                if let Some(wm) = &self.weather_manager { wm.trigger_refresh(); }
            }
            self.wake_animation();
        }
    }

    fn handle_key_press(
        &mut self,
        keysym: Keysym,
        utf8: Option<String>,
        mods: smithay_client_toolkit::seat::keyboard::Modifiers,
    ) {
        if self.context_menu.is_open && keysym == Keysym::Escape {
            self.context_menu.close();
            self.wake_animation();
            return;
        }

        let is_todo = self.island_state.todo.is_input_active;
        let is_cal = self.island_state.calendar.is_input_active;
        let is_asst = self.island_state.assistant.is_input_active;
        if !is_todo && !is_cal && !is_asst {
            return;
        }

        if keysym == Keysym::Escape {
            self.island_state.todo.cancel_input();
            self.island_state.calendar.cancel_input();
            self.island_state.assistant.is_input_active = false;
            self.wake_animation();
            return;
        }

        if keysym == Keysym::Return || keysym == Keysym::KP_Enter {
            if is_todo {
                self.island_state.todo.commit_input();
                self.island_state.todo.is_input_active = false;
            } else if is_cal {
                self.island_state.calendar.commit_input();
            } else if is_asst {
                self.submit_assistant_prompt();
            }
            self.wake_animation();
            return;
        }

        let ctrl = mods.ctrl;
        let shift = mods.shift;
        let cur_w = self.springs.width.current;
        let tr = &self.text_renderer;

        let active_input: Option<(&mut ui::TextInput, f32, f32, f32)> = if is_todo {
            Some((&mut self.island_state.todo.input, 10.0, LayoutManager::todo_input_visible_w(), 12.0))
        } else if is_cal {
            Some((&mut self.island_state.calendar.input, 10.0, LayoutManager::calendar_input_visible_w(cur_w), 12.0))
        } else if is_asst {
            Some((&mut self.island_state.assistant.input, LayoutManager::ASSISTANT_INPUT_FONT_SIZE, LayoutManager::assistant_input_visible_w(cur_w), 16.0))
        } else {
            None
        };

        if let Some((input, font_sz, vis_w, margin)) = active_input {
            if ctrl {
                match keysym {
                    Keysym::a | Keysym::A => input.select_all(),
                    Keysym::c | Keysym::C => {
                        if let Some(sel) = input.selected_text() {
                            self.last_clipboard_self_text = sel.clone();
                            system::shelf::copy_text_to_clipboard(&sel);
                        }
                    }
                    Keysym::x | Keysym::X => {
                        if let Some(sel) = input.selected_text() {
                            self.last_clipboard_self_text = sel.clone();
                            system::shelf::copy_text_to_clipboard(&sel);
                            input.delete_selection();
                        }
                    }
                    Keysym::v | Keysym::V => {
                        if let Ok(out) = Command::new("wl-paste").arg("--no-newline").output() {
                            if out.status.success() {
                                let txt = String::from_utf8_lossy(&out.stdout).to_string();
                                input.insert_text(&txt);
                            }
                        }
                    }
                    Keysym::Left => input.move_word_left(shift),
                    Keysym::Right => input.move_word_right(shift),
                    _ => {}
                }
            } else {
                match keysym {
                    Keysym::BackSpace => input.backspace(),
                    Keysym::Delete => input.delete(),
                    Keysym::Left => input.move_left(shift),
                    Keysym::Right => input.move_right(shift),
                    Keysym::Home => input.move_home(shift),
                    Keysym::End => input.move_end(shift),
                    _ => {
                        if let Some(text) = utf8 {
                            for ch in text.chars() {
                                if !ch.is_control() {
                                    input.insert_char(ch);
                                }
                            }
                        }
                    }
                }
            }
            input.update_scroll(tr, font_sz, false, vis_w, margin);
            self.wake_animation();
        }
    }

    fn tick_and_render(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().min(0.05);
        self.last_tick = now;
        self.island_state.anim_time += dt;

        // Advance playback progress while playing
        if self.island_state.media_info.is_playing {
            self.island_state.media_progress_accum += dt;
            if self.island_state.media_progress_accum >= 1.0 {
                let full_secs = self.island_state.media_progress_accum.floor() as u32;
                self.island_state.media_progress_accum -= full_secs as f32;
                if self.island_state.media_info.duration_secs > 0 {
                    self.island_state.media_info.position_secs =
                        (self.island_state.media_info.position_secs + full_secs)
                            .min(self.island_state.media_info.duration_secs);
                }
            }
        }

        if self.island_state.active_call.is_active {
            self.island_state.active_call.duration_accum += dt;
            if self.island_state.active_call.duration_accum >= 1.0 {
                let full_secs = self.island_state.active_call.duration_accum.floor() as u32;
                self.island_state.active_call.duration_accum -= full_secs as f32;
                self.island_state.active_call.duration_secs += full_secs;
            }
        }

        if let Some(system::timer::TimerEvent::Completed(mode)) =
            self.island_state.focus_timer.tick(now)
        {
            let msg = match mode {
                system::timer::TimerMode::Focus => "Focus session complete! Take a break.".to_string(),
                system::timer::TimerMode::ShortBreak | system::timer::TimerMode::LongBreak => {
                    "Break finished! Ready to focus.".to_string()
                }
                system::timer::TimerMode::Stopwatch => "Stopwatch stopped.".to_string(),
            };
            self.island_state
                .show_notification(ui::NotificationKind::TimerCompleted { message: msg }, 4500);
        }

        if self.island_state.check_timeouts() {
            self.settled_since = None;
        }

        // Keyboard interactivity management: only grab keyboard when an input box is focused
        let needs_kbd = self.island_state.todo.is_input_active
            || self.island_state.calendar.is_input_active
            || self.island_state.assistant.is_input_active
            || self.context_menu.is_open;
        self.window.set_keyboard_interactive(needs_kbd);

        // Follow cursor across multi-monitor setups periodically when in FollowCursor mode
        if self.display_manager.target == DisplayTarget::FollowCursor
            && self.window.monitor_count() > 1
            && now.duration_since(self.last_follow_cursor_check) >= Duration::from_millis(300)
        {
            self.last_follow_cursor_check = now;
            if let Some(idx) = self
                .window
                .query_x11_cursor_monitor()
                .or_else(|| self.display_manager.get_cursor_monitor_index())
            {
                self.window.move_to_monitor_index(idx);
            }
        }

        // Poll Noctalia theme file mtime every ~1.2s when Noctalia palette is active
        if self.island_state.glass_theme == GlassTheme::Noctalia
            && now.duration_since(self.last_noctalia_check) >= Duration::from_millis(1200)
        {
            self.last_noctalia_check = now;
            if self.island_state.noctalia.check_hot_reload() {
                let target = if self.island_state.noctalia.is_light { 0.0 } else { 1.0 };
                self.island_state.theme_spring.set_target(target);
            }
        }

        // Compute target geometry & advance spring simulation
        let (tx, ty, tw, th, tr) = self
            .layout
            .compute_target_geometry(CANVAS_W as f32, &self.island_state);
        self.springs.set_target(tx, ty, tw, th, tr, 1.0);

        let is_spring_moving = self.springs.update(dt);
        let is_theme_moving = self.island_state.theme_spring.update(dt);
        let is_sub_notif_moving = self.island_state.sub_notif_spring.update(dt);
        let is_dock_moving = self.island_state.dock_pos.update(dt);

        // Lyrics smooth scroll
        let lyrics = self
            .media_ctrl
            .as_ref()
            .map(|m| m.get_lyrics())
            .unwrap_or_default();
        if let Some(until) = self.island_state.lyrics_manual_until {
            if now >= until {
                self.island_state.lyrics_manual_until = None;
            }
        }
        if self.island_state.lyrics_manual_until.is_none() {
            self.island_state.lyrics_manual_scroll +=
                (0.0 - self.island_state.lyrics_manual_scroll) * (dt * 6.0).min(1.0);
        }
        let playback_time = self.island_state.get_current_playback_time();
        let active_idx = lyrics.get_active_index(playback_time);
        let lyric_layouts = LayoutManager::compute_lyric_layouts(
            &self.text_renderer,
            &lyrics,
            304.0,
            self.island_state.show_romaji,
        );
        let active_y = LayoutManager::get_lyric_target_y(&lyric_layouts, active_idx);
        let max_scroll = lyric_layouts.last().map(|l| l.y_offset).unwrap_or(0.0);
        let bounded_target = (active_y + self.island_state.lyrics_manual_scroll).clamp(0.0, max_scroll);
        self.island_state.lyrics_manual_scroll = bounded_target - active_y;
        let lyric_dist = (bounded_target - self.island_state.lyrics_scroll_y).abs();
        self.island_state.lyrics_scroll_y +=
            (bounded_target - self.island_state.lyrics_scroll_y) * (dt * 12.0).min(1.0);

        // Safe masked backdrop synchronization:
        // NEVER capture while animating, while context menu is open, or while expanded over the capture zone
        // (unless we haven't captured any initial frame yet).
        let is_animating_kinetics =
            is_spring_moving || is_theme_moving || is_sub_notif_moving || is_dock_moving;
        let is_small_pill = matches!(self.island_state.mode, IslandMode::Resting | IslandMode::Closed);
        let allow_capture = !is_animating_kinetics
            && !self.context_menu.is_open
            && (is_small_pill || !self.backdrop.has_capture);

        if allow_capture {
            let interval = if self.desktop_context_dirty || !self.backdrop.has_capture {
                Duration::from_millis(0)
            } else {
                Duration::from_millis(1500)
            };
            if now.duration_since(self.last_backdrop_capture) >= interval {
                self.desktop_context_dirty = false;
                self.window.request_backdrop_capture();
                self.last_backdrop_capture = now;
            }
        }

        // Render frame
        self.pixel_buffer.clear();
        let cursor_pos = Some(self.window.last_pointer_pos());
        let active_backdrop = if self.backdrop.has_capture {
            Some(&self.backdrop)
        } else {
            None
        };
        self.layout.render(
            &mut self.pixel_buffer,
            &self.text_renderer,
            &self.springs,
            &self.island_state,
            &lyrics,
            cursor_pos,
            active_backdrop,
        );

        let is_manual_loc = self
            .weather_manager
            .as_ref()
            .map(|wm| wm.is_manual_location())
            .unwrap_or(false);
        self.context_menu.render(
            &mut self.pixel_buffer,
            &self.text_renderer,
            &self.island_state,
            self.display_manager.target,
            &self.display_manager.monitors,
            is_manual_loc,
            cursor_pos,
        );

        // Record currently drawn island rect so next resting screencopy masks out our own pixels cleanly
        let cur_x = self.springs.x.current;
        let cur_y = self.springs.y.current;
        let cur_w = self.springs.width.current;
        let cur_h = self.springs.height.current;
        self.last_island_rect = Some((cur_x, cur_y, cur_w, cur_h));

        // Update surgical click-through input region
        let r_top = self.springs.corner_radius.current.min(cur_w * 0.5).min(cur_h * 0.5);
        let margin = 6.0;
        let min_y = if cur_y > 2.0 { (cur_y - margin) as i32 } else { 0 };
        let mut input_rects = vec![(
            (cur_x - r_top - margin).max(0.0) as i32,
            min_y,
            (cur_w + r_top * 2.0 + margin * 2.0) as i32,
            ((cur_y + cur_h + margin) as i32 - min_y).max(1),
        )];
        if let Some(sub) = &self.island_state.sub_notification {
            let p = self.island_state.sub_notif_spring.current;
            if p > 0.3 && !sub.is_dismissing {
                let sub_w = 340.0 + (400.0 - 340.0) * p.min(1.0);
                let sub_x = (CANVAS_W as f32 - sub_w) * 0.5;
                let sub_y = (cur_y + cur_h + 8.0) - (1.0 - p.min(1.0)) * 18.0;
                input_rects.push((
                    (sub_x - margin).max(0.0) as i32,
                    (sub_y - margin).max(0.0) as i32,
                    (sub_w + margin * 2.0) as i32,
                    (44.0 + margin * 2.0) as i32,
                ));
            }
        }
        if self.context_menu.is_open {
            input_rects.extend_from_slice(&self.context_menu.bounds);
        }
        self.window.update_input_region(&input_rects);
        self.window.present_buffer(&self.pixel_buffer.data);

        // Busy check for adaptive frame pacing & 0% idle CPU
        let is_busy = is_spring_moving
            || is_theme_moving
            || is_sub_notif_moving
            || is_dock_moving
            || self.island_state.sub_notification.is_some()
            || self.island_state.is_dragging_slider
            || self.island_state.todo.is_input_active
            || self.island_state.calendar.is_input_active
            || self.island_state.assistant.is_input_active
            || self.island_state.assistant.is_thinking
            || self.island_state.focus_timer.is_running
            || self.island_state.active_call.is_active
            || self.context_menu.is_open
            || lyric_dist > 0.05
            || self.island_state.lyrics_manual_scroll.abs() > 0.05
            || self.island_state.unhover_deadline.is_some()
            || matches!(self.island_state.mode, IslandMode::Notification(_))
            || (self.island_state.media_info.is_playing
                && matches!(
                    self.island_state.mode,
                    IslandMode::Closed | IslandMode::Expanded(ExpandedPage::Music) | IslandMode::Lyrics
                ));

        if now.duration_since(self.last_trim) > Duration::from_secs(10) {
            self.last_trim = now;
            trim_working_set();
        }

        if !is_busy {
            self.is_animating = false;
            if self.settled_since.is_none() {
                self.settled_since = Some(now);
            } else if let Some(st) = self.settled_since {
                if now - st > Duration::from_millis(500) {
                    trim_working_set();
                }
            }
        } else {
            self.settled_since = None;
            self.is_animating = true;
        }
        self.needs_render = false;
    }

    /// Lightweight idle housekeeping (no framebuffer clear or SHM buffer commit unless state actually changes).
    fn tick_idle_housekeeping(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().min(1.0);
        self.last_tick = now;

        if self.island_state.media_info.is_playing {
            self.island_state.media_progress_accum += dt;
            if self.island_state.media_progress_accum >= 1.0 {
                let full_secs = self.island_state.media_progress_accum.floor() as u32;
                self.island_state.media_progress_accum -= full_secs as f32;
                if self.island_state.media_info.duration_secs > 0 {
                    self.island_state.media_info.position_secs =
                        (self.island_state.media_info.position_secs + full_secs)
                            .min(self.island_state.media_info.duration_secs);
                }
                self.needs_render = true;
            }
        }

        if self.island_state.check_timeouts() {
            self.wake_animation();
        }

        if self.island_state.glass_theme == GlassTheme::Noctalia
            && now.duration_since(self.last_noctalia_check) >= Duration::from_millis(1200)
        {
            self.last_noctalia_check = now;
            if self.island_state.noctalia.check_hot_reload() {
                let target = if self.island_state.noctalia.is_light { 0.0 } else { 1.0 };
                self.island_state.theme_spring.set_target(target);
                self.wake_animation();
            }
        }

        if matches!(self.island_state.mode, IslandMode::Resting | IslandMode::Closed)
            && !self.context_menu.is_open
        {
            let interval = if self.desktop_context_dirty || !self.backdrop.has_capture {
                Duration::from_millis(0)
            } else {
                Duration::from_millis(1500)
            };
            if now.duration_since(self.last_backdrop_capture) >= interval {
                self.desktop_context_dirty = false;
                self.window.request_backdrop_capture();
                self.last_backdrop_capture = now;
            }
        }

        if now.duration_since(self.last_trim) > Duration::from_secs(10) {
            self.last_trim = now;
            trim_working_set();
        }
    }
}

/// Passive 0%-CPU compositor event watcher (Hyprland event socket2) so we never spawn `hyprctl` per frame.
fn start_desktop_context_watcher(tx: Sender<AppEvent>) {
    let sig = match std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
        Ok(s) if !s.is_empty() => s,
        _ => return,
    };
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let sock_path = PathBuf::from(runtime_dir)
        .join("hypr")
        .join(sig)
        .join(".socket2.sock");
    if !sock_path.exists() {
        return;
    }
    std::thread::Builder::new()
        .name("HyprlandSocket2Watcher".to_string())
        .spawn(move || {
            let Ok(stream) = UnixStream::connect(&sock_path) else {
                return;
            };
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line.starts_with("activewindow>>") || line.starts_with("workspace>>") {
                    let _ = tx.send(AppEvent::DesktopContextChanged);
                } else if line.starts_with("focusedmon>>") {
                    let _ = tx.send(AppEvent::DesktopContextChanged);
                    let _ = tx.send(AppEvent::DisplayCursorMoved);
                }
                line.clear();
            }
        })
        .ok();
}

fn copy_shelf_item_to_clipboard(
    item: &system::shelf::ShelfItem,
    state: &mut IslandState,
    last_self_text: &mut String,
) {
    match &item.kind {
        system::shelf::ShelfItemKind::File(path) => {
            if system::shelf::is_image_file(path) {
                system::shelf::copy_image_file_to_clipboard(path);
                state.show_banner(
                    "Shelf".to_string(),
                    "Gambar Disalin ke Clipboard".to_string(),
                    item.name.clone(),
                );
            } else {
                system::shelf::copy_file_to_clipboard_uri(path);
                state.show_banner(
                    "Shelf".to_string(),
                    "File Disalin ke Clipboard".to_string(),
                    item.name.clone(),
                );
            }
        }
        system::shelf::ShelfItemKind::Text(text) => {
            *last_self_text = text.clone();
            system::shelf::copy_text_to_clipboard(text);
            state.show_banner(
                "Shelf".to_string(),
                "Teks Disalin ke Clipboard".to_string(),
                item.name.clone(),
            );
        }
    }
}

fn extract_todo_intent(lower: &str, original: &str) -> Option<String> {
    let mut cleaned_lower = lower.trim();
    for polite in ["tolong ", "bisa ", "coba ", "minta tolong "] {
        if cleaned_lower.starts_with(polite) {
            cleaned_lower = &cleaned_lower[polite.len()..];
        }
    }

    let prefixes = [
        "tambahin to-do list ", "tambah to-do list ", "tambahin todo list ", "tambah todo list ",
        "tambahin to-do ", "tambah to-do ", "tambahin todo ", "tambah todo ",
        "tambahin tugas ", "tambah tugas ", "catat to-do ", "catat todo ", "catat tugas ", "catat: ",
        "ingetin saya untuk ", "ingetin saya ", "ingatkan saya untuk ", "ingatkan saya ",
        "ingetin ", "ingatkan ", "add todo ", "add task ", "todo: ", "todo ", "to-do ",
    ];

    for prefix in prefixes {
        if cleaned_lower.starts_with(prefix) {
            let offset = lower.len() - cleaned_lower.len() + prefix.len();
            if offset <= original.len() {
                let mut task = original[offset..].trim().to_string();
                for suffix in [" dong", " ya", " yaa", " pls", " please"] {
                    if task.to_lowercase().ends_with(suffix) {
                        task.truncate(task.len() - suffix.len());
                        task = task.trim().to_string();
                    }
                }
                if !task.is_empty() {
                    let mut chars = task.chars();
                    let capitalized = match chars.next() {
                        None => String::new(),
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    };
                    return Some(capitalized);
                }
            }
        }
    }
    None
}

fn extract_timer_intent(lower: &str) -> Option<u32> {
    if !lower.contains("timer") && !lower.contains("fokus") && !lower.contains("pomodoro") {
        return None;
    }
    let is_command = lower.starts_with("timer")
        || lower.contains("pasang")
        || lower.contains("setel")
        || lower.contains("set ")
        || lower.contains("bikin")
        || lower.contains("buat")
        || lower.contains("mulai")
        || lower.contains("nyalakan");
    if !is_command {
        return None;
    }
    for w in lower.split_whitespace() {
        let clean: String = w.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(num) = clean.parse::<u32>() {
            if (1..=180).contains(&num) {
                return Some(num);
            }
        }
    }
    None
}

fn handle_assistant_local_command(prompt: &str, app: &mut App) -> bool {
    let lower = prompt.trim().to_lowercase();
    if lower == "clear" || lower == "bersihkan" || lower == "hapus chat" {
        app.island_state.assistant.clear();
        return true;
    }

    if let Some(mode) = system::music::extract_music_player_config_intent(prompt) {
        if system::music::save_music_browser_mode(&mode) {
            let reply = match &mode {
                system::music::MusicBrowserMode::Default => {
                    "Pemutar musik dikembalikan ke browser default sistem.".to_string()
                }
                system::music::MusicBrowserMode::Browser { app_mode: true, .. } => format!(
                    "Pemutar musik diatur ke {} (1 jendela, tanpa tab menumpuk).",
                    mode.display_label()
                ),
                system::music::MusicBrowserMode::Browser { app_mode: false, .. } => {
                    format!("Pemutar musik diatur ke {}.", mode.display_label())
                }
            };
            app.island_state.assistant.set_action_done(reply, 5);
        }
        return true;
    }

    if let Some(req) = system::music::extract_play_music_intent(prompt) {
        let status_label = match req.platform {
            system::music::MusicPlatform::Spotify => format!("Membuka \"{}\" di Spotify", req.query),
            _ => format!("Mencari \"{}\" di {}", req.query, req.platform.display_name()),
        };
        app.island_state.assistant.set_thinking_status(status_label);
        system::music::play_music_async(req, Some(app.tx.clone()));
        return true;
    }

    if let Some(intent) = system::app_launcher::extract_launch_intent(prompt) {
        match intent {
            system::app_launcher::AppLaunchIntent::OpenApp { name, friendly_name } => {
                system::app_launcher::launch_or_activate_app_async(name);
                app.island_state
                    .assistant
                    .set_action_done(format!("Berhasil membuka {}.", friendly_name), 5);
                return true;
            }
            system::app_launcher::AppLaunchIntent::OpenBrowserProfile { browser, profile } => {
                system::app_launcher::launch_browser_profile_async(browser.clone(), profile.clone());
                app.island_state.assistant.set_action_done(
                    format!("Berhasil membuka {} (Profil: \"{}\").", browser, profile),
                    5,
                );
                return true;
            }
            system::app_launcher::AppLaunchIntent::OpenExplorer { path } => {
                let resolved = system::app_launcher::resolve_folder_path(&path);
                if resolved.exists() {
                    system::app_launcher::open_explorer_path_async(resolved.to_string_lossy().to_string());
                    app.island_state
                        .assistant
                        .set_action_done(format!("Folder {} dibuka.", resolved.display()), 5);
                } else {
                    app.island_state.assistant.set_action_error(
                        format!("[!] Folder \"{}\" tidak ditemukan.", path),
                        6,
                    );
                }
                return true;
            }
            system::app_launcher::AppLaunchIntent::CreateNewFile { folder, filename } => {
                match system::app_launcher::create_and_open_new_text_file(&folder, Some(&filename)) {
                    Ok(p) => app.island_state.assistant.set_action_done(
                        format!("File baru dibuat:\n\"{}\"", p.display()),
                        5,
                    ),
                    Err(e) => app.island_state.assistant.set_action_error(format!("[!] {}", e), 6),
                }
                return true;
            }
            system::app_launcher::AppLaunchIntent::LockWorkstation => {
                system::app_launcher::lock_workstation();
                app.island_state
                    .assistant
                    .set_action_done("Layar dikunci.".to_string(), 5);
                return true;
            }
        }
    }

    if lower == "snip" || lower == "screenshot" || lower.contains("screenshot") || lower.contains("tangkapan layar") {
        system::snip::trigger_screen_snip();
        app.island_state
            .assistant
            .set_action_done("Screen snip dimulai!".to_string(), 5);
        return true;
    }

    if matches!(lower.as_str(), "mute" | "mic" | "unmute")
        || lower.contains("matiin mic")
        || lower.contains("matikan mic")
        || lower.contains("mute mikrofon")
    {
        if let Some(muted) = system::privacy::toggle_default_mic_mute() {
            app.island_state.privacy.mic_muted = muted;
            let status = if muted { "Dimatikan (Muted)" } else { "Dinyalakan (Unmuted)" };
            app.island_state
                .assistant
                .set_action_done(format!("Mikrofon {}", status), 5);
            return true;
        }
    }

    if let Some(task) = extract_todo_intent(&lower, prompt) {
        app.island_state.todo.add(task.clone());
        app.island_state
            .assistant
            .set_action_done(format!("Tugas dicatat ke To-Do List:\n\"{}\"", task), 5);
        return true;
    }

    if let Some(mins) = extract_timer_intent(&lower) {
        let clamped = mins.clamp(1, 180);
        app.island_state.focus_timer.set_duration_mins(clamped);
        if !app.island_state.focus_timer.is_running {
            app.island_state.focus_timer.toggle();
        }
        app.island_state
            .assistant
            .set_action_done(format!("Focus Timer dinyalakan selama {} menit!", clamped), 5);
        return true;
    }

    let trimmed_prompt = prompt.trim();
    if matches!(
        lower.as_str(),
        "lokasi auto" | "reset lokasi" | "lokasi otomatis" | "auto lokasi" | "weather auto"
    ) {
        if let Some(wm) = &app.weather_manager {
            wm.clear_manual_location();
        }
        app.island_state
            .assistant
            .set_action_done("Lokasi cuaca dikembalikan ke deteksi otomatis.".to_string(), 5);
        return true;
    }
    for prefix in [
        "set lokasi ", "ganti lokasi ", "ubah lokasi ", "pin lokasi ",
        "lokasi cuaca ", "set city ", "weather city ",
    ] {
        if trimmed_prompt
            .get(..prefix.len())
            .map(|s| s.eq_ignore_ascii_case(prefix))
            .unwrap_or(false)
        {
            let target = trimmed_prompt[prefix.len()..].trim();
            if !target.is_empty() {
                if let Some(wm) = &app.weather_manager {
                    if system::weather::is_auto_location_keyword(target) {
                        wm.clear_manual_location();
                    } else {
                        wm.set_manual_location(target);
                    }
                }
                app.island_state
                    .assistant
                    .set_action_done(format!("Lokasi cuaca diatur ke {}.", target), 5);
                return true;
            }
        }
    }

    if lower == "weather" || lower == "cuaca" || lower.contains("cek cuaca") {
        if let Some(wm) = &app.weather_manager {
            wm.trigger_refresh();
        }
        let temp = app.island_state.weather.temperature.round() as i32;
        let cond = app.island_state.weather.condition_text();
        let city = &app.island_state.weather.city;
        app.island_state
            .assistant
            .set_action_done(format!("Cuaca saat ini {}°C, {} di {}.", temp, cond, city), 0);
        return true;
    }

    false
}

fn process_assistant_actions(response: &str, app: &mut App) -> String {
    let mut clean_text = response.to_string();

    if let Some(start) = clean_text.find("[ACTION:TODO:") {
        if let Some(end) = clean_text[start..].find(']') {
            let task = clean_text[start + 13..start + end].trim().to_string();
            if !task.is_empty() {
                app.island_state.todo.add(task.clone());
                app.island_state.show_banner("To-Do List".into(), "Tugas Dicatat".into(), task);
            }
            clean_text.replace_range(start..start + end + 1, "");
        }
    }
    if let Some(start) = clean_text.find("[ACTION:TIMER:") {
        if let Some(end) = clean_text[start..].find(']') {
            if let Ok(mins) = clean_text[start + 14..start + end].trim().parse::<u32>() {
                let clamped = mins.clamp(1, 180);
                app.island_state.focus_timer.set_duration_mins(clamped);
                if !app.island_state.focus_timer.is_running {
                    app.island_state.focus_timer.toggle();
                }
            }
            clean_text.replace_range(start..start + end + 1, "");
        }
    }
    if let Some(start) = clean_text.find("[ACTION:SNIP]") {
        system::snip::trigger_screen_snip();
        clean_text.replace_range(start..start + 13, "");
    }
    if let Some(start) = clean_text.find("[ACTION:MUTE]") {
        if let Some(muted) = system::privacy::toggle_default_mic_mute() {
            app.island_state.privacy.mic_muted = muted;
        }
        clean_text.replace_range(start..start + 13, "");
    }
    if let Some(start) = clean_text.find("[ACTION:WEATHER_CITY:") {
        if let Some(end) = clean_text[start..].find(']') {
            let target = clean_text[start + 21..start + end].trim().to_string();
            if let Some(wm) = &app.weather_manager {
                if system::weather::is_auto_location_keyword(&target) {
                    wm.clear_manual_location();
                } else {
                    wm.set_manual_location(&target);
                }
            }
            clean_text.replace_range(start..start + end + 1, "");
        }
    }
    if let Some(start) = clean_text.find("[ACTION:WEATHER]") {
        if let Some(wm) = &app.weather_manager {
            wm.trigger_refresh();
        }
        clean_text.replace_range(start..start + 16, "");
    }
    if let Some(start) = clean_text.find("[ACTION:OPEN:") {
        if let Some(end) = clean_text[start..].find(']') {
            let target = clean_text[start + 13..start + end].trim().to_string();
            if !target.is_empty() {
                system::app_launcher::launch_or_activate_app_async(target);
            }
            clean_text.replace_range(start..start + end + 1, "");
        }
    }
    if let Some(start) = clean_text.find("[ACTION:EXPLORER:") {
        if let Some(end) = clean_text[start..].find(']') {
            let path = clean_text[start + 17..start + end].trim().to_string();
            if !path.is_empty() {
                system::app_launcher::open_explorer_path_async(path);
            }
            clean_text.replace_range(start..start + end + 1, "");
        }
    }
    if let Some(start) = clean_text.find("[ACTION:PLAY_MUSIC:") {
        if let Some(end) = clean_text[start..].find(']') {
            let payload = clean_text[start + 19..start + end].trim();
            if let Some(req) = system::music::parse_action_play_music(payload) {
                system::music::play_music_async(req, None);
            }
            clean_text.replace_range(start..start + end + 1, "");
        }
    }
    if let Some(start) = clean_text
        .find("[ACTION:SYSTEM:LOCK]")
        .or_else(|| clean_text.find("[ACTION:LOCK]"))
    {
        let tag_len = if clean_text[start..].starts_with("[ACTION:SYSTEM:LOCK]") { 20 } else { 13 };
        system::app_launcher::lock_workstation();
        clean_text.replace_range(start..start + tag_len, "");
    }

    clean_text.trim().to_string()
}

fn ipc_socket_path() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("not_dynamic_island.sock")
}

fn setup_single_instance_and_ipc(toggle_requested: bool, tx: Sender<AppEvent>) -> bool {
    let sock_path = ipc_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock_path) {
        if toggle_requested {
            let _ = stream.write_all(b"TOGGLE_ASSISTANT");
        }
        return false; // Another instance is already running
    }
    let _ = std::fs::remove_file(&sock_path);
    if let Ok(listener) = UnixListener::bind(&sock_path) {
        std::thread::Builder::new()
            .name("IpcSocketListener".to_string())
            .spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let mut buf = [0u8; 64];
                    if let Ok(n) = stream.read(&mut buf) {
                        let cmd = String::from_utf8_lossy(&buf[..n]);
                        if cmd.trim() == "TOGGLE_ASSISTANT" {
                            let _ = tx.send(AppEvent::ToggleAssistantHotkey);
                        }
                    }
                }
            })
            .ok();
    }
    true
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("[PANIC] {}\n", info);
        eprintln!("{}", msg);
        let log_path = system::config_dir().join("crash.log");
        let _ = std::fs::write(log_path, msg);
    }));

    let toggle_flag = std::env::args().any(|a| a == "--toggle-assistant");
    let (app_tx, app_rx) = channel::channel::<AppEvent>();
    let (clip_tx, clip_rx) = channel::channel::<window::wayland::ClipboardAsyncEvent>();

    if !setup_single_instance_and_ipc(toggle_flag, app_tx.clone()) {
        if !toggle_flag {
            println!("[Main] Another instance of NotDynamicIsland is already running. Exiting.");
        }
        return;
    }

    enable_eco_qos();

    let mut event_loop: EventLoop<App> =
        EventLoop::try_new().expect("Failed to create calloop EventLoop");
    let loop_handle: LoopHandle<App> = event_loop.handle();

    let prefer_x11 = std::env::var("NDI_BACKEND")
        .map(|v| v.eq_ignore_ascii_case("x11"))
        .unwrap_or(false);
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some() && !prefer_x11;

    let mut wayland_src = None;
    let mut x11_fd = None;
    let window = if has_wayland {
        match Connection::connect_to_env() {
            Ok(conn) => match registry_queue_init(&conn) {
                Ok((globals, event_queue)) => {
                    let qh = event_queue.handle();
                    match WaylandWindowState::new(&globals, qh, clip_tx) {
                        Ok(wl) => {
                            wayland_src = Some((conn, event_queue));
                            WindowBackend::Wayland(wl)
                        }
                        Err(e) => {
                            eprintln!("[Main] Wayland init failed ({e}); falling back to X11...");
                            WindowBackend::X11(
                                X11WindowState::new().expect("Failed to initialize both Wayland and X11"),
                            )
                        }
                    }
                }
                Err(e) => {
                    eprintln!("[Main] Wayland registry failed ({e}); falling back to X11...");
                    WindowBackend::X11(
                        X11WindowState::new().expect("Failed to initialize both Wayland and X11"),
                    )
                }
            },
            Err(e) => {
                eprintln!("[Main] Wayland connect failed ({e}); falling back to X11...");
                WindowBackend::X11(
                    X11WindowState::new().expect("Failed to initialize both Wayland and X11"),
                )
            }
        }
    } else {
        WindowBackend::X11(
            X11WindowState::new().expect("Failed to connect to X11 display (DISPLAY unset?)"),
        )
    };
    if let WindowBackend::X11(ref x) = window {
        x11_fd = Some(x.raw_fd());
    }

    let mut island_state = IslandState::new();
    island_state.calendar.trigger_sync(app_tx.clone());

    let initial_w = 236.0;
    let initial_h = 32.0;
    let initial_r = 16.0;
    let initial_x = (CANVAS_W as f32 - initial_w) * 0.5;
    let initial_y = match island_state.shape {
        IslandShape::TopNotch => 0.0,
        IslandShape::FloatingPill => 8.0,
    };
    let springs = SpringRect::new(initial_x, initial_y, initial_w, initial_h, initial_r);

    let mut volume_listener = VolumeListener::new();
    if let Ok(()) = volume_listener.start(app_tx.clone()) {
        if let Some((vol, muted)) = volume_listener.get_current_volume() {
            island_state.volume_level = vol as f32;
            island_state.is_muted = muted;
        }
    }

    let media_ctrl = MediaController::new(app_tx.clone());
    media_ctrl.start();

    let mut power_listener = PowerListener::new();
    power_listener.start(app_tx.clone());

    let mut brightness_listener = BrightnessListener::new();
    brightness_listener.register(app_tx.clone());

    let mut notification_listener = NotificationListener::new();
    notification_listener.start(app_tx.clone());

    let mut keyboard_hook = KeyboardHook::new();
    keyboard_hook.start(app_tx.clone());

    let mut privacy_listener = PrivacyListener::new();
    privacy_listener.start(app_tx.clone());

    let mut network_listener = NetworkListener::new();
    network_listener.start(app_tx.clone());

    let mut screenshot_watcher = ScreenshotWatcher::new();
    screenshot_watcher.start(app_tx.clone());

    system::noctalia::watch_noctalia_files(app_tx.clone());
    start_desktop_context_watcher(app_tx.clone());

    let weather_manager = WeatherManager::new(app_tx.clone());
    let assistant_manager = AssistantManager::new();
    let display_manager = DisplayManager::new();

    let mut app = App {
        window,
        tx: app_tx,
        springs,
        island_state,
        layout: LayoutManager::new(),
        context_menu: ContextMenuState::new(),
        text_renderer: TextRenderer::new(),
        pixel_buffer: PixelBuffer::new(CANVAS_W, CANVAS_H),
        backdrop: BackdropBlur::new(CANVAS_W, CANVAS_H),
        last_backdrop_capture: Instant::now() - Duration::from_secs(10),
        last_island_rect: None,
        desktop_context_dirty: false,
        last_noctalia_check: Instant::now(),
        media_ctrl: Some(media_ctrl),
        _volume_listener: Some(volume_listener),
        _power_listener: Some(power_listener),
        _brightness_listener: Some(brightness_listener),
        _notification_listener: Some(notification_listener),
        _keyboard_hook: Some(keyboard_hook),
        _privacy_listener: Some(privacy_listener),
        _network_listener: Some(network_listener),
        _screenshot_watcher: Some(screenshot_watcher),
        weather_manager: Some(weather_manager),
        assistant_manager,
        display_manager,
        is_animating: true,
        needs_render: true,
        last_tick: Instant::now(),
        settled_since: None,
        last_trim: Instant::now(),
        last_clipboard_self_text: String::new(),
        last_follow_cursor_check: Instant::now(),
        last_caps_lock: None,
    };

    if let Some((conn, event_queue)) = wayland_src {
        let _ = loop_handle
            .insert_source(WaylandSource::new(conn, event_queue), |_, queue, app: &mut App| {
                if let WindowBackend::Wayland(ref mut w) = app.window {
                    queue.dispatch_pending(w)
                } else {
                    Ok(0)
                }
            })
            .expect("Failed to insert WaylandSource");
    } else if let Some(fd) = x11_fd {
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        let _ = loop_handle
            .insert_source(
                Generic::new(borrowed, Interest::READ, Mode::Level),
                |_, _, app: &mut App| {
                    app.process_window_events();
                    Ok(PostAction::Continue)
                },
            )
            .expect("Failed to insert X11 FD source");
    }

    let _ = loop_handle.insert_source(app_rx, |ev, _, app: &mut App| {
        if let channel::Event::Msg(msg) = ev {
            app.process_app_event(msg);
        }
    });

    let _ = loop_handle.insert_source(clip_rx, |ev, _, app: &mut App| {
        if let channel::Event::Msg(clip_ev) = ev {
            let wl_ev = match clip_ev {
                window::wayland::ClipboardAsyncEvent::Text(t) => WaylandAppEvent::ClipboardText(t),
                window::wayland::ClipboardAsyncEvent::Files(p) => WaylandAppEvent::ClipboardFiles(p),
                window::wayland::ClipboardAsyncEvent::Image(b) => WaylandAppEvent::ClipboardImage(b),
            };
            if let WindowBackend::Wayland(ref mut w) = app.window {
                w.events.push(wl_ev);
            }
            app.process_window_events();
        }
    });

    let _ = loop_handle.insert_source(Timer::from_duration(Duration::from_millis(8)), |_, _, app: &mut App| {
        app.process_window_events();
        if app.is_animating || app.needs_render {
            app.tick_and_render();
            TimeoutAction::ToDuration(app.current_anim_interval())
        } else {
            app.tick_idle_housekeeping();
            if app.is_animating || app.needs_render {
                app.tick_and_render();
                TimeoutAction::ToDuration(app.current_anim_interval())
            } else {
                TimeoutAction::ToDuration(Duration::from_millis(500))
            }
        }
    });

    trim_working_set();
    let backend_label = match &app.window {
        WindowBackend::Wayland(w) => match w.surface_mode {
            window::wayland::WaylandSurfaceMode::Layer { .. } => "Wayland (LayerShell)",
            window::wayland::WaylandSurfaceMode::Xdg { .. } => "Wayland (XdgShell fallback)",
        },
        WindowBackend::X11(_) => "X11 Overlay (RandR + XShape)",
    };
    println!("[NotDynamicIsland Linux] Started on {}.", backend_label);

    let loop_signal = event_loop.get_signal();
    while !app.window.should_exit() {
        if event_loop.dispatch(None, &mut app).is_err() {
            break;
        }
        app.process_window_events();
        if app.is_animating || app.needs_render {
            app.tick_and_render();
        }
        if app.window.should_exit() {
            loop_signal.stop();
        }
    }

    let _ = std::fs::remove_file(ipc_socket_path());
    system::shelf::cleanup_temp_shelf_snippet();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_natural_language_todo_extraction() {
        assert_eq!(
            extract_todo_intent("tambahin to-do list beli telur dan susu", "tambahin to-do list beli telur dan susu"),
            Some("Beli telur dan susu".to_string())
        );
        assert_eq!(
            extract_todo_intent("todo Beli kopi", "todo Beli kopi"),
            Some("Beli kopi".to_string())
        );
        assert_eq!(
            extract_todo_intent("siapa presiden pertama indonesia", "siapa presiden pertama indonesia"),
            None
        );
    }

    #[test]
    fn test_natural_language_timer_extraction() {
        assert_eq!(extract_timer_intent("timer 25"), Some(25));
        assert_eq!(extract_timer_intent("pasang timer 15 menit"), Some(15));
        assert_eq!(extract_timer_intent("mulai pomodoro 25 menit"), Some(25));
        assert_eq!(extract_timer_intent("berapa lama membuat kopi?"), None);
    }
}
