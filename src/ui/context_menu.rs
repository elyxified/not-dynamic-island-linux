//! Fluent Dark Context Menu rendered directly onto the Wayland PixelBuffer
//! Replicates every option & submenu of the Windows right-click menu cleanly with zero extra windows.

use crate::render::{
    draw_rounded_rect, draw_rounded_rect_stroke, draw_soft_shadow, Color, PixelBuffer, TextRenderer,
};
use crate::system::display::{DisplayTarget, MonitorInfo};
use crate::ui::layout::Rect;
use crate::ui::state::{ExpandedPage, GlassTheme, IslandMode, IslandShape, IslandState};

#[derive(Clone, Debug, PartialEq)]
pub enum ContextMenuAction {
    ToggleExpand,
    SelectPage(ExpandedPage),
    ToggleLyrics,
    TriggerSnip,
    StartColorPicker,
    ToggleMicMute,
    SetDisplayFollow,
    SetDisplayMonitor(usize),
    SetShape(IslandShape),
    SetTheme(GlassTheme),
    #[allow(dead_code)]
    ToggleTheme,
    SaveScreenshot,
    RefreshWeather,
    ResetWeatherLocation,
    OpenGitHub,
    ExitApp,
    OpenSubmenu(SubmenuKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmenuKind {
    Pages,
    Tools,
    Display,
    Shape,
    Theme,
}

#[derive(Clone, Debug)]
struct MenuRow {
    label: String,
    action: ContextMenuAction,
    is_separator_before: bool,
    has_submenu: Option<SubmenuKind>,
}

pub struct ContextMenuState {
    pub is_open: bool,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub open_submenu: Option<SubmenuKind>,
    pub hit_rects: Vec<(Rect, ContextMenuAction)>,
    pub bounds: Vec<(i32, i32, i32, i32)>,
}

impl ContextMenuState {
    pub fn new() -> Self {
        Self {
            is_open: false,
            anchor_x: 0.0,
            anchor_y: 0.0,
            open_submenu: None,
            hit_rects: Vec::new(),
            bounds: Vec::new(),
        }
    }

    pub fn open_at(&mut self, x: f32, y: f32) {
        self.is_open = true;
        self.anchor_x = x;
        self.anchor_y = y;
        self.open_submenu = None;
    }

    pub fn close(&mut self) {
        self.is_open = false;
        self.open_submenu = None;
        self.hit_rects.clear();
        self.bounds.clear();
    }

    #[allow(dead_code)]
    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        if !self.is_open {
            return false;
        }
        self.bounds.iter().any(|&(x, y, w, h)| {
            px >= x as f32 && px <= (x + w) as f32 && py >= y as f32 && py <= (y + h) as f32
        })
    }

    pub fn handle_hover(&mut self, px: f32, py: f32) {
        if !self.is_open {
            return;
        }
        for (rect, act) in &self.hit_rects {
            if rect.contains(px, py) {
                if let ContextMenuAction::OpenSubmenu(sub) = act {
                    self.open_submenu = Some(*sub);
                }
                break;
            }
        }
    }

    pub fn handle_click(&mut self, px: f32, py: f32) -> Option<ContextMenuAction> {
        if !self.is_open {
            return None;
        }
        for (rect, act) in self.hit_rects.iter().rev() {
            if rect.contains(px, py) {
                if let ContextMenuAction::OpenSubmenu(sub) = act {
                    self.open_submenu = if self.open_submenu == Some(*sub) {
                        None
                    } else {
                        Some(*sub)
                    };
                    return None;
                }
                let chosen = act.clone();
                self.close();
                return Some(chosen);
            }
        }
        self.close();
        None
    }

    pub fn render(
        &mut self,
        buf: &mut PixelBuffer,
        tr: &TextRenderer,
        state: &IslandState,
        display_target: DisplayTarget,
        monitors: &[MonitorInfo],
        is_manual_loc: bool,
        cursor_pos: Option<(f32, f32)>,
    ) {
        self.hit_rects.clear();
        self.bounds.clear();
        if !self.is_open {
            return;
        }

        let is_expanded = matches!(state.mode, IslandMode::Expanded(_) | IslandMode::Lyrics);
        let expand_label = if is_expanded {
            "Collapse to Notch"
        } else {
            "Expand Dynamic Island"
        };
        let theme_label = match state.glass_theme {
            GlassTheme::FrostedLight => "Theme (Frosted Light)".to_string(),
            GlassTheme::DarkObsidian => "Theme (Dark Obsidian)".to_string(),
            GlassTheme::Noctalia => format!("Theme (Noctalia: {})", state.noctalia.source_label),
        };

        let mut rows = vec![
            MenuRow {
                label: expand_label.to_string(),
                action: ContextMenuAction::ToggleExpand,
                is_separator_before: false,
                has_submenu: None,
            },
            MenuRow {
                label: "Switch Page".to_string(),
                action: ContextMenuAction::OpenSubmenu(SubmenuKind::Pages),
                is_separator_before: false,
                has_submenu: Some(SubmenuKind::Pages),
            },
            MenuRow {
                label: "Quick Tools".to_string(),
                action: ContextMenuAction::OpenSubmenu(SubmenuKind::Tools),
                is_separator_before: false,
                has_submenu: Some(SubmenuKind::Tools),
            },
            MenuRow {
                label: "Display Target".to_string(),
                action: ContextMenuAction::OpenSubmenu(SubmenuKind::Display),
                is_separator_before: false,
                has_submenu: Some(SubmenuKind::Display),
            },
            MenuRow {
                label: "Island Shape".to_string(),
                action: ContextMenuAction::OpenSubmenu(SubmenuKind::Shape),
                is_separator_before: false,
                has_submenu: Some(SubmenuKind::Shape),
            },
            MenuRow {
                label: theme_label,
                action: ContextMenuAction::OpenSubmenu(SubmenuKind::Theme),
                is_separator_before: true,
                has_submenu: Some(SubmenuKind::Theme),
            },
            MenuRow {
                label: "Save Screenshot (PNG)".to_string(),
                action: ContextMenuAction::SaveScreenshot,
                is_separator_before: false,
                has_submenu: None,
            },
            MenuRow {
                label: "Refresh Weather Data".to_string(),
                action: ContextMenuAction::RefreshWeather,
                is_separator_before: false,
                has_submenu: None,
            },
        ];

        if is_manual_loc {
            rows.push(MenuRow {
                label: "Use Auto Weather Location".to_string(),
                action: ContextMenuAction::ResetWeatherLocation,
                is_separator_before: false,
                has_submenu: None,
            });
        }

        rows.push(MenuRow {
            label: "GitHub Repository".to_string(),
            action: ContextMenuAction::OpenGitHub,
            is_separator_before: true,
            has_submenu: None,
        });
        rows.push(MenuRow {
            label: "Exit NotDynamicIsland".to_string(),
            action: ContextMenuAction::ExitApp,
            is_separator_before: true,
            has_submenu: None,
        });

        let menu_w = 232.0f32;
        let row_h = 23.0f32;
        let sep_h = 7.0f32;
        let pad_y = 6.0f32;
        let sep_count = rows.iter().filter(|r| r.is_separator_before).count();
        let menu_h = pad_y * 2.0 + rows.len() as f32 * row_h + sep_count as f32 * sep_h;

        let mx = self.anchor_x.clamp(8.0, (buf.width as f32 - menu_w - 8.0).max(8.0));
        let my = self.anchor_y.clamp(8.0, (buf.height as f32 - menu_h - 8.0).max(8.0));

        self.render_panel(buf, mx, my, menu_w, menu_h, state);
        self.bounds.push((mx as i32 - 4, my as i32 - 4, menu_w as i32 + 8, menu_h as i32 + 8));

        let hover_col = if state.glass_theme == GlassTheme::Noctalia {
            let a = state.noctalia.accent;
            Color::rgba(a.r, a.g, a.b, 0.24)
        } else {
            Color::rgba(255, 255, 255, 0.14)
        };
        let sep_col = if state.glass_theme == GlassTheme::Noctalia {
            let o = state.noctalia.outline;
            Color::rgba(o.r, o.g, o.b, 0.35)
        } else {
            Color::rgba(255, 255, 255, 0.12)
        };
        let main_fg = if state.glass_theme == GlassTheme::Noctalia {
            let fg = state.noctalia.text_primary;
            Color::rgba(fg.r, fg.g, fg.b, 0.96)
        } else {
            Color::rgba(241, 245, 249, 0.96)
        };

        let mut cy = my + pad_y;
        let mut sub_anchor_y = my;
        for row in &rows {
            if row.is_separator_before {
                draw_rounded_rect(
                    buf,
                    mx + 10.0,
                    cy + 3.0,
                    menu_w - 20.0,
                    1.0,
                    0.5,
                    sep_col,
                );
                cy += sep_h;
            }
            let rect = Rect {
                x: mx + 4.0,
                y: cy,
                w: menu_w - 8.0,
                h: row_h,
            };
            let is_hover = cursor_pos.map(|(px, py)| rect.contains(px, py)).unwrap_or(false)
                || (row.has_submenu.is_some() && row.has_submenu == self.open_submenu);
            if is_hover {
                draw_rounded_rect(buf, rect.x, rect.y, rect.w, rect.h, 6.0, hover_col);
            }
            let is_exit = matches!(row.action, ContextMenuAction::ExitApp);
            let fg = if is_exit {
                Color::rgba(248, 113, 113, 0.96)
            } else {
                main_fg
            };
            tr.draw_text(buf, &row.label, mx + 12.0, cy + 15.5, 11.0, fg, false);
            if row.has_submenu.is_some() {
                tr.draw_text(
                    buf,
                    ">",
                    mx + menu_w - 18.0,
                    cy + 15.5,
                    11.0,
                    Color::rgba(148, 163, 184, 0.9),
                    true,
                );
                if row.has_submenu == self.open_submenu {
                    sub_anchor_y = cy;
                }
            }
            self.hit_rects.push((rect, row.action.clone()));
            cy += row_h;
        }

        if let Some(sub) = self.open_submenu {
            let sub_rows = match sub {
                SubmenuKind::Pages => vec![
                    MenuRow { label: "Music Player".into(), action: ContextMenuAction::SelectPage(ExpandedPage::Music), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "Live Weather".into(), action: ContextMenuAction::SelectPage(ExpandedPage::Weather), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "File Shelf".into(), action: ContextMenuAction::SelectPage(ExpandedPage::Shelf), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "Calendar & Agenda".into(), action: ContextMenuAction::SelectPage(ExpandedPage::Calendar), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "To-Do List".into(), action: ContextMenuAction::SelectPage(ExpandedPage::ToDo), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "Quick Tools".into(), action: ContextMenuAction::SelectPage(ExpandedPage::Tools), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "Focus Timer".into(), action: ContextMenuAction::SelectPage(ExpandedPage::Timer), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "AI Assistant".into(), action: ContextMenuAction::SelectPage(ExpandedPage::Assistant), is_separator_before: false, has_submenu: None },
                    MenuRow { label: "Toggle Synced Lyrics".into(), action: ContextMenuAction::ToggleLyrics, is_separator_before: true, has_submenu: None },
                ],
                SubmenuKind::Tools => vec![
                    MenuRow { label: "Screen Snip (Area)".into(), action: ContextMenuAction::TriggerSnip, is_separator_before: false, has_submenu: None },
                    MenuRow { label: "Pick Screen Color".into(), action: ContextMenuAction::StartColorPicker, is_separator_before: false, has_submenu: None },
                    MenuRow { label: "Toggle Microphone Mute".into(), action: ContextMenuAction::ToggleMicMute, is_separator_before: false, has_submenu: None },
                ],
                SubmenuKind::Display => {
                    let mut list = vec![MenuRow {
                        label: format!("{}Follow Active Cursor", if display_target == DisplayTarget::FollowCursor { "●  " } else { "    " }),
                        action: ContextMenuAction::SetDisplayFollow,
                        is_separator_before: false,
                        has_submenu: None,
                    }];
                    for (i, m) in monitors.iter().enumerate() {
                        let sel = display_target == DisplayTarget::Specific(m.index);
                        list.push(MenuRow {
                            label: format!("{}{} ({}Hz)", if sel { "●  " } else { "    " }, m.name, m.refresh_hz),
                            action: ContextMenuAction::SetDisplayMonitor(m.index),
                            is_separator_before: i == 0,
                            has_submenu: None,
                        });
                    }
                    list
                }
                SubmenuKind::Shape => vec![
                    MenuRow {
                        label: format!("{}Top Notch (Bezel)", if state.shape == IslandShape::TopNotch { "●  " } else { "    " }),
                        action: ContextMenuAction::SetShape(IslandShape::TopNotch),
                        is_separator_before: false,
                        has_submenu: None,
                    },
                    MenuRow {
                        label: format!("{}Floating Pill", if state.shape == IslandShape::FloatingPill { "●  " } else { "    " }),
                        action: ContextMenuAction::SetShape(IslandShape::FloatingPill),
                        is_separator_before: false,
                        has_submenu: None,
                    },
                ],
                SubmenuKind::Theme => vec![
                    MenuRow {
                        label: format!("{}Frosted Light", if state.glass_theme == GlassTheme::FrostedLight { "●  " } else { "    " }),
                        action: ContextMenuAction::SetTheme(GlassTheme::FrostedLight),
                        is_separator_before: false,
                        has_submenu: None,
                    },
                    MenuRow {
                        label: format!("{}Dark Obsidian", if state.glass_theme == GlassTheme::DarkObsidian { "●  " } else { "    " }),
                        action: ContextMenuAction::SetTheme(GlassTheme::DarkObsidian),
                        is_separator_before: false,
                        has_submenu: None,
                    },
                    MenuRow {
                        label: format!("{}Noctalia Live ({})", if state.glass_theme == GlassTheme::Noctalia { "●  " } else { "    " }, state.noctalia.source_label),
                        action: ContextMenuAction::SetTheme(GlassTheme::Noctalia),
                        is_separator_before: true,
                        has_submenu: None,
                    },
                ],
            };

            let sub_w = 212.0f32;
            let sub_seps = sub_rows.iter().filter(|r| r.is_separator_before).count();
            let sub_h = pad_y * 2.0 + sub_rows.len() as f32 * row_h + sub_seps as f32 * sep_h;
            let sx = if mx + menu_w + sub_w + 10.0 <= buf.width as f32 {
                mx + menu_w + 4.0
            } else {
                (mx - sub_w - 4.0).max(8.0)
            };
            let sy = sub_anchor_y.clamp(8.0, (buf.height as f32 - sub_h - 8.0).max(8.0));

            self.render_panel(buf, sx, sy, sub_w, sub_h, state);
            self.bounds.push((sx as i32 - 4, sy as i32 - 4, sub_w as i32 + 8, sub_h as i32 + 8));

            let hover_col = if state.glass_theme == GlassTheme::Noctalia {
                let a = state.noctalia.accent;
                Color::rgba(a.r, a.g, a.b, 0.24)
            } else {
                Color::rgba(255, 255, 255, 0.14)
            };
            let text_col = if state.glass_theme == GlassTheme::Noctalia {
                let fg = state.noctalia.text_primary;
                Color::rgba(fg.r, fg.g, fg.b, 0.96)
            } else {
                Color::rgba(241, 245, 249, 0.96)
            };
            let sep_col = if state.glass_theme == GlassTheme::Noctalia {
                let o = state.noctalia.outline;
                Color::rgba(o.r, o.g, o.b, 0.35)
            } else {
                Color::rgba(255, 255, 255, 0.12)
            };

            let mut scy = sy + pad_y;
            for row in &sub_rows {
                if row.is_separator_before {
                    draw_rounded_rect(buf, sx + 10.0, scy + 3.0, sub_w - 20.0, 1.0, 0.5, sep_col);
                    scy += sep_h;
                }
                let rect = Rect { x: sx + 4.0, y: scy, w: sub_w - 8.0, h: row_h };
                let is_hover = cursor_pos.map(|(px, py)| rect.contains(px, py)).unwrap_or(false);
                if is_hover {
                    draw_rounded_rect(buf, rect.x, rect.y, rect.w, rect.h, 6.0, hover_col);
                }
                tr.draw_text(buf, &row.label, sx + 12.0, scy + 15.5, 10.8, text_col, false);
                self.hit_rects.push((rect, row.action.clone()));
                scy += row_h;
            }
        }
    }

    fn render_panel(&self, buf: &mut PixelBuffer, x: f32, y: f32, w: f32, h: f32, state: &IslandState) {
        draw_soft_shadow(buf, x, y + 2.0, w, h, 10.0, 10.0, 0.45);
        if state.glass_theme == GlassTheme::Noctalia {
            let p = &state.noctalia;
            draw_rounded_rect(buf, x, y, w, h, 10.0, Color::rgba(p.bg.r, p.bg.g, p.bg.b, 0.96));
            draw_rounded_rect_stroke(buf, x, y, w, h, 10.0, 1.0, Color::rgba(p.outline.r, p.outline.g, p.outline.b, 0.55));
        } else {
            draw_rounded_rect(buf, x, y, w, h, 10.0, Color::rgba(20, 24, 34, 0.95));
            draw_rounded_rect_stroke(buf, x, y, w, h, 10.0, 1.0, Color::rgba(255, 255, 255, 0.16));
        }
    }
}
