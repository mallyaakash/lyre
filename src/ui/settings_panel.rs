use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{
    Align2, CentralPanel, Color32, Context, CursorIcon, FontFamily, FontId, Frame as EguiFrame,
    Margin, Pos2, Rect, RichText, Rounding, ScrollArea, Sense, Stroke, TextureHandle,
    TopBottomPanel, Ui, Vec2, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId,
};

use crate::audio::mixer::extract_exe_icon_rgba;
use crate::audio::{
    AppAudioSession, AudioEngine, EndpointDirection, SonarChannelVolume, SpectrumFrame,
};
use crate::config::{
    format_hex_color, parse_hex_color, shorten_device_title, AppConfig, IconSource, PresetIcon,
    ThemeMode, VisualizerStyle, DEFAULT_COLOR_PALETTE,
};
use crate::tray::win32_window::{
    compute_same_monitor_cursor_menu_physical_pos, compute_same_monitor_dialog_pos,
    position_window_by_title_win32,
};
use crate::ui::grid::create_new_button_from_audio;
use crate::ui::icons::IconCache;
use crate::ui::menu_icons::{draw_chevron_right, draw_menu_icon, MenuIcon};
use crate::ui::theme::apply_theme;
use crate::ui::visualizers::{draw_visualizer_background, VisualizerAnimState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextMenuTab {
    #[default]
    Quick,
    Look,
    Window,
}

/// Tracks the state of the custom **Linear / Raycast Matte Obsidian** right-click context window.
#[derive(Debug, Clone)]
pub struct ContextMenuState {
    /// If the user right-clicked on a specific button card, holds its index.
    pub target_button_idx: Option<usize>,
    /// Active tab inside the compact tabbed context menu (`Quick` | `Look` | `Window`).
    pub active_tab: ContextMenuTab,
    /// Logical screen coordinates `[x, y]` hint where the context window spawns.
    pub spawn_pos: [f32; 2],
    /// Exact Win32 virtual-desktop physical pixel coordinates `[px_x, px_y]` (immune to mixed-DPI drift).
    pub spawn_physical_pos: Option<[i32; 2]>,
    /// Timestamp when the context window was opened (used for focus-loss dismissal).
    pub opened_at: Instant,
    /// Whether the context window has observed OS focus yet.
    pub had_focus: bool,
    /// Whether the context window needs initial positioning on this open cycle.
    pub just_opened: bool,
}

/// Action triggered by interacting with the custom right-click context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuAction {
    None,
    SwitchButton(usize),
    ToggleMuteButton(usize),
    EditButton(usize),
    DuplicateButton(usize),
    DeleteButton(usize),
    AddButton,
    ToggleMuteOutputs,
    ToggleMuteInputs,
    ToggleMinimalist,
    ToggleTheme,
    ToggleLabels,
    ToggleVuMeter,
    OpenVisualizerPicker,
    OpenMiniMixer,
    ToggleAlwaysOnTop,
    ToggleLaunchAtStartup,
    ToggleCompactStrip,
    ToggleMagneticSnap,
    ToggleDockAutoHide,
    ToggleWatchdog,
    ToggleHideFromTaskbar,
    ToggleLayoutLock,
    HideToTray,
    QuitApp,
}

const CONTEXT_MENU_WIDTH: f32 = 304.0;
const CONTEXT_MENU_HEIGHT_WITH_BTN: f32 = 478.0;
const CONTEXT_MENU_HEIGHT_NO_BTN: f32 = 342.0;
const VISUALIZER_PICKER_WIDTH: f32 = 388.0;
const VISUALIZER_PICKER_HEIGHT: f32 = 524.0;
const MINI_MIXER_WIDTH: f32 = 356.0;
const MINI_MIXER_HEIGHT: f32 = 436.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MiniMixerTab {
    #[default]
    Apps,
    Channels,
}

#[derive(Default)]
pub struct EditorState {
    /// Index of the button currently being edited in the standalone dialog window, if any.
    pub selected_button_idx: Option<usize>,
    /// Status banner message (e.g., last switched device or error).
    pub status_message: Option<String>,
    /// Timestamp when `status_message` was set, used to auto-fade the toast overlay.
    pub status_message_at: Option<Instant>,
    /// Cached initial position on the same monitor as the main window when the dialog opens.
    pub dialog_spawn_pos: Option<[f32; 2]>,
    /// Tracks whether the external viewport was already open on the previous frame.
    pub was_open: bool,
    /// Active custom Linear / Raycast Matte Obsidian right-click context window state.
    pub context_menu: Option<ContextMenuState>,
    /// Whether the live-animated Visualizer Studio picker window is currently open.
    pub visualizer_picker_open: bool,
    /// Cached initial position on the same monitor for the Visualizer Studio picker.
    pub visualizer_picker_pos: Option<[f32; 2]>,
    /// Tracks whether the Visualizer Studio picker viewport was already open on the previous frame.
    pub visualizer_picker_was_open: bool,
    /// Per-frame VSync-smoothed physics state for the Visualizer Studio live preview cards.
    pub visualizer_preview_anim: VisualizerAnimState,
    /// Timestamp of the previous Visualizer Studio frame for exact `dt` calculation.
    pub visualizer_preview_last_tick: Option<Instant>,
    /// Whether the floating Mini Mixer popover (`Apps` | `Channels`) is open.
    pub mini_mixer_open: bool,
    pub mini_mixer_was_open: bool,
    pub mini_mixer_pos: Option<[f32; 2]>,
    pub mini_mixer_tab: MiniMixerTab,
    pub mini_mixer_apps: Vec<AppAudioSession>,
    pub mini_mixer_apps_at: Option<Instant>,
    pub mini_mixer_channels: Vec<SonarChannelVolume>,
    pub mini_mixer_channels_at: Option<Instant>,
    /// Cached real Windows `.exe` icons for apps shown in the Mini Mixer (`exe_path -> TextureHandle`).
    pub app_icon_cache: HashMap<String, Option<TextureHandle>>,
}

impl EditorState {
    pub fn set_status_message(&mut self, msg: String) {
        self.status_message = Some(msg);
        self.status_message_at = Some(Instant::now());
    }

    pub fn clear_status_message(&mut self) {
        self.status_message = None;
        self.status_message_at = None;
    }

    /// Opens the custom **Linear / Raycast Matte Obsidian** right-click context window
    /// right at the cursor on the same monitor as `main_hwnd`.
    pub fn open_context_menu(
        &mut self,
        main_hwnd: Option<isize>,
        target_button_idx: Option<usize>,
        pixels_per_point: f32,
    ) {
        let menu_w = CONTEXT_MENU_WIDTH;
        let menu_h = if target_button_idx.is_some() {
            CONTEXT_MENU_HEIGHT_WITH_BTN
        } else {
            CONTEXT_MENU_HEIGHT_NO_BTN
        };
        let (spawn_pos, spawn_physical_pos) = match compute_same_monitor_cursor_menu_physical_pos(
            main_hwnd.unwrap_or(0),
            menu_w,
            menu_h,
            pixels_per_point,
        ) {
            Some((logical, phys)) => (logical, Some(phys)),
            None => ([240.0, 240.0], None),
        };

        self.context_menu = Some(ContextMenuState {
            target_button_idx,
            active_tab: ContextMenuTab::Quick,
            spawn_pos,
            spawn_physical_pos,
            opened_at: Instant::now(),
            had_focus: false,
            just_opened: true,
        });
    }

    /// Opens the live-animated **Visualizer Studio** picker centered on the same monitor as `main_hwnd`.
    pub fn open_visualizer_picker(&mut self, main_hwnd: Option<isize>, pixels_per_point: f32) {
        self.visualizer_picker_open = true;
        self.visualizer_picker_was_open = false;
        self.visualizer_picker_pos = compute_same_monitor_dialog_pos(
            main_hwnd.unwrap_or(0),
            VISUALIZER_PICKER_WIDTH,
            VISUALIZER_PICKER_HEIGHT,
            pixels_per_point,
        );
    }

    /// Opens the floating **Mini Mixer** popover (`Apps` | `Channels`) on the same monitor as `main_hwnd`.
    pub fn open_mini_mixer(&mut self, main_hwnd: Option<isize>, pixels_per_point: f32) {
        self.mini_mixer_open = true;
        self.mini_mixer_was_open = false;
        self.mini_mixer_apps_at = None;
        self.mini_mixer_channels_at = None;
        self.mini_mixer_pos = compute_same_monitor_dialog_pos(
            main_hwnd.unwrap_or(0),
            MINI_MIXER_WIDTH,
            MINI_MIXER_HEIGHT,
            pixels_per_point,
        );
    }
}

/// Vector icons for toolbar and dialog action pill buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarIcon {
    ThemeMoon,
    ThemeSun,
    TextLabel,
    VuMeter { active: bool },
    Speaker { muted: bool },
    Microphone { muted: bool },
    ColumnsGrid,
    Plus,
    Minimalist,
    Pin { pinned: bool },
    ArrowLeft,
    ArrowRight,
    Trash,
    Check,
}

/// Draws a crisp anti-aliased 14x14 vector icon inside a pill button or toolbar header.
pub fn draw_toolbar_icon(
    painter: &egui::Painter,
    center: Pos2,
    icon: ToolbarIcon,
    color: Color32,
) {
    let stroke = Stroke::new(1.55, color);
    match icon {
        ToolbarIcon::ThemeMoon => {
            painter.circle_stroke(center, 4.8, stroke);
            painter.line_segment(
                [Pos2::new(center.x + 1.0, center.y - 4.2), Pos2::new(center.x + 1.0, center.y + 4.2)],
                Stroke::new(1.4, color),
            );
        }
        ToolbarIcon::ThemeSun => {
            painter.circle_stroke(center, 3.2, stroke);
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::TAU / 8.0;
                let p1 = Pos2::new(center.x + angle.cos() * 4.6, center.y + angle.sin() * 4.6);
                let p2 = Pos2::new(center.x + angle.cos() * 6.2, center.y + angle.sin() * 6.2);
                painter.line_segment([p1, p2], Stroke::new(1.3, color));
            }
        }
        ToolbarIcon::TextLabel => {
            // Crisp 'T' inside a subtle bracket
            painter.line_segment(
                [Pos2::new(center.x - 4.5, center.y - 4.2), Pos2::new(center.x + 4.5, center.y - 4.2)],
                Stroke::new(1.7, color),
            );
            painter.line_segment(
                [Pos2::new(center.x, center.y - 4.2), Pos2::new(center.x, center.y + 4.5)],
                Stroke::new(1.7, color),
            );
            painter.line_segment(
                [Pos2::new(center.x - 2.4, center.y + 4.5), Pos2::new(center.x + 2.4, center.y + 4.5)],
                Stroke::new(1.4, color),
            );
        }
        ToolbarIcon::VuMeter { active } => {
            let bar_col = if active {
                Color32::from_rgb(34, 197, 94)
            } else {
                color
            };
            // 3 vertical studio equalizer / VU bars
            for (dx, h) in [(-4.0, 5.2), (0.0, 9.6), (4.0, 7.0)] {
                let bar = Rect::from_min_max(
                    Pos2::new(center.x + dx - 1.1, center.y + 4.8 - h),
                    Pos2::new(center.x + dx + 1.1, center.y + 4.8),
                );
                painter.rect_filled(bar, Rounding::same(0.9), bar_col);
            }
        }
        ToolbarIcon::Speaker { muted } => {
            // Speaker body + cone
            let box_rect = Rect::from_min_max(
                Pos2::new(center.x - 5.8, center.y - 2.2),
                Pos2::new(center.x - 3.2, center.y + 2.2),
            );
            painter.rect_filled(box_rect, Rounding::same(1.0), color);
            painter.line_segment(
                [Pos2::new(center.x - 3.2, center.y - 2.2), Pos2::new(center.x + 0.5, center.y - 5.0)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x + 0.5, center.y - 5.0), Pos2::new(center.x + 0.5, center.y + 5.0)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x + 0.5, center.y + 5.0), Pos2::new(center.x - 3.2, center.y + 2.2)],
                stroke,
            );
            if muted {
                let red = Color32::from_rgb(248, 113, 113);
                let s = Stroke::new(1.7, red);
                painter.line_segment(
                    [Pos2::new(center.x + 2.2, center.y - 2.8), Pos2::new(center.x + 6.4, center.y + 2.8)],
                    s,
                );
                painter.line_segment(
                    [Pos2::new(center.x + 6.4, center.y - 2.8), Pos2::new(center.x + 2.2, center.y + 2.8)],
                    s,
                );
            } else {
                painter.line_segment(
                    [Pos2::new(center.x + 2.8, center.y - 2.4), Pos2::new(center.x + 3.8, center.y)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(center.x + 3.8, center.y), Pos2::new(center.x + 2.8, center.y + 2.4)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(center.x + 4.8, center.y - 4.2), Pos2::new(center.x + 6.2, center.y)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(center.x + 6.2, center.y), Pos2::new(center.x + 4.8, center.y + 4.2)],
                    stroke,
                );
            }
        }
        ToolbarIcon::Microphone { muted } => {
            // Studio microphone capsule + U-stand + base
            let cap_rect = Rect::from_center_size(
                Pos2::new(center.x, center.y - 1.8),
                Vec2::new(4.6, 6.6),
            );
            painter.rect_stroke(cap_rect, Rounding::same(2.3), stroke);
            // U-cradle
            painter.line_segment(
                [Pos2::new(center.x - 4.2, center.y - 1.2), Pos2::new(center.x - 4.2, center.y + 2.0)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x + 4.2, center.y - 1.2), Pos2::new(center.x + 4.2, center.y + 2.0)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x - 4.2, center.y + 2.0), Pos2::new(center.x + 4.2, center.y + 2.0)],
                stroke,
            );
            // Stand stem + base
            painter.line_segment(
                [Pos2::new(center.x, center.y + 2.0), Pos2::new(center.x, center.y + 5.2)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x - 2.8, center.y + 5.2), Pos2::new(center.x + 2.8, center.y + 5.2)],
                stroke,
            );
            if muted {
                let red = Color32::from_rgb(248, 113, 113);
                painter.line_segment(
                    [Pos2::new(center.x - 5.4, center.y - 5.2), Pos2::new(center.x + 5.4, center.y + 5.2)],
                    Stroke::new(1.85, red),
                );
            }
        }
        ToolbarIcon::ColumnsGrid => {
            let r = 1.0;
            for (dx, dy) in [(-2.8, -2.8), (2.8, -2.8), (-2.8, 2.8), (2.8, 2.8)] {
                let cell = Rect::from_center_size(
                    Pos2::new(center.x + dx, center.y + dy),
                    Vec2::splat(4.0),
                );
                painter.rect_stroke(cell, Rounding::same(r), Stroke::new(1.3, color));
            }
        }
        ToolbarIcon::Plus => {
            painter.line_segment(
                [Pos2::new(center.x - 4.5, center.y), Pos2::new(center.x + 4.5, center.y)],
                Stroke::new(1.8, color),
            );
            painter.line_segment(
                [Pos2::new(center.x, center.y - 4.5), Pos2::new(center.x, center.y + 4.5)],
                Stroke::new(1.8, color),
            );
        }
        ToolbarIcon::Minimalist => {
            // 4 crisp corner brackets
            let d = 4.6;
            let l = 2.4;
            // Top-left
            painter.line_segment([Pos2::new(center.x - d, center.y - d), Pos2::new(center.x - d + l, center.y - d)], stroke);
            painter.line_segment([Pos2::new(center.x - d, center.y - d), Pos2::new(center.x - d, center.y - d + l)], stroke);
            // Top-right
            painter.line_segment([Pos2::new(center.x + d, center.y - d), Pos2::new(center.x + d - l, center.y - d)], stroke);
            painter.line_segment([Pos2::new(center.x + d, center.y - d), Pos2::new(center.x + d, center.y - d + l)], stroke);
            // Bottom-left
            painter.line_segment([Pos2::new(center.x - d, center.y + d), Pos2::new(center.x - d + l, center.y + d)], stroke);
            painter.line_segment([Pos2::new(center.x - d, center.y + d), Pos2::new(center.x - d, center.y + d - l)], stroke);
            // Bottom-right
            painter.line_segment([Pos2::new(center.x + d, center.y + d), Pos2::new(center.x + d - l, center.y + d)], stroke);
            painter.line_segment([Pos2::new(center.x + d, center.y + d), Pos2::new(center.x + d, center.y + d - l)], stroke);
        }
        ToolbarIcon::Pin { pinned } => {
            let pin_col = if pinned {
                Color32::from_rgb(59, 130, 246)
            } else {
                color
            };
            let s = Stroke::new(1.55, pin_col);
            // Top pushpin cap bar
            painter.line_segment(
                [Pos2::new(center.x - 3.2, center.y - 5.0), Pos2::new(center.x + 3.2, center.y - 5.0)],
                Stroke::new(1.75, pin_col),
            );
            // Pin upper cylinder body
            let body_rect = Rect::from_min_max(
                Pos2::new(center.x - 2.1, center.y - 5.0),
                Pos2::new(center.x + 2.1, center.y - 0.6),
            );
            if pinned {
                painter.rect_filled(body_rect, Rounding::same(0.8), pin_col);
            } else {
                painter.rect_stroke(body_rect, Rounding::same(0.8), s);
            }
            // Lower flange bar
            painter.line_segment(
                [Pos2::new(center.x - 4.4, center.y - 0.6), Pos2::new(center.x + 4.4, center.y - 0.6)],
                Stroke::new(1.75, pin_col),
            );
            // Sharp needle stem pointing down
            painter.line_segment(
                [Pos2::new(center.x, center.y - 0.6), Pos2::new(center.x, center.y + 5.2)],
                Stroke::new(1.65, pin_col),
            );
        }
        ToolbarIcon::ArrowLeft => {
            let s = Stroke::new(1.75, color);
            painter.line_segment(
                [Pos2::new(center.x + 4.8, center.y), Pos2::new(center.x - 4.5, center.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(center.x - 0.8, center.y - 3.8), Pos2::new(center.x - 4.5, center.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(center.x - 0.8, center.y + 3.8), Pos2::new(center.x - 4.5, center.y)],
                s,
            );
        }
        ToolbarIcon::ArrowRight => {
            let s = Stroke::new(1.75, color);
            painter.line_segment(
                [Pos2::new(center.x - 4.8, center.y), Pos2::new(center.x + 4.5, center.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(center.x + 0.8, center.y - 3.8), Pos2::new(center.x + 4.5, center.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(center.x + 0.8, center.y + 3.8), Pos2::new(center.x + 4.5, center.y)],
                s,
            );
        }
        ToolbarIcon::Trash => {
            painter.line_segment(
                [Pos2::new(center.x - 4.6, center.y - 3.2), Pos2::new(center.x + 4.6, center.y - 3.2)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x - 1.8, center.y - 4.8), Pos2::new(center.x + 1.8, center.y - 4.8)],
                stroke,
            );
            let bin = Rect::from_min_max(
                Pos2::new(center.x - 3.4, center.y - 3.0),
                Pos2::new(center.x + 3.4, center.y + 4.8),
            );
            painter.rect_stroke(bin, Rounding::same(1.2), stroke);
        }
        ToolbarIcon::Check => {
            let s = Stroke::new(1.85, color);
            painter.line_segment(
                [Pos2::new(center.x - 4.2, center.y + 0.2), Pos2::new(center.x - 1.2, center.y + 3.4)],
                s,
            );
            painter.line_segment(
                [Pos2::new(center.x - 1.2, center.y + 3.4), Pos2::new(center.x + 4.6, center.y - 3.2)],
                s,
            );
        }
    }
}

/// Custom-painted uniform matte pill button (**Linear / Raycast Matte Obsidian** style)
/// with optional vector icon, crimson danger/mute state, and enabled/disabled support.
#[allow(clippy::too_many_arguments)]
pub fn pill_button_with_icon(
    ui: &mut Ui,
    icon: Option<ToolbarIcon>,
    text: &str,
    active_state: bool,
    accent_highlight: bool,
    danger_state: bool,
    enabled: bool,
    theme_mode: ThemeMode,
) -> egui::Response {
    let font_id = FontId::new(12.2, FontFamily::Proportional);
    let is_icon_only = text.is_empty() && icon.is_some();
    let desired_size = if is_icon_only {
        Vec2::new(28.0, 26.0)
    } else {
        let galley = ui
            .painter()
            .layout_no_wrap(text.to_string(), font_id.clone(), Color32::WHITE);
        let icon_pad = if icon.is_some() { 18.0 } else { 0.0 };
        Vec2::new(galley.size().x + 18.0 + icon_pad, 26.0)
    };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(desired_size, sense);

    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let hovered = enabled && response.hovered();

    let (mut bg_fill, mut border_col, mut text_col) = match theme_mode {
        ThemeMode::Dark => {
            if danger_state {
                let bg = if hovered {
                    Color32::from_rgba_unmultiplied(239, 68, 68, 42)
                } else {
                    Color32::from_rgba_unmultiplied(239, 68, 68, 22)
                };
                let border = if hovered || active_state {
                    Color32::from_rgb(239, 68, 68)
                } else {
                    Color32::from_rgba_unmultiplied(239, 68, 68, 120)
                };
                (bg, border, Color32::from_rgb(252, 165, 165))
            } else if accent_highlight {
                let bg = if hovered {
                    Color32::from_rgb(44, 48, 59)
                } else {
                    Color32::from_rgb(33, 36, 45)
                };
                (
                    bg,
                    Color32::from_rgb(76, 82, 98),
                    Color32::from_rgb(248, 249, 252),
                )
            } else if active_state {
                let bg = if hovered {
                    Color32::from_rgb(38, 42, 51)
                } else {
                    Color32::from_rgb(28, 31, 38)
                };
                (
                    bg,
                    Color32::from_rgb(62, 67, 82),
                    Color32::from_rgb(240, 242, 248),
                )
            } else {
                let bg = if hovered {
                    Color32::from_rgb(29, 32, 39)
                } else {
                    Color32::from_rgb(21, 23, 28)
                };
                (
                    bg,
                    Color32::from_rgb(40, 44, 54),
                    Color32::from_rgb(190, 195, 208),
                )
            }
        }
        ThemeMode::Light => {
            if danger_state {
                (
                    Color32::from_rgba_unmultiplied(220, 38, 38, 22),
                    Color32::from_rgb(220, 38, 38),
                    Color32::from_rgb(185, 28, 28),
                )
            } else if accent_highlight || active_state {
                let bg = if hovered {
                    Color32::from_rgb(220, 224, 234)
                } else {
                    Color32::from_rgb(230, 233, 242)
                };
                (
                    bg,
                    Color32::from_rgb(184, 190, 204),
                    Color32::from_rgb(20, 22, 28),
                )
            } else {
                let bg = if hovered {
                    Color32::from_rgb(234, 236, 243)
                } else {
                    Color32::from_rgb(244, 245, 249)
                };
                (
                    bg,
                    Color32::from_rgb(210, 214, 224),
                    Color32::from_rgb(60, 64, 74),
                )
            }
        }
    };

    if !enabled {
        bg_fill = Color32::from_rgba_unmultiplied(bg_fill.r(), bg_fill.g(), bg_fill.b(), 90);
        border_col =
            Color32::from_rgba_unmultiplied(border_col.r(), border_col.g(), border_col.b(), 80);
        text_col = Color32::from_rgba_unmultiplied(text_col.r(), text_col.g(), text_col.b(), 90);
    }

    let rounding = Rounding::same(6.5);
    ui.painter().rect_filled(rect, rounding, bg_fill);
    ui.painter()
        .rect_stroke(rect, rounding, Stroke::new(1.0, border_col));

    if let Some(ic) = icon {
        if is_icon_only {
            draw_toolbar_icon(ui.painter(), rect.center(), ic, text_col);
        } else {
            let icon_center = Pos2::new(rect.left() + 13.5, rect.center().y);
            draw_toolbar_icon(ui.painter(), icon_center, ic, text_col);
            ui.painter().text(
                Pos2::new(rect.left() + 24.5, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font_id,
                text_col,
            );
        }
    } else {
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            font_id,
            text_col,
        );
    }

    response
}

/// Custom-painted uniform matte pill button (**Linear / Raycast Matte Obsidian** style,
/// zero two-tone bands, crisp 1px hairline border).
pub fn pill_button(
    ui: &mut Ui,
    text: &str,
    active_state: bool,
    accent_highlight: bool,
    theme_mode: ThemeMode,
) -> egui::Response {
    pill_button_with_icon(
        ui,
        None,
        text,
        active_state,
        accent_highlight,
        false,
        true,
        theme_mode,
    )
}

/// Custom-painted Linear / iOS style pill toggle switch (`true` / `false`), unified (`32×17`)
/// across both the Customize Button dialog and the Quick Context Menu.
fn draw_toggle_switch(
    ui: &mut Ui,
    value: &mut bool,
    label: &str,
    accent: Color32,
    theme_mode: ThemeMode,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        let switch_size = Vec2::new(32.0, 17.0);
        let (rect, resp) = ui.allocate_exact_size(switch_size, Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            *value = !*value;
            changed = true;
        }

        let rounding = Rounding::same(8.5);
        let (track_bg, track_border) = if *value {
            (accent, accent)
        } else {
            match theme_mode {
                ThemeMode::Dark => (
                    Color32::from_rgb(30, 33, 41),
                    Color32::from_rgb(52, 56, 68),
                ),
                ThemeMode::Light => (
                    Color32::from_rgb(214, 218, 228),
                    Color32::from_rgb(186, 192, 204),
                ),
            }
        };

        ui.painter().rect_filled(rect, rounding, track_bg);
        ui.painter()
            .rect_stroke(rect, rounding, Stroke::new(1.0, track_border));

        let knob_r = 6.0;
        let knob_x = if *value {
            rect.right() - 8.5
        } else {
            rect.left() + 8.5
        };
        ui.painter().circle_filled(
            Pos2::new(knob_x, rect.center().y),
            knob_r,
            Color32::WHITE,
        );

        let label_resp = ui.add(
            egui::Label::new(RichText::new(label).size(12.0)).sense(Sense::click()),
        );
        if label_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if label_resp.clicked() {
            *value = !*value;
            changed = true;
        }
    });
    changed
}

/// Subtle 16px-tall centered vertical hairline divider for the top configuration toolbar.
fn draw_toolbar_divider(ui: &mut Ui, theme_mode: ThemeMode) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(7.0, 26.0), Sense::hover());
    let col = match theme_mode {
        ThemeMode::Dark => Color32::from_rgb(42, 46, 56),
        ThemeMode::Light => Color32::from_rgb(212, 216, 226),
    };
    let x = rect.center().x;
    ui.painter().line_segment(
        [Pos2::new(x, rect.center().y - 8.0), Pos2::new(x, rect.center().y + 8.0)],
        Stroke::new(1.0, col),
    );
}

/// Unified 26px-tall segmented Columns stepper pill (`[ ⊞ Columns  −  N  + ]`).
fn draw_columns_stepper(ui: &mut Ui, columns: &mut usize, theme_mode: ThemeMode) -> bool {
    let mut changed = false;
    let (bg, border, text_col, muted_col, btn_hover) = match theme_mode {
        ThemeMode::Dark => (
            Color32::from_rgb(21, 23, 28),
            Color32::from_rgb(40, 44, 54),
            Color32::from_rgb(240, 242, 248),
            Color32::from_rgb(148, 154, 168),
            Color32::from_rgb(36, 40, 50),
        ),
        ThemeMode::Light => (
            Color32::from_rgb(244, 245, 249),
            Color32::from_rgb(210, 214, 224),
            Color32::from_rgb(20, 22, 28),
            Color32::from_rgb(90, 95, 108),
            Color32::from_rgb(224, 228, 238),
        ),
    };

    let pill_w = 148.0;
    let pill_h = 26.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(pill_w, pill_h), Sense::hover());
    let rounding = Rounding::same(6.5);
    ui.painter().rect_filled(rect, rounding, bg);
    ui.painter().rect_stroke(rect, rounding, Stroke::new(1.0, border));

    draw_toolbar_icon(
        ui.painter(),
        Pos2::new(rect.left() + 13.0, rect.center().y),
        ToolbarIcon::ColumnsGrid,
        muted_col,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 24.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Cols",
        FontId::new(11.8, FontFamily::Proportional),
        muted_col,
    );

    let minus_rect = Rect::from_min_size(
        Pos2::new(rect.right() - 78.0, rect.top() + 2.0),
        Vec2::new(24.0, pill_h - 4.0),
    );
    let count_center = Pos2::new(rect.right() - 40.0, rect.center().y);
    let plus_rect = Rect::from_min_size(
        Pos2::new(rect.right() - 26.0, rect.top() + 2.0),
        Vec2::new(24.0, pill_h - 4.0),
    );

    let minus_resp = ui
        .interact(minus_rect, ui.id().with("cols_minus"), Sense::click())
        .on_hover_text("Fewer buttons per row");
    if minus_resp.hovered() && *columns > 1 {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(minus_rect, Rounding::same(4.5), btn_hover);
    }
    let minus_col = if *columns > 1 {
        text_col
    } else {
        Color32::from_rgba_unmultiplied(muted_col.r(), muted_col.g(), muted_col.b(), 90)
    };
    ui.painter().text(
        minus_rect.center(),
        Align2::CENTER_CENTER,
        "−",
        FontId::new(13.0, FontFamily::Proportional),
        minus_col,
    );
    if minus_resp.clicked() && *columns > 1 {
        *columns -= 1;
        changed = true;
    }

    ui.painter().text(
        count_center,
        Align2::CENTER_CENTER,
        format!("{}", *columns),
        FontId::new(12.2, FontFamily::Proportional),
        text_col,
    );

    let plus_resp = ui
        .interact(plus_rect, ui.id().with("cols_plus"), Sense::click())
        .on_hover_text("More buttons per row");
    if plus_resp.hovered() && *columns < 12 {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(plus_rect, Rounding::same(4.5), btn_hover);
    }
    let plus_col = if *columns < 12 {
        text_col
    } else {
        Color32::from_rgba_unmultiplied(muted_col.r(), muted_col.g(), muted_col.b(), 90)
    };
    ui.painter().text(
        plus_rect.center(),
        Align2::CENTER_CENTER,
        "+",
        FontId::new(13.0, FontFamily::Proportional),
        plus_col,
    );
    if plus_resp.clicked() && *columns < 12 {
        *columns += 1;
        changed = true;
    }

    changed
}

/// Renders the top Edit/Configuration toolbar when Lyre is in Configuration / Edit Mode:
/// - **Left Group:** Theme (with Moon/Sun icon), Labels (with T icon), Mute Outputs (with Speaker icon), Mute Mics (with Microphone icon)
/// - **Middle Group:** Columns selector (`[⊞ Columns  −  N  + ]`)
/// - **Right Group:** `+ Add Button` & `Minimalist Mode`
pub fn render_top_config_bar(
    ui: &mut Ui,
    config: &mut AppConfig,
    audio: &mut AudioEngine,
    editor: &mut EditorState,
    enter_minimalist_requested: &mut bool,
) -> bool {
    let mut changed = false;
    let theme = config.window.theme_mode;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);

        // ── 1. LEFT GROUP: Pin on Top (icon-only), Theme, Labels, VU, Mute Outputs, Mute Inputs ──
        let is_pinned = config.window.always_on_top;
        let pin_tooltip = if is_pinned {
            "Always on Top: On (Click to unpin window)"
        } else {
            "Always on Top: Off (Click to pin window above other apps)"
        };
        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::Pin { pinned: is_pinned }),
            "",
            is_pinned,
            is_pinned,
            false,
            true,
            theme,
        )
        .on_hover_text(pin_tooltip)
        .clicked()
        {
            config.window.always_on_top = !config.window.always_on_top;
            changed = true;
        }

        let (theme_icon, theme_label) = match config.window.theme_mode {
            ThemeMode::Dark => (ToolbarIcon::ThemeMoon, "Dark"),
            ThemeMode::Light => (ToolbarIcon::ThemeSun, "Light"),
        };
        if pill_button_with_icon(ui, Some(theme_icon), theme_label, false, false, false, true, theme)
            .on_hover_text("Switch between Dark Mode (Matte Obsidian) and Light Mode")
            .clicked()
        {
            config.window.theme_mode = match config.window.theme_mode {
                ThemeMode::Dark => ThemeMode::Light,
                ThemeMode::Light => ThemeMode::Dark,
            };
            changed = true;
        }

        let any_labels = config.buttons.iter().any(|b| b.show_label);
        let label_btn_text = if any_labels { "Labels: On" } else { "Labels: Off" };
        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::TextLabel),
            label_btn_text,
            any_labels,
            false,
            false,
            true,
            theme,
        )
        .on_hover_text("Toggle text titles on all buttons (Icon + Title vs Icon-Only)")
        .clicked()
        {
            let target = !any_labels;
            for b in &mut config.buttons {
                b.show_label = target;
            }
            changed = true;
        }

        // Studio VU Background Meter Toggle
        let vu_on = config.window.show_vu_meter;
        let vu_label = if vu_on { "VU: On" } else { "VU: Off" };
        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::VuMeter { active: vu_on }),
            vu_label,
            vu_on,
            false,
            false,
            true,
            theme,
        )
        .on_hover_text("Toggle the live animated Studio VU meter on the background of button cards")
        .clicked()
        {
            config.window.show_vu_meter = !config.window.show_vu_meter;
            changed = true;
        }

        // Compact Horizontal Strip Mode Toggle
        let strip_on = config.window.compact_strip_mode;
        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::ColumnsGrid),
            "Strip",
            strip_on,
            strip_on,
            false,
            true,
            theme,
        )
        .on_hover_text("Toggle Compact Horizontal Strip layout (super-slim single-row bar)")
        .clicked()
        {
            config.window.compact_strip_mode = !config.window.compact_strip_mode;
            changed = true;
        }

        // Mute All Outputs (Speaker icon differentiates output mute from mic mute)
        let out_muted = audio.are_outputs_muted();
        let out_mute_label = if out_muted { "Out Muted" } else { "Mute Out" };
        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::Speaker { muted: out_muted }),
            out_mute_label,
            out_muted,
            false,
            out_muted,
            true,
            theme,
        )
        .on_hover_text("Mute or unmute all active audio output devices (Speakers / Headphones)")
        .clicked()
        {
            let _ = audio.toggle_mute_outputs();
        }

        // Mute All Microphones (Studio Mic icon differentiates mic mute from speaker mute)
        let in_muted = audio.are_inputs_muted();
        let in_mute_label = if in_muted { "Mic Muted" } else { "Mute Mic" };
        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::Microphone { muted: in_muted }),
            in_mute_label,
            in_muted,
            false,
            in_muted,
            true,
            theme,
        )
        .on_hover_text("Mute or unmute all active microphone input devices")
        .clicked()
        {
            let _ = audio.toggle_mute_inputs();
        }

        draw_toolbar_divider(ui, theme);

        // ── 2. MIDDLE GROUP: Unified Columns Stepper Pill ([ ⊞ Cols  −  N  + ]) ──
        if draw_columns_stepper(ui, &mut config.window.columns, theme) {
            changed = true;
        }

        draw_toolbar_divider(ui, theme);

        // ── 3. RIGHT GROUP: Add Button & Minimalist Mode ─────────────────────────
        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::Plus),
            "Add Button",
            false,
            true,
            false,
            true,
            theme,
        )
        .on_hover_text("Bind a new audio input or output button (opens in an external dialog window)")
        .clicked()
        {
            let new_btn = create_new_button_from_audio(audio, config.buttons.len());
            config.buttons.push(new_btn);
            editor.selected_button_idx = Some(config.buttons.len() - 1);
            changed = true;
        }

        if pill_button_with_icon(
            ui,
            Some(ToolbarIcon::Minimalist),
            "Minimalist",
            false,
            true,
            false,
            true,
            theme,
        )
        .on_hover_text(
            "Strip all window bars and show strictly the button grid.\n• Drag empty space/gaps between cards (or Alt+Drag / Right-Drag) to move window\n• Drag cards to reorder\n• Right-click anywhere for Quick Actions menu\n• Click ⋮ on any card to customize",
        )
        .clicked()
        {
            *enter_minimalist_requested = true;
            changed = true;
        }
    });

    changed
}

/// Fixed dimensions for the Customize Button dialog (non-resizable).
const CUSTOMIZE_DIALOG_WIDTH: f32 = 488.0;
const CUSTOMIZE_DIALOG_HEIGHT: f32 = 656.0;

pub fn button_editor_viewport_id() -> ViewportId {
    ViewportId::from_hash_of("lyre_external_button_editor_viewport")
}

pub fn context_menu_viewport_id() -> ViewportId {
    ViewportId::from_hash_of("lyre_context_menu_viewport")
}

pub fn visualizer_picker_viewport_id() -> ViewportId {
    ViewportId::from_hash_of("lyre_visualizer_picker_viewport")
}

pub fn mini_mixer_viewport_id() -> ViewportId {
    ViewportId::from_hash_of("lyre_mini_mixer_viewport")
}

/// Renders the per-button customization dialog inside an **independent native OS viewport**
/// (`ctx.show_viewport_immediate`) positioned on the **same monitor** as the main app window.
pub fn render_button_editor_modal(
    ctx: &Context,
    main_hwnd: Option<isize>,
    config: &mut AppConfig,
    audio: &mut AudioEngine,
    editor: &mut EditorState,
    icon_cache: &mut IconCache,
) -> bool {
    let Some(idx) = editor.selected_button_idx else {
        editor.was_open = false;
        editor.dialog_spawn_pos = None;
        return false;
    };
    if idx >= config.buttons.len() {
        editor.selected_button_idx = None;
        editor.was_open = false;
        editor.dialog_spawn_pos = None;
        return false;
    }

    let dialog_w = CUSTOMIZE_DIALOG_WIDTH;
    let dialog_h = CUSTOMIZE_DIALOG_HEIGHT;
    let just_opened = !editor.was_open;

    if just_opened || editor.dialog_spawn_pos.is_none() {
        let pos = main_hwnd
            .and_then(|hwnd| {
                compute_same_monitor_dialog_pos(hwnd, dialog_w, dialog_h, ctx.pixels_per_point())
            })
            .or_else(|| {
                let x = config.window.x?;
                let y = config.window.y?;
                Some([
                    x + (config.window.width - dialog_w) * 0.5,
                    (y - 60.0).max(-4000.0),
                ])
            });
        editor.dialog_spawn_pos = pos;
        editor.was_open = true;
    }

    let mut changed = false;
    let mut close_dialog = false;
    let mut delete_requested = false;
    let mut move_delta: isize = 0;

    let total_buttons = config.buttons.len();
    let theme = config.window.theme_mode;

    let viewport_id = button_editor_viewport_id();
    let mut viewport_builder = ViewportBuilder::default()
        .with_title(format!("Lyre — Customize Button #{}", idx + 1))
        .with_inner_size([dialog_w, dialog_h])
        .with_min_inner_size([dialog_w, dialog_h])
        .with_max_inner_size([dialog_w, dialog_h])
        .with_always_on_top()
        .with_taskbar(false)
        .with_maximize_button(false)
        .with_resizable(false);

    if let Some(icon) = crate::tray::load_embedded_egui_icon() {
        viewport_builder = viewport_builder.with_icon(std::sync::Arc::new(icon));
    }

    if let Some(pos) = editor.dialog_spawn_pos {
        viewport_builder = viewport_builder.with_position(Pos2::new(pos[0], pos[1]));
    }

    let spawn_pos_for_first_frame = if just_opened {
        editor.dialog_spawn_pos
    } else {
        None
    };

    ctx.show_viewport_immediate(viewport_id, viewport_builder, |vp_ctx, class| {
        if just_opened || vp_ctx.style().visuals.dark_mode != (theme == ThemeMode::Dark) {
            apply_theme(vp_ctx, theme);
        }

        // Lock window to fixed non-resizable dimensions
        if just_opened {
            vp_ctx.send_viewport_cmd(ViewportCommand::Resizable(false));
            vp_ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(dialog_w, dialog_h)));
        }

        if let Some(pos) = spawn_pos_for_first_frame {
            vp_ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(pos[0], pos[1])));
        }

        if vp_ctx.input(|i| i.viewport().close_requested()) {
            close_dialog = true;
        }

        let (panel_bg, card_bg, card_border, label_muted) = match theme {
            ThemeMode::Dark => (
                Color32::from_rgb(13, 14, 17),   // #0D0E11 carbon canvas
                Color32::from_rgb(20, 22, 27),   // #14161B matte card
                Color32::from_rgb(36, 39, 48),   // #242730 hairline border
                Color32::from_rgb(142, 148, 164),
            ),
            ThemeMode::Light => (
                Color32::from_rgb(244, 245, 248),
                Color32::from_rgb(255, 255, 255),
                Color32::from_rgb(218, 222, 232),
                Color32::from_rgb(100, 105, 118),
            ),
        };

        let section_card_frame = EguiFrame::none()
            .fill(card_bg)
            .stroke(Stroke::new(1.0, card_border))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(12.0, 10.0));

        let mut render_contents = |ui: &mut Ui| {
            ScrollArea::vertical().show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 9.0);
                let btn = &mut config.buttons[idx];
                let [ar, ag, ab] = parse_hex_color(&btn.color_hex).unwrap_or([0x06, 0xB6, 0xD4]);
                let accent_color = Color32::from_rgb(ar, ag, ab);

                // =========================================================================
                // SECTION 1: AUDIO ROUTING (Device Type + Bound Endpoint)
                // =========================================================================
                section_card_frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("AUDIO ROUTING")
                            .size(10.5)
                            .strong()
                            .color(label_muted),
                    );
                    ui.add_space(2.0);

                    // Segmented Output vs Input cards with icons
                    ui.columns(2, |cols| {
                        if draw_direction_segment_tile(
                            &mut cols[0],
                            "Output Device",
                            "Speakers, Headphones, DAC",
                            PresetIcon::Headphones,
                            btn.direction == EndpointDirection::Output,
                            accent_color,
                            theme,
                            icon_cache,
                        )
                        .clicked()
                            && btn.direction != EndpointDirection::Output
                        {
                            btn.direction = EndpointDirection::Output;
                            if let Some(first) = audio
                                .snapshot()
                                .outputs
                                .iter()
                                .find(|ep| !crate::audio::is_sonar_virtual_name(&ep.name))
                                .or_else(|| audio.snapshot().outputs.first())
                            {
                                btn.device_id = first.id.clone();
                                btn.title = shorten_device_title(&first.name);
                                btn.icon = IconSource::Preset(PresetIcon::infer_from_name(
                                    &first.name,
                                    EndpointDirection::Output,
                                ));
                            }
                            changed = true;
                        }

                        if draw_direction_segment_tile(
                            &mut cols[1],
                            "Input Device",
                            "Studio Mic, Headset Mic",
                            PresetIcon::Microphone,
                            btn.direction == EndpointDirection::Input,
                            accent_color,
                            theme,
                            icon_cache,
                        )
                        .clicked()
                            && btn.direction != EndpointDirection::Input
                        {
                            btn.direction = EndpointDirection::Input;
                            if let Some(first) = audio
                                .snapshot()
                                .inputs
                                .iter()
                                .find(|ep| !crate::audio::is_sonar_virtual_name(&ep.name))
                                .or_else(|| audio.snapshot().inputs.first())
                            {
                                btn.device_id = first.id.clone();
                                btn.title = shorten_device_title(&first.name);
                                btn.icon = IconSource::Preset(PresetIcon::infer_from_name(
                                    &first.name,
                                    EndpointDirection::Input,
                                ));
                            }
                            changed = true;
                        }
                    });

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Bound Windows Audio Endpoint")
                            .size(12.0)
                            .color(label_muted),
                    );

                    let endpoints = match btn.direction {
                        EndpointDirection::Output => &audio.snapshot().outputs,
                        EndpointDirection::Input => &audio.snapshot().inputs,
                    };
                    let current_ep_name = endpoints
                        .iter()
                        .find(|ep| ep.id == btn.device_id)
                        .map(|ep| ep.name.clone())
                        .unwrap_or_else(|| "Unbound / Disconnected Device".to_string());

                    egui::ComboBox::from_id_salt("endpoint_selector_combo")
                        .width(ui.available_width())
                        .selected_text(RichText::new(current_ep_name).size(13.0))
                        .show_ui(ui, |ui| {
                            for ep in endpoints {
                                let is_selected = ep.id == btn.device_id;
                                let is_active_now = audio.is_device_active(&ep.id, btn.direction);
                                let label = if is_active_now {
                                    format!("● {} (Active)", ep.name)
                                } else {
                                    ep.name.clone()
                                };
                                if ui.selectable_label(is_selected, label).clicked() {
                                    btn.device_id = ep.id.clone();
                                    btn.title = shorten_device_title(&ep.name);
                                    btn.icon = IconSource::Preset(PresetIcon::infer_from_name(
                                        &ep.name,
                                        btn.direction,
                                    ));
                                    changed = true;
                                }
                            }
                        });

                    ui.add_space(4.0);
                    if draw_toggle_switch(
                        ui,
                        &mut btn.auto_switch_on_connect,
                        "Auto-Switch When Connected / Powered On",
                        accent_color,
                        theme,
                    ) {
                        changed = true;
                    }
                });

                // =========================================================================
                // SECTION 2: LABEL, BADGE & ACCENT COLOR
                // =========================================================================
                section_card_frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("BUTTON APPEARANCE & COLOR")
                            .size(10.5)
                            .strong()
                            .color(label_muted),
                    );
                    ui.add_space(2.0);

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Title:").size(12.0));
                        let resp = ui.add_sized(
                            [ui.available_width(), 24.0],
                            egui::TextEdit::singleline(&mut btn.title),
                        );
                        if resp.changed() {
                            changed = true;
                        }
                    });

                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                        if draw_toggle_switch(
                            ui,
                            &mut btn.show_label,
                            "Show Text Title",
                            accent_color,
                            theme,
                        ) {
                            changed = true;
                        }
                        if draw_toggle_switch(
                            ui,
                            &mut btn.badge_enabled,
                            "Corner Number Badge",
                            accent_color,
                            theme,
                        ) {
                            changed = true;
                        }
                        if btn.badge_enabled {
                            if ui
                                .add(
                                    egui::DragValue::new(&mut btn.badge_number)
                                        .range(1..=99)
                                        .speed(0.2),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });

                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Accent Color:").size(12.0));
                        let mut rgb = parse_hex_color(&btn.color_hex).unwrap_or([0x3B, 0x82, 0xF6]);
                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                            btn.color_hex = format_hex_color(rgb);
                            changed = true;
                        }
                        ui.monospace(RichText::new(&btn.color_hex).size(11.8));

                        ui.add_space(4.0);
                        let sel_ring_col = match theme {
                            ThemeMode::Dark => Color32::WHITE,
                            ThemeMode::Light => Color32::from_rgb(24, 26, 34),
                        };
                        for &swatch_hex in &DEFAULT_COLOR_PALETTE {
                            if let Some([r, g, b]) = parse_hex_color(swatch_hex) {
                                let c = Color32::from_rgb(r, g, b);
                                let is_sel = btn.color_hex.eq_ignore_ascii_case(swatch_hex);
                                let (rect, resp) =
                                    ui.allocate_exact_size(Vec2::new(20.0, 20.0), Sense::click());
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                // Uniform matte swatch (zero two-tone band)
                                ui.painter().rect_filled(rect, 6.0, c);
                                if is_sel {
                                    ui.painter().rect_stroke(
                                        rect.expand(1.5),
                                        7.0,
                                        Stroke::new(1.8, sel_ring_col),
                                    );
                                }
                                if resp.clicked() {
                                    btn.color_hex = swatch_hex.to_string();
                                    changed = true;
                                }
                            }
                        }
                    });
                });

                // =========================================================================
                // SECTION 3: ICON PRESETS + PROMINENT CUSTOM IMAGE UPLOADER
                // =========================================================================
                section_card_frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("BUILT-IN STUDIO ICON PRESETS")
                            .size(10.5)
                            .strong()
                            .color(label_muted),
                    );
                    ui.add_space(2.0);

                    // Visual Grid of the 7 Built-In Vector Presets (with actual SVG icons!)
                    let avail_w = ui.available_width();
                    let cols_count = 4usize;
                    let spacing = 6.0;
                    let tile_w = ((avail_w - spacing * (cols_count as f32 - 1.0))
                        / cols_count as f32)
                        .max(72.0);
                    let tile_h = 54.0;

                    for row in PresetIcon::ALL.chunks(cols_count) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = spacing;
                            for &preset in row {
                                let is_sel = btn.icon == IconSource::Preset(preset);
                                if draw_preset_icon_tile(
                                    ui,
                                    Vec2::new(tile_w, tile_h),
                                    preset,
                                    is_sel,
                                    accent_color,
                                    theme,
                                    icon_cache,
                                )
                                .clicked()
                                {
                                    btn.icon = IconSource::Preset(preset);
                                    changed = true;
                                }
                            }
                        });
                    }

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("CUSTOM IMAGE")
                            .size(10.5)
                            .strong()
                            .color(label_muted),
                    );
                    ui.add_space(2.0);

                    // Prominent, Visually Distinct Custom Image Upload Button Card
                    if draw_prominent_upload_button(
                        ui,
                        &btn.icon,
                        accent_color,
                        theme,
                        icon_cache,
                    )
                    .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_title("Select Custom Button Image or Icon")
                            .add_filter(
                                "Images & Icons (.png, .webp, .svg, .ico, .jpg)",
                                &["png", "webp", "svg", "ico", "jpg", "jpeg", "bmp"],
                            )
                            .pick_file()
                        {
                            btn.icon = IconSource::CustomPath(path);
                            icon_cache.clear();
                            changed = true;
                        }
                    }
                });
            });
        };

        let mut render_footer = |ui: &mut Ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                if pill_button_with_icon(
                    ui,
                    Some(ToolbarIcon::ArrowLeft),
                    "Move Left",
                    false,
                    false,
                    false,
                    idx > 0,
                    theme,
                )
                .clicked()
                    && idx > 0
                {
                    move_delta = -1;
                }

                if pill_button_with_icon(
                    ui,
                    Some(ToolbarIcon::ArrowRight),
                    "Move Right",
                    false,
                    false,
                    false,
                    idx + 1 < total_buttons,
                    theme,
                )
                .clicked()
                    && idx + 1 < total_buttons
                {
                    move_delta = 1;
                }

                if pill_button_with_icon(
                    ui,
                    Some(ToolbarIcon::Trash),
                    "Delete Button",
                    false,
                    false,
                    true,
                    true,
                    theme,
                )
                .clicked()
                {
                    delete_requested = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill_button_with_icon(
                        ui,
                        Some(ToolbarIcon::Check),
                        "Done",
                        true,
                        true,
                        false,
                        true,
                        theme,
                    )
                    .clicked()
                    {
                        close_dialog = true;
                    }
                });
            });
        };

        if class == ViewportClass::Embedded {
            let mut open = true;
            egui::Window::new(format!("Customize Button #{}", idx + 1))
                .open(&mut open)
                .show(vp_ctx, |ui| {
                    render_contents(ui);
                    ui.add_space(6.0);
                    render_footer(ui);
                });
            if !open {
                close_dialog = true;
            }
        } else {
            TopBottomPanel::bottom("lyre_editor_footer")
                .frame(
                    EguiFrame::none()
                        .fill(card_bg)
                        .stroke(Stroke::new(1.0, card_border))
                        .inner_margin(Margin::symmetric(14.0, 9.0)),
                )
                .show(vp_ctx, render_footer);

            CentralPanel::default()
                .frame(
                    EguiFrame::none()
                        .fill(panel_bg)
                        .inner_margin(Margin::symmetric(14.0, 12.0)),
                )
                .show(vp_ctx, render_contents);
        }

        if close_dialog || delete_requested {
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            vp_ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    });

    if close_dialog {
        editor.selected_button_idx = None;
        editor.was_open = false;
        editor.dialog_spawn_pos = None;
        ctx.send_viewport_cmd_to(viewport_id, ViewportCommand::Visible(false));
        ctx.send_viewport_cmd_to(viewport_id, ViewportCommand::Close);
    }

    if delete_requested {
        config.buttons.remove(idx);
        editor.selected_button_idx = None;
        editor.was_open = false;
        editor.dialog_spawn_pos = None;
        ctx.send_viewport_cmd_to(viewport_id, ViewportCommand::Visible(false));
        ctx.send_viewport_cmd_to(viewport_id, ViewportCommand::Close);
        changed = true;
    } else if move_delta != 0 {
        let new_idx =
            ((idx as isize) + move_delta).clamp(0, (total_buttons as isize) - 1) as usize;
        if new_idx != idx {
            config.buttons.swap(idx, new_idx);
            editor.selected_button_idx = Some(new_idx);
            changed = true;
        }
    }

    changed
}

/// Draws a uniform matte segmented card for selecting `Output Device` vs `Input Device`.
#[allow(clippy::too_many_arguments)]
fn draw_direction_segment_tile(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    icon_preset: PresetIcon,
    selected: bool,
    accent: Color32,
    theme: ThemeMode,
    icon_cache: &mut IconCache,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 44.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let [ar, ag, ab, _] = accent.to_array();
    let (bg, border, title_col, sub_col) = match theme {
        ThemeMode::Dark => {
            if selected {
                (
                    Color32::from_rgba_unmultiplied(ar, ag, ab, 28),
                    accent,
                    Color32::WHITE,
                    Color32::from_rgb(188, 194, 210),
                )
            } else if resp.hovered() {
                (
                    Color32::from_rgb(28, 31, 38),
                    Color32::from_rgb(64, 69, 82),
                    Color32::from_rgb(230, 232, 240),
                    Color32::from_rgb(144, 150, 166),
                )
            } else {
                (
                    Color32::from_rgb(16, 18, 22),
                    Color32::from_rgb(38, 41, 50),
                    Color32::from_rgb(202, 206, 218),
                    Color32::from_rgb(126, 132, 146),
                )
            }
        }
        ThemeMode::Light => {
            if selected {
                (
                    Color32::from_rgba_unmultiplied(ar, ag, ab, 26),
                    accent,
                    Color32::from_rgb(18, 20, 26),
                    Color32::from_rgb(70, 74, 86),
                )
            } else {
                (
                    Color32::from_rgb(245, 246, 250),
                    Color32::from_rgb(210, 214, 224),
                    Color32::from_rgb(40, 42, 50),
                    Color32::from_rgb(110, 114, 126),
                )
            }
        }
    };

    let rounding = Rounding::same(8.0);
    ui.painter().rect_filled(rect, rounding, bg);
    ui.painter().rect_stroke(
        rect,
        rounding,
        Stroke::new(if selected { 1.5 } else { 1.0 }, border),
    );

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 21.0, rect.center().y),
        Vec2::splat(20.0),
    );
    if let Some(tex) = icon_cache.get_texture(ui.ctx(), &IconSource::Preset(icon_preset), 32.0) {
        ui.painter().image(
            tex.id(),
            icon_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            if selected { accent } else { title_col },
        );
    }

    ui.painter().text(
        Pos2::new(rect.left() + 38.0, rect.center().y - 7.0),
        Align2::LEFT_CENTER,
        title,
        FontId::new(12.5, FontFamily::Proportional),
        title_col,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 38.0, rect.center().y + 8.0),
        Align2::LEFT_CENTER,
        subtitle,
        FontId::new(10.0, FontFamily::Proportional),
        sub_col,
    );

    resp
}

/// Draws a uniform matte visual icon tile for one of the 7 built-in studio SVG presets.
fn draw_preset_icon_tile(
    ui: &mut Ui,
    size: Vec2,
    preset: PresetIcon,
    selected: bool,
    accent: Color32,
    theme: ThemeMode,
    icon_cache: &mut IconCache,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let [ar, ag, ab, _] = accent.to_array();
    let (bg, border, icon_tint, text_col) = match theme {
        ThemeMode::Dark => {
            if selected {
                (
                    Color32::from_rgba_unmultiplied(ar, ag, ab, 32),
                    accent,
                    Color32::WHITE,
                    Color32::WHITE,
                )
            } else if resp.hovered() {
                (
                    Color32::from_rgb(28, 31, 38),
                    Color32::from_rgb(68, 73, 86),
                    Color32::from_rgb(240, 242, 248),
                    Color32::from_rgb(230, 232, 240),
                )
            } else {
                (
                    Color32::from_rgb(16, 18, 22),
                    Color32::from_rgb(38, 41, 50),
                    Color32::from_rgb(186, 192, 206),
                    Color32::from_rgb(172, 178, 192),
                )
            }
        }
        ThemeMode::Light => {
            if selected {
                (
                    Color32::from_rgba_unmultiplied(ar, ag, ab, 28),
                    accent,
                    Color32::from_rgb(18, 20, 26),
                    Color32::from_rgb(18, 20, 26),
                )
            } else {
                (
                    Color32::from_rgb(245, 246, 250),
                    Color32::from_rgb(210, 214, 224),
                    Color32::from_rgb(55, 58, 68),
                    Color32::from_rgb(65, 68, 78),
                )
            }
        }
    };

    let rounding = Rounding::same(8.0);
    // Uniform matte tile fill (zero two-tone band)
    ui.painter().rect_filled(rect, rounding, bg);
    ui.painter().rect_stroke(
        rect,
        rounding,
        Stroke::new(if selected { 1.5 } else { 1.0 }, border),
    );

    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.center().x, rect.top() + 19.0),
        Vec2::splat(22.0),
    );
    if let Some(tex) = icon_cache.get_texture(ui.ctx(), &IconSource::Preset(preset), 48.0) {
        ui.painter().image(
            tex.id(),
            icon_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            icon_tint,
        );
    }

    ui.painter().text(
        Pos2::new(rect.center().x, rect.bottom() - 10.0),
        Align2::CENTER_CENTER,
        preset.display_name(),
        FontId::new(10.5, FontFamily::Proportional),
        text_col,
    );

    resp
}

/// Draws a prominent, visually distinct full-width matte card for uploading a custom image
/// (`.png`, `.webp`, `.svg`, `.ico`, `.jpg`), including a live thumbnail preview and
/// full multi-line text wrapping (`break_anywhere = true`) for long filenames and file paths.
fn draw_prominent_upload_button(
    ui: &mut Ui,
    current_icon: &IconSource,
    accent: Color32,
    theme: ThemeMode,
    icon_cache: &mut IconCache,
) -> egui::Response {
    let avail_w = ui.available_width();
    let is_custom = matches!(current_icon, IconSource::CustomPath(_));
    let [ar, ag, ab, _] = accent.to_array();

    let (title_col, sub_col) = match theme {
        ThemeMode::Dark => (Color32::WHITE, Color32::from_rgb(168, 175, 192)),
        ThemeMode::Light => (
            Color32::from_rgb(18, 20, 26),
            Color32::from_rgb(75, 80, 94),
        ),
    };

    let (primary_text, secondary_text) = if let IconSource::CustomPath(ref path) = current_icon {
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("custom_image");
        (
            format!("Custom Image: {}", fname),
            path.display().to_string(),
        )
    } else {
        (
            "Upload Custom Image…".to_string(),
            "Supports transparent .PNG, .WEBP, .SVG, .ICO, .JPG".to_string(),
        )
    };

    // Wrap both filename and file path cleanly between the left thumbnail (56px) and right CTA button (88px)
    let text_max_width = (avail_w - 56.0 - 88.0).max(110.0);

    let mut primary_job = egui::text::LayoutJob::simple(
        primary_text,
        FontId::new(12.2, FontFamily::Proportional),
        title_col,
        text_max_width,
    );
    primary_job.wrap.break_anywhere = true;
    let primary_galley = ui.fonts(|f| f.layout_job(primary_job));

    let mut secondary_job = egui::text::LayoutJob::simple(
        secondary_text,
        FontId::new(10.4, FontFamily::Proportional),
        sub_col,
        text_max_width,
    );
    secondary_job.wrap.break_anywhere = true;
    let secondary_galley = ui.fonts(|f| f.layout_job(secondary_job));

    let text_block_h = primary_galley.size().y + 3.0 + secondary_galley.size().y;
    let card_h = (text_block_h + 16.0).max(56.0);

    let desired = Vec2::new(avail_w, card_h);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (bg_fill, border_col, badge_bg) = match theme {
        ThemeMode::Dark => {
            let bg = if resp.hovered() {
                Color32::from_rgba_unmultiplied(ar, ag, ab, 32)
            } else if is_custom {
                Color32::from_rgba_unmultiplied(ar, ag, ab, 24)
            } else {
                Color32::from_rgba_unmultiplied(ar, ag, ab, 15)
            };
            let border = if resp.hovered() || is_custom {
                accent
            } else {
                Color32::from_rgba_unmultiplied(ar, ag, ab, 145)
            };
            (
                bg,
                border,
                Color32::from_rgba_unmultiplied(ar, ag, ab, 48),
            )
        }
        ThemeMode::Light => {
            let bg = if resp.hovered() {
                Color32::from_rgba_unmultiplied(ar, ag, ab, 32)
            } else {
                Color32::from_rgba_unmultiplied(ar, ag, ab, 16)
            };
            (
                bg,
                accent,
                Color32::from_rgba_unmultiplied(ar, ag, ab, 36),
            )
        }
    };

    let rounding = Rounding::same(9.0);
    // Uniform matte background (zero two-tone band)
    ui.painter().rect_filled(rect, rounding, bg_fill);
    ui.painter().rect_stroke(
        rect,
        rounding,
        Stroke::new(if is_custom || resp.hovered() { 1.6 } else { 1.1 }, border_col),
    );

    // Left icon container (shows either live custom image thumbnail or an Upload vector icon)
    let thumb_box = Rect::from_center_size(
        Pos2::new(rect.left() + 29.0, rect.center().y),
        Vec2::splat(36.0),
    );
    ui.painter()
        .rect_filled(thumb_box, Rounding::same(7.0), badge_bg);

    if is_custom {
        if let Some(tex) = icon_cache.get_texture(ui.ctx(), current_icon, 64.0) {
            ui.painter().image(
                tex.id(),
                thumb_box.shrink(3.0),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    } else {
        // Draw crisp vector Upload Arrow + Tray icon
        let p = ui.painter();
        let c = thumb_box.center();
        let stroke = Stroke::new(1.9, Color32::WHITE);
        p.line_segment([Pos2::new(c.x, c.y + 5.0), Pos2::new(c.x, c.y - 7.0)], stroke);
        p.line_segment(
            [Pos2::new(c.x - 4.5, c.y - 2.5), Pos2::new(c.x, c.y - 7.0)],
            stroke,
        );
        p.line_segment(
            [Pos2::new(c.x + 4.5, c.y - 2.5), Pos2::new(c.x, c.y - 7.0)],
            stroke,
        );
        p.line_segment(
            [Pos2::new(c.x - 7.0, c.y + 4.0), Pos2::new(c.x - 7.0, c.y + 8.0)],
            stroke,
        );
        p.line_segment(
            [Pos2::new(c.x - 7.0, c.y + 8.0), Pos2::new(c.x + 7.0, c.y + 8.0)],
            stroke,
        );
        p.line_segment(
            [Pos2::new(c.x + 7.0, c.y + 8.0), Pos2::new(c.x + 7.0, c.y + 4.0)],
            stroke,
        );
    }

    let text_top_y = rect.center().y - text_block_h * 0.5;
    let text_left_x = rect.left() + 56.0;
    ui.painter().galley(
        Pos2::new(text_left_x, text_top_y),
        primary_galley.clone(),
        title_col,
    );
    ui.painter().galley(
        Pos2::new(text_left_x, text_top_y + primary_galley.size().y + 3.0),
        secondary_galley,
        sub_col,
    );

    // Right-side "Browse…" / "Change" pill badge inside the upload card
    let cta_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 44.0, rect.center().y),
        Vec2::new(68.0, 24.0),
    );
    ui.painter()
        .rect_filled(cta_rect, Rounding::same(6.0), accent);
    ui.painter().text(
        cta_rect.center(),
        Align2::CENTER_CENTER,
        if is_custom { "Change" } else { "Browse…" },
        FontId::new(11.5, FontFamily::Proportional),
        Color32::WHITE,
    );

    resp
}

/// Renders the custom **Linear / Raycast Matte Obsidian** right-click context window
/// inside an independent frameless native OS viewport (`ctx.show_viewport_immediate`).
/// Because it is a standalone OS popup window, it extends freely outside even a tiny main window.
pub fn render_context_menu_viewport(
    ctx: &Context,
    config: &AppConfig,
    audio: &AudioEngine,
    editor: &mut EditorState,
) -> ContextMenuAction {
    let Some(mut menu_state) = editor.context_menu.clone() else {
        return ContextMenuAction::None;
    };

    // Validate button index if one was targeted
    if let Some(idx) = menu_state.target_button_idx {
        if idx >= config.buttons.len() {
            menu_state.target_button_idx = None;
        }
    }

    let has_target_btn = menu_state.target_button_idx.is_some();
    let menu_w = CONTEXT_MENU_WIDTH;
    let menu_h = if has_target_btn {
        CONTEXT_MENU_HEIGHT_WITH_BTN
    } else {
        CONTEXT_MENU_HEIGHT_NO_BTN
    };
    let theme = config.window.theme_mode;

    let viewport_id = context_menu_viewport_id();
    let viewport_builder = ViewportBuilder::default()
        .with_title("Lyre — Quick Context Menu")
        .with_decorations(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_resizable(false)
        .with_inner_size([menu_w, menu_h])
        .with_position(Pos2::new(menu_state.spawn_pos[0], menu_state.spawn_pos[1]));

    let mut chosen_action = ContextMenuAction::None;
    let mut should_close = false;
    let mut tab_next = menu_state.active_tab;
    let just_opened = menu_state.just_opened;
    let spawn_pos = menu_state.spawn_pos;
    let spawn_physical_pos = menu_state.spawn_physical_pos;

    let outputs_muted = audio.are_outputs_muted();
    let inputs_muted = audio.are_inputs_muted();
    let minimalist_mode = config.window.minimalist_mode;
    let dark_mode = theme == ThemeMode::Dark;
    let labels_shown = config.buttons.iter().any(|b| b.show_label);
    let vu_meter_shown = config.window.show_vu_meter;
    let always_on_top = config.window.always_on_top;
    let launch_at_startup = config.window.launch_at_startup;
    let compact_strip_mode = config.window.compact_strip_mode;
    let magnetic_snap = config.window.magnetic_snap;
    let dock_auto_hide = config.window.dock_auto_hide;
    let watchdog_enabled = config.window.watchdog_enabled;
    let hide_from_taskbar = config.window.hide_from_taskbar;
    let layout_locked = config.window.layout_locked;

    let target_btn_info = menu_state.target_button_idx.and_then(|idx| {
        config.buttons.get(idx).map(|b| {
            let [r, g, b_ch] = parse_hex_color(&b.color_hex).unwrap_or([59, 130, 246]);
            let accent = Color32::from_rgb(r, g, b_ch);
            let is_active = audio.is_device_active(&b.device_id, b.direction);
            let is_muted = audio.is_device_muted(&b.device_id, b.direction);
            (idx, b.title.clone(), b.direction, accent, is_active, is_muted)
        })
    });

    ctx.show_viewport_immediate(viewport_id, viewport_builder, |vp_ctx, _class| {
        if just_opened || vp_ctx.style().visuals.dark_mode != (theme == ThemeMode::Dark) {
            apply_theme(vp_ctx, theme);
        }
        vp_ctx.style_mut(|s| {
            s.interaction.tooltip_delay = 0.85;
            // Keep wrapped tooltips comfortably narrower than the 304px context menu viewport
            s.spacing.tooltip_width = 244.0;
        });

        if just_opened {
            if let Some([px_x, px_y]) = spawn_physical_pos {
                // Exact Win32 SetWindowPos avoids winit's mixed-DPI negative-coordinate shift on multi-monitor setups
                if !position_window_by_title_win32("Lyre — Quick Context Menu", px_x, px_y) {
                    vp_ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(
                        spawn_pos[0],
                        spawn_pos[1],
                    )));
                }
            } else {
                vp_ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(
                    spawn_pos[0],
                    spawn_pos[1],
                )));
            }
            vp_ctx.send_viewport_cmd(ViewportCommand::Focus);
        }

        let focused = vp_ctx.input(|i| i.viewport().focused);
        if focused == Some(true) {
            menu_state.had_focus = true;
        }
        if vp_ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
            should_close = true;
        } else if (menu_state.had_focus
            || menu_state.opened_at.elapsed() > Duration::from_millis(320))
            && focused == Some(false)
        {
            should_close = true;
        }

        let (canvas_bg, outer_border, card_bg, card_border, section_label_col, divider_col) =
            match theme {
                ThemeMode::Dark => (
                    Color32::from_rgb(13, 14, 18),   // #0D0E12 deep obsidian canvas
                    Color32::from_rgb(44, 49, 62),   // #2C313E crisp outer 1px border
                    Color32::from_rgb(19, 21, 27),   // #13151B uniform matte card
                    Color32::from_rgb(34, 38, 48),   // #222630 card hairline border
                    Color32::from_rgb(122, 128, 144),
                    Color32::from_rgb(32, 36, 45),
                ),
                ThemeMode::Light => (
                    Color32::from_rgb(245, 246, 250),
                    Color32::from_rgb(198, 204, 218),
                    Color32::from_rgb(255, 255, 255),
                    Color32::from_rgb(220, 224, 234),
                    Color32::from_rgb(104, 110, 124),
                    Color32::from_rgb(222, 226, 236),
                ),
            };

        let default_accent = target_btn_info
            .as_ref()
            .map(|(_, _, _, acc, _, _)| *acc)
            .unwrap_or(Color32::from_rgb(59, 130, 246));

        CentralPanel::default()
            .frame(
                EguiFrame::none()
                    .fill(canvas_bg)
                    .stroke(Stroke::new(1.0, outer_border))
                    .inner_margin(Margin::symmetric(10.0, 9.0)),
            )
            .show(vp_ctx, |ui| {
                // Subtle 1px top-edge specular rim along the actual outer window border (never inside content)
                if theme == ThemeMode::Dark {
                    let outer_rect = vp_ctx.screen_rect();
                    vp_ctx.layer_painter(egui::LayerId::new(
                        egui::Order::Foreground,
                        egui::Id::new("lyre_ctx_menu_rim"),
                    )).line_segment(
                        [
                            Pos2::new(outer_rect.left() + 10.0, outer_rect.top() + 1.0),
                            Pos2::new(outer_rect.right() - 10.0, outer_rect.top() + 1.0),
                        ],
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 16)),
                    );
                }

                // ── Top Header Bar (Vertically-centered Title, Pill Tag & Close '×') ──
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 22.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if let Some((_, ref title, dir, accent, is_active, is_muted)) =
                            target_btn_info
                        {
                            let dot_col = if is_muted {
                                Color32::from_rgb(239, 68, 68)
                            } else if is_active {
                                Color32::from_rgb(34, 197, 94)
                            } else {
                                accent
                            };
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_rect.center(), 4.0, dot_col);
                            ui.label(
                                RichText::new(shorten_device_title(title))
                                    .size(12.2)
                                    .strong(),
                            );
                            let dir_tag = match dir {
                                EndpointDirection::Output => "OUT",
                                EndpointDirection::Input => "MIC",
                            };
                            let (tag_rect, _) =
                                ui.allocate_exact_size(Vec2::new(30.0, 16.0), Sense::hover());
                            let tag_bg = if theme == ThemeMode::Dark {
                                Color32::from_rgb(28, 31, 40)
                            } else {
                                Color32::from_rgb(232, 235, 244)
                            };
                            ui.painter()
                                .rect_filled(tag_rect, Rounding::same(4.0), tag_bg);
                            ui.painter().text(
                                tag_rect.center(),
                                Align2::CENTER_CENTER,
                                dir_tag,
                                FontId::new(9.5, FontFamily::Proportional),
                                section_label_col,
                            );
                        } else {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                3.6,
                                Color32::from_rgb(59, 130, 246),
                            );
                            ui.label(
                                RichText::new("LYRE QUICK ACTIONS")
                                    .size(10.5)
                                    .strong()
                                    .color(section_label_col),
                            );
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (close_rect, close_resp) =
                                ui.allocate_exact_size(Vec2::new(22.0, 20.0), Sense::click());
                            if close_resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                ui.painter().rect_filled(
                                    close_rect,
                                    Rounding::same(5.0),
                                    if theme == ThemeMode::Dark {
                                        Color32::from_rgb(34, 38, 48)
                                    } else {
                                        Color32::from_rgb(226, 230, 240)
                                    },
                                );
                            }
                            ui.painter().text(
                                close_rect.center(),
                                Align2::CENTER_CENTER,
                                "×",
                                FontId::new(14.0, FontFamily::Proportional),
                                section_label_col,
                            );
                            if close_resp.clicked() {
                                should_close = true;
                            }
                        });
                    },
                );

                ui.add_space(6.0);

                // ── Compact 3-Tab Segmented Bar (`Quick` | `Look` | `Window`) ────────
                let tab_accent = target_btn_info
                    .as_ref()
                    .map(|(_, _, _, acc, _, _)| *acc)
                    .unwrap_or(default_accent);
                let (seg_rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 26.0),
                    Sense::hover(),
                );
                ui.painter()
                    .rect_filled(seg_rect, Rounding::same(8.0), card_bg);
                ui.painter()
                    .rect_stroke(seg_rect, Rounding::same(8.0), Stroke::new(1.0, card_border));

                let tab_w = (seg_rect.width() - 6.0) / 3.0;
                for (i, (tab, label)) in [
                    (ContextMenuTab::Quick, "Quick"),
                    (ContextMenuTab::Look, "Look"),
                    (ContextMenuTab::Window, "Window"),
                ]
                .into_iter()
                .enumerate()
                {
                    let btn_rect = Rect::from_min_size(
                        Pos2::new(
                            seg_rect.left() + 3.0 + (i as f32) * tab_w,
                            seg_rect.top() + 3.0,
                        ),
                        Vec2::new(tab_w, seg_rect.height() - 6.0),
                    );
                    let resp = ui.interact(btn_rect, ui.id().with(("ctx_tab", i)), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let selected = tab_next == tab;
                    if selected {
                        ui.painter().rect_filled(
                            btn_rect,
                            Rounding::same(5.5),
                            Color32::from_rgba_unmultiplied(
                                tab_accent.r(),
                                tab_accent.g(),
                                tab_accent.b(),
                                if theme == ThemeMode::Dark { 34 } else { 26 },
                            ),
                        );
                        ui.painter().rect_stroke(
                            btn_rect,
                            Rounding::same(5.5),
                            Stroke::new(
                                1.0,
                                Color32::from_rgba_unmultiplied(
                                    tab_accent.r(),
                                    tab_accent.g(),
                                    tab_accent.b(),
                                    130,
                                ),
                            ),
                        );
                    }
                    let txt_col = if selected {
                        if theme == ThemeMode::Dark {
                            Color32::WHITE
                        } else {
                            Color32::from_rgb(15, 23, 42)
                        }
                    } else {
                        section_label_col
                    };
                    ui.painter().text(
                        btn_rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::new(11.2, FontFamily::Proportional),
                        txt_col,
                    );
                    if resp.clicked() {
                        tab_next = tab;
                    }
                }

                ui.add_space(7.0);

                let group_frame = EguiFrame::none()
                    .fill(card_bg)
                    .stroke(Stroke::new(1.0, card_border))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(6.0, 5.0));

                match tab_next {
                    ContextMenuTab::Quick => {
                        if let Some((idx, _, _, _accent, is_active, is_muted)) = target_btn_info {
                            group_frame.show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;

                                let switch_badge = if is_active { "Active" } else { "Switch" };
                                if draw_context_action_row(
                                    ui,
                                    MenuIcon::SetActive,
                                    "Set Active",
                                    Some(switch_badge),
                                    if is_active {
                                        Some(Color32::from_rgb(34, 197, 94))
                                    } else {
                                        None
                                    },
                                    false,
                                    false,
                                    theme,
                                )
                                .on_hover_text("Make this audio device the active Windows & Sonar default.")
                                .clicked()
                                {
                                    chosen_action = ContextMenuAction::SwitchButton(idx);
                                    should_close = true;
                                }

                                if draw_context_toggle_row(
                                    ui,
                                    MenuIcon::MuteOutput,
                                    "Mute Device",
                                    is_muted,
                                    Color32::from_rgb(239, 68, 68),
                                    Some("Mid-Click"),
                                    theme,
                                )
                                .on_hover_text("Mute or unmute just this device (shortcut: middle-click the card).")
                                .clicked()
                                {
                                    chosen_action = ContextMenuAction::ToggleMuteButton(idx);
                                }

                                if draw_context_action_row(
                                    ui,
                                    MenuIcon::Customize,
                                    "Customize",
                                    Some("Edit"),
                                    None,
                                    false,
                                    false,
                                    theme,
                                )
                                .on_hover_text("Edit this button's device, icon, accent color, badge, and auto-switch rule.")
                                .clicked()
                                {
                                    chosen_action = ContextMenuAction::EditButton(idx);
                                    should_close = true;
                                }

                                if draw_context_action_row(
                                    ui,
                                    MenuIcon::Duplicate,
                                    "Duplicate",
                                    Some("Copy"),
                                    None,
                                    false,
                                    false,
                                    theme,
                                )
                                .on_hover_text("Create a copy of this button card in your grid.")
                                .clicked()
                                {
                                    chosen_action = ContextMenuAction::DuplicateButton(idx);
                                    should_close = true;
                                }

                                if draw_context_action_row(
                                    ui,
                                    MenuIcon::Delete,
                                    "Delete",
                                    None,
                                    None,
                                    false,
                                    true,
                                    theme,
                                )
                                .on_hover_text("Remove this button card from Lyre.")
                                .clicked()
                                {
                                    chosen_action = ContextMenuAction::DeleteButton(idx);
                                    should_close = true;
                                }
                            });

                            ui.add_space(6.0);
                        }

                        group_frame.show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;

                            if draw_context_action_row(
                                ui,
                                MenuIcon::AddDevice,
                                "Add Device",
                                Some("New"),
                                None,
                                false,
                                false,
                                theme,
                            )
                            .on_hover_text("Add a new output or microphone button card to your grid.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::AddButton;
                                should_close = true;
                            }

                            if draw_context_action_row(
                                ui,
                                MenuIcon::Mixer,
                                "Mini Mixer",
                                Some("Apps & Ch"),
                                None,
                                true,
                                false,
                                theme,
                            )
                            .on_hover_text("Open floating volume mixer for individual Windows apps and Sonar channels.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::OpenMiniMixer;
                                should_close = true;
                            }

                            if draw_context_action_row(
                                ui,
                                MenuIcon::Visualizer,
                                "Visualizer Studio",
                                Some(config.window.visualizer_style.display_name()),
                                None,
                                true,
                                false,
                                theme,
                            )
                            .on_hover_text("Preview and switch between 5 real-time GPU audio visualizers.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::OpenVisualizerPicker;
                                should_close = true;
                            }

                            let (div_rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 5.0),
                                Sense::hover(),
                            );
                            ui.painter().line_segment(
                                [
                                    Pos2::new(div_rect.left() + 4.0, div_rect.center().y),
                                    Pos2::new(div_rect.right() - 4.0, div_rect.center().y),
                                ],
                                Stroke::new(1.0, divider_col),
                            );

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::MuteOutput,
                                "Mute Outputs",
                                outputs_muted,
                                Color32::from_rgb(239, 68, 68),
                                None,
                                theme,
                            )
                            .on_hover_text("Mute or unmute all configured playback/output devices at once.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleMuteOutputs;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::MuteMic,
                                "Mute Microphones",
                                inputs_muted,
                                Color32::from_rgb(239, 68, 68),
                                None,
                                theme,
                            )
                            .on_hover_text("Mute or unmute all configured microphones at once.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleMuteInputs;
                            }
                        });
                    }
                    ContextMenuTab::Look => {
                        group_frame.show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::Frameless,
                                "Frameless Mode",
                                minimalist_mode,
                                tab_accent,
                                Some("F2"),
                                theme,
                            )
                            .on_hover_text("Hide the title bar and toolbar for a clean buttons-only floating deck.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleMinimalist;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::DarkMode,
                                "Dark Mode",
                                dark_mode,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("Switch between Matte Obsidian dark theme and crisp Light theme.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleTheme;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::Labels,
                                "Button Labels",
                                labels_shown,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("Show or hide device names beneath icons across all cards.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleLabels;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::CompactStrip,
                                "Compact Strip",
                                compact_strip_mode,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("Switch from the square button grid to a slim horizontal pill bar.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleCompactStrip;
                            }

                            let (div_rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 5.0),
                                Sense::hover(),
                            );
                            ui.painter().line_segment(
                                [
                                    Pos2::new(div_rect.left() + 4.0, div_rect.center().y),
                                    Pos2::new(div_rect.right() - 4.0, div_rect.center().y),
                                ],
                                Stroke::new(1.0, divider_col),
                            );

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::Visualizer,
                                "Audio Visualizer",
                                vu_meter_shown,
                                Color32::from_rgb(34, 197, 94),
                                None,
                                theme,
                            )
                            .on_hover_text("Toggle live real-time audio visualizations on the background of active cards.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleVuMeter;
                            }

                            if draw_context_action_row(
                                ui,
                                MenuIcon::Customize,
                                "Visualizer Style",
                                Some(config.window.visualizer_style.display_name()),
                                None,
                                true,
                                false,
                                theme,
                            )
                            .on_hover_text("Open Visualizer Studio to preview and choose your favorite visualizer.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::OpenVisualizerPicker;
                                should_close = true;
                            }
                        });
                    }
                    ContextMenuTab::Window => {
                        group_frame.show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::AlwaysOnTop,
                                "Always on Top",
                                always_on_top,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("Keep Lyre pinned above other desktop windows.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleAlwaysOnTop;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::LockLayout,
                                "Lock Layout",
                                layout_locked,
                                Color32::from_rgb(245, 158, 11),
                                None,
                                theme,
                            )
                            .on_hover_text("Lock window position, size, and button order to prevent accidental drags.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleLayoutLock;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::EdgeSnap,
                                "Edge Snapping",
                                magnetic_snap,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("Magnetically snap Lyre to monitor edges and corners when dragged nearby.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleMagneticSnap;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::AutoHideDock,
                                "Auto-Hide Dock",
                                dock_auto_hide,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("When snapped to a screen edge, tuck into a slim peek strip and slide out on hover.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleDockAutoHide;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::AutoSwitch,
                                "Auto-Switch",
                                watchdog_enabled,
                                Color32::from_rgb(34, 197, 94),
                                None,
                                theme,
                            )
                            .on_hover_text("Automatically switch to devices marked 'Auto-Switch on Connect' when powered on or plugged in.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleWatchdog;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::TrayOnly,
                                "Tray Only",
                                hide_from_taskbar,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("Hide Lyre's Windows Taskbar icon while keeping the widget open on your desktop.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleHideFromTaskbar;
                            }

                            if draw_context_toggle_row(
                                ui,
                                MenuIcon::Startup,
                                "Start with Windows",
                                launch_at_startup,
                                tab_accent,
                                None,
                                theme,
                            )
                            .on_hover_text("Automatically launch Lyre when you sign in to Windows.")
                            .clicked()
                            {
                                chosen_action = ContextMenuAction::ToggleLaunchAtStartup;
                            }
                        });
                    }
                }

                // ── Pinned Footer Actions (Hide to Tray / Quit Lyre) ─────────────────
                let remaining = (ui.available_height() - 32.0).max(6.0);
                ui.add_space(remaining);
                ui.columns(2, |cols| {
                    if draw_context_footer_button(&mut cols[0], "Hide to Tray", false, theme)
                        .on_hover_text("Hide the desktop window into the Windows System Tray.")
                        .clicked()
                    {
                        chosen_action = ContextMenuAction::HideToTray;
                        should_close = true;
                    }
                    if draw_context_footer_button(&mut cols[1], "Quit Lyre", true, theme)
                        .on_hover_text("Save settings and exit Lyre completely.")
                        .clicked()
                    {
                        chosen_action = ContextMenuAction::QuitApp;
                        should_close = true;
                    }
                });
            });

        if should_close {
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            vp_ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    });

    if should_close {
        editor.context_menu = None;
        ctx.send_viewport_cmd_to(viewport_id, ViewportCommand::Visible(false));
        ctx.send_viewport_cmd_to(viewport_id, ViewportCommand::Close);
        ctx.request_repaint();
    } else {
        menu_state.just_opened = false;
        menu_state.active_tab = tab_next;
        editor.context_menu = Some(menu_state);
    }

    chosen_action
}

/// Draws a sleek **Linear / Raycast Matte Obsidian** action row with a crisp vector icon
/// and optional right-hand pill badge + vector chevron (`>`).
#[allow(clippy::too_many_arguments)]
fn draw_context_action_row(
    ui: &mut Ui,
    icon: MenuIcon,
    label: &str,
    right_badge: Option<&str>,
    accent_dot: Option<Color32>,
    has_chevron: bool,
    destructive: bool,
    theme: ThemeMode,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 27.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (hover_bg, hover_border, text_col, icon_col, badge_bg, badge_fg) = match theme {
        ThemeMode::Dark => {
            if destructive {
                (
                    Color32::from_rgba_unmultiplied(239, 68, 68, 30),
                    Color32::from_rgba_unmultiplied(239, 68, 68, 120),
                    Color32::from_rgb(248, 113, 113),
                    Color32::from_rgb(248, 113, 113),
                    Color32::from_rgb(32, 36, 45),
                    Color32::from_rgb(156, 163, 175),
                )
            } else {
                (
                    Color32::from_rgb(30, 34, 43),
                    Color32::from_rgb(50, 56, 70),
                    if resp.hovered() {
                        Color32::WHITE
                    } else {
                        Color32::from_rgb(228, 231, 239)
                    },
                    if resp.hovered() {
                        Color32::from_rgb(226, 232, 240)
                    } else {
                        Color32::from_rgb(140, 149, 168)
                    },
                    Color32::from_rgb(29, 32, 40),
                    Color32::from_rgb(148, 155, 172),
                )
            }
        }
        ThemeMode::Light => {
            if destructive {
                (
                    Color32::from_rgba_unmultiplied(220, 38, 38, 22),
                    Color32::from_rgba_unmultiplied(220, 38, 38, 100),
                    Color32::from_rgb(210, 32, 32),
                    Color32::from_rgb(210, 32, 32),
                    Color32::from_rgb(232, 235, 244),
                    Color32::from_rgb(95, 100, 114),
                )
            } else {
                (
                    Color32::from_rgb(235, 238, 246),
                    Color32::from_rgb(206, 212, 224),
                    Color32::from_rgb(22, 24, 30),
                    if resp.hovered() {
                        Color32::from_rgb(30, 41, 59)
                    } else {
                        Color32::from_rgb(100, 110, 128)
                    },
                    Color32::from_rgb(234, 237, 245),
                    Color32::from_rgb(95, 100, 114),
                )
            }
        }
    };

    if resp.hovered() {
        let rounding = Rounding::same(6.0);
        ui.painter().rect_filled(rect, rounding, hover_bg);
        ui.painter()
            .rect_stroke(rect, rounding, Stroke::new(1.0, hover_border));
    }

    draw_menu_icon(
        ui.painter(),
        Pos2::new(rect.left() + 14.0, rect.center().y),
        icon,
        icon_col,
    );

    ui.painter().text(
        Pos2::new(rect.left() + 28.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.0, FontFamily::Proportional),
        text_col,
    );

    if let Some(badge) = right_badge {
        let font = FontId::new(10.0, FontFamily::Proportional);
        let galley = ui
            .painter()
            .layout_no_wrap(badge.to_string(), font.clone(), badge_fg);
        let dot_extra = if accent_dot.is_some() { 10.0 } else { 0.0 };
        let chev_extra = if has_chevron { 10.0 } else { 0.0 };
        let bw = galley.size().x + 10.0 + dot_extra + chev_extra;
        let badge_rect = Rect::from_center_size(
            Pos2::new(rect.right() - bw * 0.5 - 6.0, rect.center().y),
            Vec2::new(bw, 17.0),
        );
        ui.painter()
            .rect_filled(badge_rect, Rounding::same(4.0), badge_bg);
        let text_x = if let Some(dot_color) = accent_dot {
            ui.painter().circle_filled(
                Pos2::new(badge_rect.left() + 7.0, badge_rect.center().y),
                3.0,
                dot_color,
            );
            badge_rect.left() + 13.5
        } else {
            badge_rect.left() + 5.0
        };
        ui.painter().text(
            Pos2::new(text_x, badge_rect.center().y),
            Align2::LEFT_CENTER,
            badge,
            font,
            badge_fg,
        );
        if has_chevron {
            draw_chevron_right(
                ui.painter(),
                Pos2::new(badge_rect.right() - 6.5, badge_rect.center().y),
                7.0,
                badge_fg,
            );
        }
    } else if has_chevron {
        draw_chevron_right(
            ui.painter(),
            Pos2::new(rect.right() - 10.0, rect.center().y),
            8.0,
            badge_fg,
        );
    }

    resp
}

/// Draws a sleek **Linear / Raycast Matte Obsidian** toggle row with a crisp vector icon & pill switch.
#[allow(clippy::too_many_arguments)]
fn draw_context_toggle_row(
    ui: &mut Ui,
    icon: MenuIcon,
    label: &str,
    active: bool,
    active_accent: Color32,
    shortcut_badge: Option<&str>,
    theme: ThemeMode,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 27.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (hover_bg, hover_border, text_col, icon_col, badge_bg, badge_fg) = match theme {
        ThemeMode::Dark => (
            Color32::from_rgb(30, 34, 43),
            Color32::from_rgb(50, 56, 70),
            if resp.hovered() || active {
                Color32::WHITE
            } else {
                Color32::from_rgb(218, 222, 232)
            },
            if active {
                active_accent
            } else if resp.hovered() {
                Color32::from_rgb(215, 222, 236)
            } else {
                Color32::from_rgb(138, 147, 166)
            },
            Color32::from_rgb(29, 32, 40),
            Color32::from_rgb(142, 148, 164),
        ),
        ThemeMode::Light => (
            Color32::from_rgb(235, 238, 246),
            Color32::from_rgb(206, 212, 224),
            Color32::from_rgb(22, 24, 30),
            if active {
                active_accent
            } else {
                Color32::from_rgb(100, 110, 128)
            },
            Color32::from_rgb(234, 237, 245),
            Color32::from_rgb(95, 100, 114),
        ),
    };

    if resp.hovered() {
        let rounding = Rounding::same(6.0);
        ui.painter().rect_filled(rect, rounding, hover_bg);
        ui.painter()
            .rect_stroke(rect, rounding, Stroke::new(1.0, hover_border));
    }

    draw_menu_icon(
        ui.painter(),
        Pos2::new(rect.left() + 14.0, rect.center().y),
        icon,
        icon_col,
    );

    ui.painter().text(
        Pos2::new(rect.left() + 28.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(12.0, FontFamily::Proportional),
        text_col,
    );

    // Unified 32×17 Linear pill toggle switch on the right
    let switch_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 22.0, rect.center().y),
        Vec2::new(32.0, 17.0),
    );
    let (track_bg, track_border) = if active {
        (active_accent, active_accent)
    } else {
        match theme {
            ThemeMode::Dark => (
                Color32::from_rgb(30, 33, 41),
                Color32::from_rgb(52, 56, 68),
            ),
            ThemeMode::Light => (
                Color32::from_rgb(214, 218, 228),
                Color32::from_rgb(186, 192, 204),
            ),
        }
    };
    ui.painter()
        .rect_filled(switch_rect, Rounding::same(8.5), track_bg);
    ui.painter()
        .rect_stroke(switch_rect, Rounding::same(8.5), Stroke::new(1.0, track_border));

    let knob_x = if active {
        switch_rect.right() - 8.5
    } else {
        switch_rect.left() + 8.5
    };
    ui.painter().circle_filled(
        Pos2::new(knob_x, switch_rect.center().y),
        6.0,
        Color32::WHITE,
    );

    if let Some(badge) = shortcut_badge {
        let font = FontId::new(10.0, FontFamily::Proportional);
        let galley = ui
            .painter()
            .layout_no_wrap(badge.to_string(), font.clone(), badge_fg);
        let bw = galley.size().x + 10.0;
        let badge_rect = Rect::from_center_size(
            Pos2::new(switch_rect.left() - bw * 0.5 - 6.0, rect.center().y),
            Vec2::new(bw, 16.0),
        );
        ui.painter()
            .rect_filled(badge_rect, Rounding::same(4.0), badge_bg);
        ui.painter().text(
            badge_rect.center(),
            Align2::CENTER_CENTER,
            badge,
            font,
            badge_fg,
        );
    }

    resp
}

/// Draws a sleek footer pill button (`Hide to Tray` or `Quit Lyre`) at the bottom of the context window.
fn draw_context_footer_button(
    ui: &mut Ui,
    label: &str,
    destructive: bool,
    theme: ThemeMode,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 28.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (bg, border, text_col) = match theme {
        ThemeMode::Dark => {
            if destructive {
                if resp.hovered() {
                    (
                        Color32::from_rgba_unmultiplied(239, 68, 68, 42),
                        Color32::from_rgb(239, 68, 68),
                        Color32::WHITE,
                    )
                } else {
                    (
                        Color32::from_rgba_unmultiplied(239, 68, 68, 18),
                        Color32::from_rgba_unmultiplied(239, 68, 68, 95),
                        Color32::from_rgb(248, 113, 113),
                    )
                }
            } else if resp.hovered() {
                (
                    Color32::from_rgb(30, 34, 43),
                    Color32::from_rgb(56, 62, 76),
                    Color32::WHITE,
                )
            } else {
                (
                    Color32::from_rgb(19, 21, 27),
                    Color32::from_rgb(36, 40, 50),
                    Color32::from_rgb(208, 213, 225),
                )
            }
        }
        ThemeMode::Light => {
            if destructive {
                if resp.hovered() {
                    (
                        Color32::from_rgba_unmultiplied(220, 38, 38, 34),
                        Color32::from_rgb(220, 38, 38),
                        Color32::from_rgb(185, 28, 28),
                    )
                } else {
                    (
                        Color32::from_rgba_unmultiplied(220, 38, 38, 16),
                        Color32::from_rgba_unmultiplied(220, 38, 38, 105),
                        Color32::from_rgb(200, 30, 30),
                    )
                }
            } else if resp.hovered() {
                (
                    Color32::from_rgb(236, 239, 247),
                    Color32::from_rgb(188, 194, 210),
                    Color32::from_rgb(16, 18, 24),
                )
            } else {
                (
                    Color32::from_rgb(255, 255, 255),
                    Color32::from_rgb(212, 216, 228),
                    Color32::from_rgb(36, 40, 50),
                )
            }
        }
    };

    let rounding = Rounding::same(7.0);
    ui.painter().rect_filled(rect, rounding, bg);
    ui.painter()
        .rect_stroke(rect, rounding, Stroke::new(1.0, border));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::new(12.0, FontFamily::Proportional),
        text_col,
    );

    resp
}

/// Renders the standalone **Linear / Raycast Matte Obsidian — Visualizer Studio** picker window
/// with live 60 FPS animated previews of all 5 real-time audio visualizers.
/// Returns `true` if `config.window.visualizer_style` or `config.window.show_vu_meter` changed.
pub fn render_visualizer_picker_viewport(
    ctx: &egui::Context,
    config: &mut AppConfig,
    audio: &AudioEngine,
    editor: &mut EditorState,
) -> bool {
    if !editor.visualizer_picker_open {
        return false;
    }

    let viewport_id = visualizer_picker_viewport_id();
    let theme = config.window.theme_mode;
    let first_frame = !editor.visualizer_picker_was_open;
    let spawn_pos = editor.visualizer_picker_pos;

    let mut builder = ViewportBuilder::default()
        .with_title("Lyre — Visualizer Studio")
        .with_inner_size([VISUALIZER_PICKER_WIDTH, VISUALIZER_PICKER_HEIGHT])
        .with_min_inner_size([VISUALIZER_PICKER_WIDTH, VISUALIZER_PICKER_HEIGHT])
        .with_max_inner_size([VISUALIZER_PICKER_WIDTH, VISUALIZER_PICKER_HEIGHT])
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false);

    if let Some([x, y]) = spawn_pos {
        builder = builder.with_position([x, y]);
    }

    let mut changed = false;
    let mut should_close = false;

    // Pick a vibrant accent color from the user's active output button (or signature cyan-teal)
    let preview_accent_rgb = config
        .buttons
        .iter()
        .find(|b| audio.is_device_active(&b.device_id, b.direction))
        .and_then(|b| parse_hex_color(&b.color_hex))
        .unwrap_or([34, 211, 238]);
    let preview_accent = Color32::from_rgb(
        preview_accent_rgb[0],
        preview_accent_rgb[1],
        preview_accent_rgb[2],
    );

    let live_fft = audio.latest_spectrum_frame();
    let is_live_audio = live_fft.is_live;

    let now = Instant::now();
    let preview_dt = editor
        .visualizer_preview_last_tick
        .map(|prev| now.duration_since(prev).as_secs_f32().clamp(0.001, 0.05))
        .unwrap_or(0.016);
    editor.visualizer_preview_last_tick = Some(now);

    let mut preview_anim = editor.visualizer_preview_anim.clone();

    ctx.show_viewport_immediate(viewport_id, builder, |vp_ctx, _class| {
        if first_frame || vp_ctx.style().visuals.dark_mode != (theme == ThemeMode::Dark) {
            apply_theme(vp_ctx, theme);
        }

        if first_frame {
            if let Some([x, y]) = spawn_pos {
                vp_ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(x, y)));
            }
            vp_ctx.send_viewport_cmd(ViewportCommand::Focus);
        }

        if vp_ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
            should_close = true;
        }

        let time_s = vp_ctx.input(|i| i.time);
        let target_spectrum = if is_live_audio {
            live_fft.clone()
        } else {
            SpectrumFrame::demo_preview(time_s)
        };
        let target_vu = (target_spectrum.bass * 0.55
            + target_spectrum.mid * 0.35
            + target_spectrum.treble * 0.15)
            .clamp(0.06, 1.0);
        preview_anim.step(&target_spectrum, target_vu, true, preview_dt);
        let preview_vu = (preview_anim.bass * 0.55
            + preview_anim.mid * 0.35
            + preview_anim.treble * 0.15)
            .clamp(0.06, 1.0);

        let (canvas_bg, outer_border, card_bg, card_border, title_col, sub_col) = match theme {
            ThemeMode::Dark => (
                Color32::from_rgb(13, 15, 20),
                Color32::from_rgb(46, 52, 68),
                Color32::from_rgb(20, 23, 31),
                Color32::from_rgb(38, 43, 56),
                Color32::from_rgb(241, 245, 249),
                Color32::from_rgb(142, 152, 172),
            ),
            ThemeMode::Light => (
                Color32::from_rgb(244, 246, 250),
                Color32::from_rgb(206, 212, 226),
                Color32::from_rgb(255, 255, 255),
                Color32::from_rgb(218, 222, 234),
                Color32::from_rgb(15, 23, 42),
                Color32::from_rgb(100, 112, 132),
            ),
        };

        let outer_frame = egui::Frame::none()
            .fill(canvas_bg)
            .stroke(Stroke::new(1.0, outer_border))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(14.0, 12.0));

        egui::CentralPanel::default()
            .frame(outer_frame)
            .show(vp_ctx, |ui| {
                // ── Draggable Header Bar ──────────────────────────────────────────
                let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 28.0),
                    Sense::click_and_drag(),
                );
                if hdr_resp.drag_started_by(egui::PointerButton::Primary) {
                    vp_ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }

                ui.painter().text(
                    Pos2::new(hdr_rect.left() + 2.0, hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Visualizer Studio",
                    FontId::new(14.0, FontFamily::Proportional),
                    title_col,
                );

                // Live Audio / Demo Loop status pill (crisp vector dot, zero Unicode glyphs)
                let (pill_text, pill_col) = if is_live_audio {
                    ("LIVE AUDIO", Color32::from_rgb(34, 197, 94))
                } else {
                    ("LIVE PREVIEW", Color32::from_rgb(56, 189, 248))
                };
                let pill_font = FontId::new(9.5, FontFamily::Proportional);
                let pill_galley = ui
                    .painter()
                    .layout_no_wrap(pill_text.to_string(), pill_font.clone(), pill_col);
                let pill_w = pill_galley.size().x + 20.0;
                let pill_rect = Rect::from_min_size(
                    Pos2::new(hdr_rect.right() - 28.0 - pill_w, hdr_rect.center().y - 9.0),
                    Vec2::new(pill_w, 18.0),
                );
                ui.painter().rect_filled(
                    pill_rect,
                    Rounding::same(9.0),
                    Color32::from_rgba_unmultiplied(pill_col.r(), pill_col.g(), pill_col.b(), 24),
                );
                ui.painter().rect_stroke(
                    pill_rect,
                    Rounding::same(9.0),
                    Stroke::new(
                        0.8,
                        Color32::from_rgba_unmultiplied(
                            pill_col.r(),
                            pill_col.g(),
                            pill_col.b(),
                            110,
                        ),
                    ),
                );
                ui.painter().circle_filled(
                    Pos2::new(pill_rect.left() + 8.0, pill_rect.center().y),
                    2.6,
                    pill_col,
                );
                ui.painter().text(
                    Pos2::new(pill_rect.left() + 14.0, pill_rect.center().y),
                    Align2::LEFT_CENTER,
                    pill_text,
                    pill_font,
                    pill_col,
                );

                // Close `×` button
                let close_rect = Rect::from_center_size(
                    Pos2::new(hdr_rect.right() - 10.0, hdr_rect.center().y),
                    Vec2::splat(20.0),
                );
                let close_resp = ui.interact(
                    close_rect,
                    ui.id().with("viz_picker_close"),
                    Sense::click(),
                );
                if close_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    ui.painter().rect_filled(
                        close_rect,
                        Rounding::same(5.0),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 18),
                    );
                }
                ui.painter().text(
                    close_rect.center(),
                    Align2::CENTER_CENTER,
                    "×",
                    FontId::new(15.0, FontFamily::Proportional),
                    if close_resp.hovered() {
                        title_col
                    } else {
                        sub_col
                    },
                );
                if close_resp.clicked() {
                    should_close = true;
                }

                ui.add_space(6.0);

                // ── Master Enable Toggle Strip ────────────────────────────────────
                let toggle_frame = egui::Frame::none()
                    .fill(card_bg)
                    .stroke(Stroke::new(1.0, card_border))
                    .rounding(Rounding::same(9.0))
                    .inner_margin(Margin::symmetric(10.0, 5.0));
                toggle_frame.show(ui, |ui| {
                    if draw_context_toggle_row(
                        ui,
                        MenuIcon::Visualizer,
                        "Enable Background Visualizer",
                        config.window.show_vu_meter,
                        Color32::from_rgb(34, 197, 94),
                        None,
                        theme,
                    )
                    .clicked()
                    {
                        config.window.show_vu_meter = !config.window.show_vu_meter;
                        changed = true;
                    }
                });

                ui.add_space(10.0);

                // ── Live 60 FPS Animated 5-Card Gallery ───────────────────────────
                let styles = VisualizerStyle::ALL;
                let gap = 9.0;
                let avail_w = ui.available_width();
                let half_w = (avail_w - gap) * 0.5;
                let card_h = 128.0;

                // Row 1: Studio VU & FFT Spectrum
                // Row 2: Orbital Halo & Liquid Aurora
                for row in 0..2 {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for col in 0..2 {
                            let style = styles[row * 2 + col];
                            if draw_visualizer_preview_card(
                                ui,
                                Vec2::new(half_w, card_h),
                                style,
                                config.window.visualizer_style == style,
                                preview_vu,
                                &preview_anim,
                                preview_accent_rgb,
                                preview_accent,
                                theme,
                            )
                            .clicked()
                            {
                                config.window.visualizer_style = style;
                                config.window.show_vu_meter = true;
                                changed = true;
                            }
                        }
                    });
                    ui.add_space(gap);
                }

                // Row 3: Full-width Showcase Card for Pulse & Scope (AcousticRipples)
                let fifth = styles[4];
                if draw_visualizer_preview_card(
                    ui,
                    Vec2::new(avail_w, 120.0),
                    fifth,
                    config.window.visualizer_style == fifth,
                    preview_vu,
                    &preview_anim,
                    preview_accent_rgb,
                    preview_accent,
                    theme,
                )
                .clicked()
                {
                    config.window.visualizer_style = fifth;
                    config.window.show_vu_meter = true;
                    changed = true;
                }

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Click any live card to switch immediately · Esc to close")
                        .size(10.5)
                        .color(sub_col),
                );
            });

        // Paced ~60 FPS repaint keeps live previews silky without starving DWM/OpenGL SwapBuffers
        vp_ctx.request_repaint_after(Duration::from_millis(14));

        if should_close {
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            vp_ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    });

    editor.visualizer_preview_anim = preview_anim;

    if should_close {
        editor.visualizer_picker_open = false;
        editor.visualizer_picker_was_open = false;
        editor.visualizer_preview_last_tick = None;
    } else {
        editor.visualizer_picker_was_open = true;
    }

    changed
}

/// Renders one interactive live-animated preview card inside the **Visualizer Studio** gallery.
#[allow(clippy::too_many_arguments)]
fn draw_visualizer_preview_card(
    ui: &mut Ui,
    size: Vec2,
    style: VisualizerStyle,
    is_selected: bool,
    preview_vu: f32,
    preview_anim: &VisualizerAnimState,
    accent_rgb: [u8; 3],
    accent_col: Color32,
    theme: ThemeMode,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (card_bg, border_col, title_col, sub_col, stage_bg) = match theme {
        ThemeMode::Dark => (
            if is_selected {
                Color32::from_rgb(24, 28, 38)
            } else if resp.hovered() {
                Color32::from_rgb(22, 25, 34)
            } else {
                Color32::from_rgb(18, 21, 28)
            },
            if is_selected {
                accent_col
            } else if resp.hovered() {
                Color32::from_rgb(68, 76, 98)
            } else {
                Color32::from_rgb(38, 43, 56)
            },
            Color32::from_rgb(241, 245, 249),
            Color32::from_rgb(138, 148, 168),
            Color32::from_rgb(13, 15, 21),
        ),
        ThemeMode::Light => (
            if is_selected {
                Color32::from_rgb(240, 245, 255)
            } else if resp.hovered() {
                Color32::from_rgb(248, 250, 254)
            } else {
                Color32::from_rgb(255, 255, 255)
            },
            if is_selected {
                accent_col
            } else if resp.hovered() {
                Color32::from_rgb(176, 184, 204)
            } else {
                Color32::from_rgb(214, 218, 230)
            },
            Color32::from_rgb(15, 23, 42),
            Color32::from_rgb(100, 112, 132),
            Color32::from_rgb(236, 240, 248),
        ),
    };

    let rounding = Rounding::same(10.0);
    let painter = ui.painter();
    painter.rect_filled(rect, rounding, card_bg);
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(if is_selected { 1.6 } else { 1.0 }, border_col),
    );

    // Live visualizer stage inside the upper portion of the preview card
    let stage_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 7.0, rect.top() + 7.0),
        Pos2::new(rect.right() - 7.0, rect.bottom() - 40.0),
    );
    let stage_round = Rounding::same(7.0);
    painter.rect_filled(stage_rect, stage_round, stage_bg);

    // Run the EXACT GPU Mesh visualizer renderer live at native VSync!
    draw_visualizer_background(
        painter,
        stage_rect,
        7.0,
        style,
        preview_vu,
        preview_anim,
        accent_rgb,
        true,
        theme,
        false,
    );

    // Mini Studio LED at top-center of preview stage
    let led_rect = Rect::from_center_size(
        Pos2::new(stage_rect.center().x, stage_rect.top() + 6.5),
        Vec2::new(16.0, 3.2),
    );
    painter.rect_filled(led_rect, Rounding::same(1.5), Color32::from_rgb(34, 197, 94));

    // Subtle mini speaker/headphone node dot in center of stage so you see icon framing
    let icon_c = Pos2::new(stage_rect.center().x, stage_rect.center().y - 1.0);
    let icon_col = match theme {
        ThemeMode::Dark => Color32::from_rgba_unmultiplied(226, 232, 240, 185),
        ThemeMode::Light => Color32::from_rgba_unmultiplied(30, 41, 59, 175),
    };
    // Crisp minimalist headphone arc silhouette
    let r = 8.5f32;
    let arc_pts: Vec<Pos2> = (0..=10)
        .map(|i| {
            let t = i as f32 / 10.0;
            let ang = std::f32::consts::PI + t * std::f32::consts::PI;
            Pos2::new(icon_c.x + r * ang.cos(), icon_c.y + 1.5 + r * ang.sin())
        })
        .collect();
    painter.add(egui::Shape::line(arc_pts, Stroke::new(1.7, icon_col)));
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(icon_c.x - r, icon_c.y + 4.5), Vec2::new(3.6, 6.8)),
        Rounding::same(1.6),
        icon_col,
    );
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(icon_c.x + r, icon_c.y + 4.5), Vec2::new(3.6, 6.8)),
        Rounding::same(1.6),
        icon_col,
    );

    // Subtle stage border
    painter.rect_stroke(
        stage_rect,
        stage_round,
        Stroke::new(
            0.8,
            if is_selected {
                Color32::from_rgba_unmultiplied(accent_col.r(), accent_col.g(), accent_col.b(), 120)
            } else {
                Color32::from_rgba_unmultiplied(120, 130, 155, 45)
            },
        ),
    );

    // Title + Tech Badge + Subtitle
    let text_x = rect.left() + 9.0;
    let title_y = stage_rect.bottom() + 12.0;
    painter.text(
        Pos2::new(text_x, title_y),
        Align2::LEFT_CENTER,
        style.display_name(),
        FontId::new(11.8, FontFamily::Proportional),
        title_col,
    );

    // Crisp right-aligned tech badge (`20-BAND FFT`, `RADIAL FFT`, etc.)
    let badge_font = FontId::new(8.2, FontFamily::Proportional);
    let badge_col = if is_selected { accent_col } else { sub_col };
    let badge_galley =
        painter.layout_no_wrap(style.badge_tag().to_string(), badge_font.clone(), badge_col);
    let bw = badge_galley.size().x + 8.0;
    let badge_rect = Rect::from_min_size(
        Pos2::new(rect.right() - 8.0 - bw, title_y - 6.5),
        Vec2::new(bw, 13.0),
    );
    painter.rect_filled(
        badge_rect,
        Rounding::same(3.5),
        Color32::from_rgba_unmultiplied(badge_col.r(), badge_col.g(), badge_col.b(), if is_selected { 28 } else { 18 }),
    );
    painter.text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        style.badge_tag(),
        badge_font,
        badge_col,
    );

    painter.text(
        Pos2::new(text_x, stage_rect.bottom() + 27.0),
        Align2::LEFT_CENTER,
        style.subtitle(),
        FontId::new(9.5, FontFamily::Proportional),
        sub_col,
    );

    resp
}

/// Renders the standalone **Linear / Raycast Matte Obsidian — Mini Mixer** floating popover
/// with two tabs:
/// - **Apps:** Live per-app Windows CoreAudio volume sliders, live mini peak bars, & 1-click mute.
/// - **Channels:** SteelSeries Sonar `Master`, `Game`, `Media`, `Aux`, and `Mic` sliders & mute
///   (no ChatMix, leaving hardware headset dials completely untouched).
pub fn render_mini_mixer_viewport(
    ctx: &egui::Context,
    config: &AppConfig,
    audio: &mut AudioEngine,
    editor: &mut EditorState,
) {
    if !editor.mini_mixer_open {
        return;
    }

    let viewport_id = mini_mixer_viewport_id();
    let theme = config.window.theme_mode;
    let first_frame = !editor.mini_mixer_was_open;
    let spawn_pos = editor.mini_mixer_pos;

    // Poll live audio sessions / Sonar channels only while the popover is open
    let now = Instant::now();
    match editor.mini_mixer_tab {
        MiniMixerTab::Apps => {
            let needs_refresh = editor
                .mini_mixer_apps_at
                .map(|ts| now.duration_since(ts) >= Duration::from_millis(85))
                .unwrap_or(true);
            if needs_refresh {
                editor.mini_mixer_apps = audio.list_app_audio_sessions();
                editor.mini_mixer_apps_at = Some(now);
            }
        }
        MiniMixerTab::Channels => {
            let needs_refresh = editor
                .mini_mixer_channels_at
                .map(|ts| now.duration_since(ts) >= Duration::from_millis(450))
                .unwrap_or(true);
            if needs_refresh {
                if let Some(chs) = audio.query_sonar_channel_volumes() {
                    editor.mini_mixer_channels = chs;
                } else {
                    editor.mini_mixer_channels.clear();
                }
                editor.mini_mixer_channels_at = Some(now);
            }
        }
    }

    let mut builder = ViewportBuilder::default()
        .with_title("Lyre — Mini Mixer")
        .with_inner_size([MINI_MIXER_WIDTH, MINI_MIXER_HEIGHT])
        .with_min_inner_size([MINI_MIXER_WIDTH, MINI_MIXER_HEIGHT])
        .with_max_inner_size([MINI_MIXER_WIDTH, MINI_MIXER_HEIGHT])
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_taskbar(false);

    if let Some([x, y]) = spawn_pos {
        builder = builder.with_position([x, y]);
    }

    let mut should_close = false;
    let mut tab_next = editor.mini_mixer_tab;
    let mut pending_app_vol: Vec<(Vec<u32>, f32)> = Vec::new();
    let mut pending_app_mute: Vec<(Vec<u32>, bool)> = Vec::new();
    let mut pending_ch_vol: Vec<(&'static str, f32)> = Vec::new();
    let mut pending_ch_mute: Vec<(&'static str, bool)> = Vec::new();

    let accent_rgb = config
        .buttons
        .iter()
        .find(|b| audio.is_device_active(&b.device_id, b.direction))
        .and_then(|b| parse_hex_color(&b.color_hex))
        .unwrap_or([56, 189, 248]);
    let accent_col = Color32::from_rgb(accent_rgb[0], accent_rgb[1], accent_rgb[2]);

    let apps_snapshot = editor.mini_mixer_apps.clone();
    let channels_snapshot = editor.mini_mixer_channels.clone();
    let mut icon_cache = std::mem::take(&mut editor.app_icon_cache);

    ctx.show_viewport_immediate(viewport_id, builder, |vp_ctx, _class| {
        if first_frame || vp_ctx.style().visuals.dark_mode != (theme == ThemeMode::Dark) {
            apply_theme(vp_ctx, theme);
        }

        if first_frame {
            if let Some([x, y]) = spawn_pos {
                vp_ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(x, y)));
            }
            vp_ctx.send_viewport_cmd(ViewportCommand::Focus);
        }

        if vp_ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
            should_close = true;
        }

        let (canvas_bg, outer_border, pill_bg, title_col, sub_col) = match theme {
            ThemeMode::Dark => (
                Color32::from_rgb(13, 15, 20),
                Color32::from_rgb(46, 52, 68),
                Color32::from_rgb(20, 23, 31),
                Color32::from_rgb(241, 245, 249),
                Color32::from_rgb(138, 148, 168),
            ),
            ThemeMode::Light => (
                Color32::from_rgb(244, 246, 250),
                Color32::from_rgb(206, 212, 226),
                Color32::from_rgb(232, 236, 244),
                Color32::from_rgb(15, 23, 42),
                Color32::from_rgb(100, 112, 132),
            ),
        };

        let outer_frame = egui::Frame::none()
            .fill(canvas_bg)
            .stroke(Stroke::new(1.0, outer_border))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(14.0, 12.0));

        egui::CentralPanel::default()
            .frame(outer_frame)
            .show(vp_ctx, |ui| {
                // ── Draggable Header Bar ──────────────────────────────────────────
                let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 28.0),
                    Sense::click_and_drag(),
                );
                if hdr_resp.drag_started_by(egui::PointerButton::Primary) {
                    vp_ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }

                ui.painter().text(
                    Pos2::new(hdr_rect.left() + 2.0, hdr_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Mini Mixer",
                    FontId::new(14.0, FontFamily::Proportional),
                    title_col,
                );

                // Close `×` button
                let close_rect = Rect::from_center_size(
                    Pos2::new(hdr_rect.right() - 10.0, hdr_rect.center().y),
                    Vec2::splat(20.0),
                );
                let close_resp =
                    ui.interact(close_rect, ui.id().with("mixer_close"), Sense::click());
                if close_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    ui.painter().rect_filled(
                        close_rect,
                        Rounding::same(5.0),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 18),
                    );
                }
                ui.painter().text(
                    close_rect.center(),
                    Align2::CENTER_CENTER,
                    "×",
                    FontId::new(15.0, FontFamily::Proportional),
                    if close_resp.hovered() {
                        title_col
                    } else {
                        sub_col
                    },
                );
                if close_resp.clicked() {
                    should_close = true;
                }

                ui.add_space(6.0);

                // ── Segmented Tab Switcher: `Apps` | `Channels` ───────────────────
                let (seg_rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 28.0),
                    Sense::hover(),
                );
                ui.painter()
                    .rect_filled(seg_rect, Rounding::same(8.0), pill_bg);
                ui.painter()
                    .rect_stroke(seg_rect, Rounding::same(8.0), Stroke::new(1.0, outer_border));

                let half_w = (seg_rect.width() - 6.0) * 0.5;
                for (i, (tab, label)) in [
                    (MiniMixerTab::Apps, format!("Apps ({})", apps_snapshot.len())),
                    (MiniMixerTab::Channels, "Sonar Channels".to_string()),
                ]
                .into_iter()
                .enumerate()
                {
                    let btn_rect = Rect::from_min_size(
                        Pos2::new(seg_rect.left() + 3.0 + (i as f32) * half_w, seg_rect.top() + 3.0),
                        Vec2::new(half_w, seg_rect.height() - 6.0),
                    );
                    let resp = ui.interact(btn_rect, ui.id().with(("mixer_tab", i)), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let selected = tab_next == tab;
                    if selected {
                        ui.painter().rect_filled(
                            btn_rect,
                            Rounding::same(6.0),
                            Color32::from_rgba_unmultiplied(
                                accent_col.r(),
                                accent_col.g(),
                                accent_col.b(),
                                if theme == ThemeMode::Dark { 34 } else { 28 },
                            ),
                        );
                        ui.painter().rect_stroke(
                            btn_rect,
                            Rounding::same(6.0),
                            Stroke::new(
                                1.0,
                                Color32::from_rgba_unmultiplied(
                                    accent_col.r(),
                                    accent_col.g(),
                                    accent_col.b(),
                                    135,
                                ),
                            ),
                        );
                    }
                    ui.painter().text(
                        btn_rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::new(11.5, FontFamily::Proportional),
                        if selected { title_col } else { sub_col },
                    );
                    if resp.clicked() {
                        tab_next = tab;
                    }
                }

                ui.add_space(10.0);

                // ── Scrollable Sliders Area ───────────────────────────────────────
                let scroll_h = (ui.available_height() - 28.0).max(120.0);
                ScrollArea::vertical()
                    .max_height(scroll_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 7.0;

                        match tab_next {
                            MiniMixerTab::Apps => {
                                if apps_snapshot.is_empty() {
                                    ui.add_space(40.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("No active app audio sessions right now")
                                                .size(12.0)
                                                .color(sub_col),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(
                                                "Play audio in Chrome, Spotify, Discord, or a game to control it here",
                                            )
                                            .size(10.5)
                                            .color(sub_col),
                                        );
                                    });
                                } else {
                                    for app in &apps_snapshot {
                                        let row_accent = if app.is_active {
                                            accent_col
                                        } else {
                                            Color32::from_rgb(100, 116, 139)
                                        };
                                        // Lazily extract & cache the real Windows .exe icon once per app
                                        let app_tex: Option<TextureHandle> =
                                            app.exe_path.as_ref().and_then(|path| {
                                                icon_cache
                                                    .entry(path.clone())
                                                    .or_insert_with(|| {
                                                        let (rgba, w, h) =
                                                            extract_exe_icon_rgba(path)?;
                                                        let img =
                                                            egui::ColorImage::from_rgba_unmultiplied(
                                                                [w, h],
                                                                &rgba,
                                                            );
                                                        Some(vp_ctx.load_texture(
                                                            format!("mixer_app_icon_{path}"),
                                                            img,
                                                            egui::TextureOptions::LINEAR,
                                                        ))
                                                    })
                                                    .clone()
                                            });
                                        let (new_vol, mute_clicked) = draw_mixer_slider_row(
                                            ui,
                                            ui.id().with(("app_mix", &app.name)),
                                            &app.name,
                                            app_tex.as_ref(),
                                            MenuIcon::SystemSounds,
                                            app.volume,
                                            app.muted,
                                            app.peak,
                                            app.is_active,
                                            row_accent,
                                            theme,
                                            false,
                                        );
                                        if let Some(v) = new_vol {
                                            pending_app_vol.push((app.pids.clone(), v));
                                        }
                                        if mute_clicked {
                                            pending_app_mute.push((app.pids.clone(), !app.muted));
                                        }
                                    }
                                }
                            }
                            MiniMixerTab::Channels => {
                                if channels_snapshot.is_empty() {
                                    ui.add_space(40.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("SteelSeries Sonar is not currently running")
                                                .size(12.0)
                                                .color(sub_col),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new("Launch SteelSeries GG Sonar to control Master, Game, Media, Aux, and Mic")
                                                .size(10.5)
                                                .color(sub_col),
                                        );
                                    });
                                } else {
                                    for ch in &channels_snapshot {
                                        let (ch_col, ch_icon) = match ch.role {
                                            "Master" => (Color32::from_rgb(56, 189, 248), MenuIcon::ChannelMaster),
                                            "game" => (Color32::from_rgb(34, 197, 94), MenuIcon::ChannelGame),
                                            "media" => (Color32::from_rgb(168, 85, 247), MenuIcon::ChannelMedia),
                                            "aux" => (Color32::from_rgb(245, 158, 11), MenuIcon::ChannelAux),
                                            "chatCapture" => (Color32::from_rgb(236, 72, 153), MenuIcon::ChannelMic),
                                            _ => (accent_col, MenuIcon::ChannelMaster),
                                        };
                                        let (new_vol, mute_clicked) = draw_mixer_slider_row(
                                            ui,
                                            ui.id().with(("sonar_ch", ch.role)),
                                            ch.label,
                                            None,
                                            ch_icon,
                                            ch.volume,
                                            ch.muted,
                                            0.0,
                                            !ch.muted,
                                            ch_col,
                                            theme,
                                            true,
                                        );
                                        if let Some(v) = new_vol {
                                            pending_ch_vol.push((ch.role, v));
                                        }
                                        if mute_clicked {
                                            pending_ch_mute.push((ch.role, !ch.muted));
                                        }
                                    }
                                }
                            }
                        }
                    });

                ui.add_space(6.0);
                ui.label(
                    RichText::new("Drag slider or Shift+Scroll · Click speaker to mute · Esc to close")
                        .size(10.0)
                        .color(sub_col),
                );
            });

        // Smooth live peak refresh while Apps tab is open
        vp_ctx.request_repaint_after(Duration::from_millis(if tab_next == MiniMixerTab::Apps {
            65
        } else {
            250
        }));

        if should_close {
            vp_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            vp_ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    });

    editor.app_icon_cache = icon_cache;

    if tab_next != editor.mini_mixer_tab {
        editor.mini_mixer_tab = tab_next;
        editor.mini_mixer_apps_at = None;
        editor.mini_mixer_channels_at = None;
    }

    // Apply volume / mute changes immediately with optimistic local state update
    for (pids, vol) in pending_app_vol {
        let _ = audio.set_app_session_volume(&pids, vol);
        if let Some(app) = editor.mini_mixer_apps.iter_mut().find(|a| a.pids == pids) {
            app.volume = vol;
        }
    }
    for (pids, muted) in pending_app_mute {
        let _ = audio.set_app_session_mute(&pids, muted);
        if let Some(app) = editor.mini_mixer_apps.iter_mut().find(|a| a.pids == pids) {
            app.muted = muted;
        }
    }
    for (role, vol) in pending_ch_vol {
        let _ = audio.set_sonar_channel_volume(role, vol);
        if let Some(ch) = editor.mini_mixer_channels.iter_mut().find(|c| c.role == role) {
            ch.volume = vol;
        }
    }
    for (role, muted) in pending_ch_mute {
        let _ = audio.set_sonar_channel_mute(role, muted);
        if let Some(ch) = editor.mini_mixer_channels.iter_mut().find(|c| c.role == role) {
            ch.muted = muted;
        }
    }

    if should_close {
        editor.mini_mixer_open = false;
        editor.mini_mixer_was_open = false;
    } else {
        editor.mini_mixer_was_open = true;
    }
}

/// Renders one sleek Matte Obsidian mixer row (`App/Channel Icon + Label | Interactive Slider w/ Live Peak | % | Mute Btn`).
#[allow(clippy::too_many_arguments)]
fn draw_mixer_slider_row(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    app_icon: Option<&TextureHandle>,
    fallback_icon: MenuIcon,
    volume: f32,
    muted: bool,
    live_peak: f32,
    is_active: bool,
    accent: Color32,
    theme: ThemeMode,
    allow_plain_scroll: bool,
) -> (Option<f32>, bool) {
    let row_w = ui.available_width();
    let row_h = 54.0;
    let (card_rect, _card_resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::hover());

    let (card_bg, card_border, track_bg, text_col, sub_col) = match theme {
        ThemeMode::Dark => (
            Color32::from_rgb(20, 23, 31),
            Color32::from_rgb(38, 43, 56),
            Color32::from_rgb(30, 34, 46),
            Color32::from_rgb(241, 245, 249),
            Color32::from_rgb(138, 148, 168),
        ),
        ThemeMode::Light => (
            Color32::from_rgb(255, 255, 255),
            Color32::from_rgb(218, 222, 234),
            Color32::from_rgb(226, 230, 240),
            Color32::from_rgb(15, 23, 42),
            Color32::from_rgb(100, 112, 132),
        ),
    };

    let painter = ui.painter();
    painter.rect_filled(card_rect, Rounding::same(9.0), card_bg);
    painter.rect_stroke(card_rect, Rounding::same(9.0), Stroke::new(1.0, card_border));

    // Left icon well (`22x22` rounded badge holding either real .exe icon or crisp channel vector icon)
    let icon_well = Rect::from_min_size(
        Pos2::new(card_rect.left() + 9.0, card_rect.center().y - 12.0),
        Vec2::splat(24.0),
    );
    let well_bg = match theme {
        ThemeMode::Dark => Color32::from_rgb(26, 30, 41),
        ThemeMode::Light => Color32::from_rgb(236, 240, 248),
    };
    painter.rect_filled(icon_well, Rounding::same(6.0), well_bg);
    if let Some(tex) = app_icon {
        let img_rect = icon_well.shrink(3.0);
        let tint = if muted {
            Color32::from_rgba_unmultiplied(255, 255, 255, 115)
        } else {
            Color32::WHITE
        };
        painter.image(
            tex.id(),
            img_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
    } else {
        let ic_col = if muted { sub_col } else { accent };
        draw_menu_icon(painter, icon_well.center(), fallback_icon, ic_col);
    }

    let content_left = icon_well.right() + 9.0;

    // Top line: active emerald dot + name + percentage readout
    let top_y = card_rect.top() + 15.0;
    let mut name_x = content_left;
    if is_active && !muted {
        painter.circle_filled(
            Pos2::new(name_x + 3.0, top_y),
            2.6,
            Color32::from_rgb(34, 197, 94),
        );
        name_x += 10.0;
    }
    painter.text(
        Pos2::new(name_x, top_y),
        Align2::LEFT_CENTER,
        label,
        FontId::new(11.8, FontFamily::Proportional),
        if muted { sub_col } else { text_col },
    );

    let pct_text = if muted {
        "MUTED".to_string()
    } else {
        format!("{}%", (volume * 100.0).round() as u32)
    };
    let pct_col = if muted {
        Color32::from_rgb(239, 68, 68)
    } else {
        sub_col
    };
    painter.text(
        Pos2::new(card_rect.right() - 10.0, top_y),
        Align2::RIGHT_CENTER,
        pct_text,
        FontId::new(10.5, FontFamily::Proportional),
        pct_col,
    );

    // Bottom line: studio slider track + 1-click mute button
    let slider_y = card_rect.bottom() - 16.0;
    let mute_rect = Rect::from_center_size(
        Pos2::new(card_rect.right() - 19.0, slider_y),
        Vec2::new(22.0, 20.0),
    );
    let mute_resp = ui.interact(mute_rect, id.with("mute"), Sense::click());
    if mute_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let mute_bg = if muted {
        Color32::from_rgba_unmultiplied(239, 68, 68, 38)
    } else if mute_resp.hovered() {
        Color32::from_rgba_unmultiplied(255, 255, 255, 18)
    } else {
        Color32::TRANSPARENT
    };
    painter.rect_filled(mute_rect, Rounding::same(5.0), mute_bg);
    if muted {
        painter.rect_stroke(
            mute_rect,
            Rounding::same(5.0),
            Stroke::new(0.8, Color32::from_rgba_unmultiplied(239, 68, 68, 130)),
        );
    }
    let spk_col = if muted {
        Color32::from_rgb(248, 113, 113)
    } else if mute_resp.hovered() {
        text_col
    } else {
        sub_col
    };
    let sc = mute_rect.center();
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(sc.x - 3.5, sc.y), Vec2::new(3.0, 4.2)),
        Rounding::same(0.6),
        spk_col,
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(sc.x - 2.0, sc.y - 2.1),
            Pos2::new(sc.x + 1.4, sc.y - 4.8),
            Pos2::new(sc.x + 1.4, sc.y + 4.8),
            Pos2::new(sc.x - 2.0, sc.y + 2.1),
        ],
        spk_col,
        Stroke::NONE,
    ));
    if muted {
        painter.line_segment(
            [Pos2::new(sc.x + 3.0, sc.y - 2.8), Pos2::new(sc.x + 6.4, sc.y + 2.8)],
            Stroke::new(1.25, spk_col),
        );
        painter.line_segment(
            [Pos2::new(sc.x + 6.4, sc.y - 2.8), Pos2::new(sc.x + 3.0, sc.y + 2.8)],
            Stroke::new(1.25, spk_col),
        );
    } else {
        painter.line_segment(
            [Pos2::new(sc.x + 3.5, sc.y - 2.2), Pos2::new(sc.x + 3.5, sc.y + 2.2)],
            Stroke::new(1.15, spk_col),
        );
        painter.line_segment(
            [Pos2::new(sc.x + 5.6, sc.y - 3.4), Pos2::new(sc.x + 5.6, sc.y + 3.4)],
            Stroke::new(1.1, Color32::from_rgba_unmultiplied(spk_col.r(), spk_col.g(), spk_col.b(), 150)),
        );
    }

    // Slider interactive track
    let track_rect = Rect::from_min_max(
        Pos2::new(content_left, slider_y - 3.0),
        Pos2::new(mute_rect.left() - 10.0, slider_y + 3.0),
    );
    let slider_hit = track_rect.expand2(Vec2::new(4.0, 8.0));
    let slider_resp = ui.interact(slider_hit, id.with("slider"), Sense::click_and_drag());
    if slider_resp.hovered() || slider_resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let mut new_vol = None;
    if slider_resp.clicked() || slider_resp.dragged() {
        if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
            let t = ((pos.x - track_rect.left()) / track_rect.width().max(1.0)).clamp(0.0, 1.0);
            let snapped = (t * 100.0).round() / 100.0;
            if (snapped - volume).abs() >= 0.005 {
                new_vol = Some(snapped);
            }
        }
    } else if slider_resp.hovered() {
        let (raw_y, raw_x, shift_held) = ui.input(|i| {
            (
                i.raw_scroll_delta.y,
                i.raw_scroll_delta.x,
                i.modifiers.shift,
            )
        });
        // Inside scrollable lists (`allow_plain_scroll == false`), require Shift+Scroll so
        // scrolling the list never accidentally changes app volumes as rows pass under the cursor.
        // Note: on Windows/winit, Shift+Wheel often arrives as horizontal `raw_scroll_delta.x`.
        let wheel = if shift_held {
            if raw_y.abs() > 0.5 { raw_y } else { raw_x }
        } else if allow_plain_scroll {
            raw_y
        } else {
            0.0
        };
        if wheel.abs() > 0.5 {
            let delta = if wheel > 0.0 { 0.04 } else { -0.04 };
            let next = ((volume + delta) * 100.0).round().clamp(0.0, 100.0) / 100.0;
            if (next - volume).abs() >= 0.005 {
                new_vol = Some(next);
            }
        }
    }

    let display_vol = new_vol.unwrap_or(volume).clamp(0.0, 1.0);
    let fill_col = if muted {
        Color32::from_rgb(100, 110, 130)
    } else {
        accent
    };

    painter.rect_filled(track_rect, Rounding::same(3.0), track_bg);

    // Subtle live audio peak glow inside track
    if live_peak > 0.01 && !muted {
        let peak_w = track_rect.width() * (live_peak * display_vol).clamp(0.0, 1.0);
        painter.rect_filled(
            Rect::from_min_size(track_rect.min, Vec2::new(peak_w, track_rect.height())),
            Rounding::same(3.0),
            Color32::from_rgba_unmultiplied(34, 197, 94, 75),
        );
    }

    let fill_w = (track_rect.width() * display_vol).max(0.0);
    if fill_w > 1.0 {
        painter.rect_filled(
            Rect::from_min_size(track_rect.min, Vec2::new(fill_w, track_rect.height())),
            Rounding::same(3.0),
            fill_col,
        );
    }

    // Crisp thumb knob
    let thumb_x = track_rect.left() + fill_w;
    let thumb_r = if slider_resp.hovered() || slider_resp.dragged() {
        6.0
    } else {
        5.0
    };
    painter.circle_filled(
        Pos2::new(thumb_x, slider_y),
        thumb_r,
        Color32::from_rgb(248, 250, 252),
    );
    painter.circle_stroke(
        Pos2::new(thumb_x, slider_y),
        thumb_r,
        Stroke::new(1.2, fill_col),
    );

    (new_vol, mute_resp.clicked())
}
