use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::{
    CentralPanel, Color32, Context, CursorIcon, Frame as EguiFrame, Key, Margin, Rect,
    ResizeDirection, Stroke, TopBottomPanel, ViewportCommand, WindowLevel,
};

use crate::audio::AudioEngine;
use crate::config::{self, AppConfig, ThemeMode};
use crate::tray::jump_list::{
    update_taskbar_jump_list_async, JumpListCommand, JumpListIpcServer,
};
use crate::tray::win32_window;
use crate::tray::{TrayCommand, TrayManager};
use crate::ui::grid::{render_button_grid, trigger_button_volume_popup, GridEvent};
use crate::ui::icons::IconCache;
use crate::ui::settings_panel::{
    button_editor_viewport_id, context_menu_viewport_id, mini_mixer_viewport_id,
    render_button_editor_modal, render_context_menu_viewport, render_mini_mixer_viewport,
    render_top_config_bar, render_visualizer_picker_viewport, visualizer_picker_viewport_id,
    ContextMenuAction, EditorState,
};
use crate::ui::theme::apply_theme;

pub struct LyreApp {
    audio: AudioEngine,
    config: AppConfig,
    tray: Option<TrayManager>,
    jump_ipc: JumpListIpcServer,
    last_jump_list_sig: Vec<(String, String)>,
    icon_cache: IconCache,
    editor: EditorState,
    hwnd: Option<isize>,
    initialized_window: bool,
    quit_requested: bool,
    dirty_config: bool,
    last_config_change: Instant,
    last_known_size: Option<[f32; 2]>,
    last_known_pos: Option<[f32; 2]>,
    last_grid_panel_size: Option<[f32; 2]>,
    last_top_bar_height: f32,
    locked_grid_size: Option<[f32; 2]>,
    mode_transition_frames: u8,
    startup_placement_frames: u8,
    pre_strip_size: Option<[f32; 2]>,
    last_window_move_at: Option<Instant>,
    snap_pending: bool,
    dock_edge: Option<win32_window::DockEdge>,
    dock_expanded_pos: Option<[i32; 2]>,
    dock_work_rect: Option<[i32; 4]>,
    dock_progress: f32,
    dock_last_hover: Instant,
    dock_last_tick: Instant,
    prev_present_ids: HashSet<String>,
    prev_wireless_connected: HashMap<String, bool>,
    low_battery_notified: HashMap<String, bool>,
}

impl LyreApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        audio: AudioEngine,
        mut config: AppConfig,
        tray: Option<TrayManager>,
        jump_ipc: JumpListIpcServer,
    ) -> Self {
        audio.set_egui_context(cc.egui_ctx.clone());
        jump_ipc.set_egui_context(cc.egui_ctx.clone());
        let healed_on_launch = audio.heal_stale_button_ids(&mut config.buttons);
        apply_theme(&cc.egui_ctx, config.window.theme_mode);

        // Register Windows 10/11 Taskbar Jump List ("Audio Devices" + "Tasks")
        update_taskbar_jump_list_async(&config.buttons);
        let last_jump_list_sig: Vec<(String, String)> = config
            .buttons
            .iter()
            .take(6)
            .map(|b| (b.id.clone(), b.title.clone()))
            .collect();

        cc.egui_ctx
            .send_viewport_cmd(ViewportCommand::Decorations(!config.window.minimalist_mode));
        cc.egui_ctx.send_viewport_cmd(ViewportCommand::WindowLevel(
            if config.window.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            },
        ));

        let mut prev_present_ids = HashSet::new();
        let mut prev_wireless_connected = HashMap::new();
        for btn in &config.buttons {
            if audio.find_endpoint(&btn.device_id).is_some() {
                prev_present_ids.insert(btn.device_id.clone());
            }
            if let Some(ws) = audio.get_device_wireless_status(&btn.device_id) {
                prev_wireless_connected.insert(btn.device_id.clone(), ws.is_connected);
            }
        }

        Self {
            audio,
            config,
            tray,
            jump_ipc,
            last_jump_list_sig,
            icon_cache: IconCache::new(),
            editor: EditorState::default(),
            hwnd: None,
            initialized_window: false,
            quit_requested: false,
            dirty_config: healed_on_launch,
            last_config_change: Instant::now(),
            last_known_size: None,
            last_known_pos: None,
            last_grid_panel_size: None,
            last_top_bar_height: 41.0,
            locked_grid_size: None,
            mode_transition_frames: 0,
            startup_placement_frames: 3,
            pre_strip_size: None,
            last_window_move_at: None,
            snap_pending: false,
            dock_edge: None,
            dock_expanded_pos: None,
            dock_work_rect: None,
            dock_progress: 0.0,
            dock_last_hover: Instant::now(),
            dock_last_tick: Instant::now(),
            prev_present_ids,
            prev_wireless_connected,
            low_battery_notified: HashMap::new(),
        }
    }

    fn mark_config_dirty(&mut self) {
        self.dirty_config = true;
        self.last_config_change = Instant::now();
    }

    /// Switches between Full View (`minimalist == false`) and Minimalist View (`minimalist == true`)
    /// while keeping the `CentralPanel` button grid (and therefore every device card) at the exact same size.
    fn set_minimalist_mode(&mut self, ctx: &Context, target_minimalist: bool) {
        if self.config.window.minimalist_mode == target_minimalist {
            self.sync_window_mode(ctx);
            return;
        }

        if target_minimalist {
            self.editor.selected_button_idx = None;
        }

        let [grid_w, grid_h] = self
            .locked_grid_size
            .or(self.last_grid_panel_size)
            .unwrap_or_else(|| {
                let h = if self.config.window.minimalist_mode {
                    self.config.window.height
                } else {
                    (self.config.window.height - self.last_top_bar_height).max(68.0)
                };
                [self.config.window.width, h]
            });

        self.config.window.minimalist_mode = target_minimalist;
        self.locked_grid_size = Some([grid_w, grid_h]);
        self.mode_transition_frames = 5;

        let target_inner_w = grid_w.max(110.0);
        let target_inner_h = if target_minimalist {
            grid_h.max(68.0)
        } else {
            (grid_h + self.last_top_bar_height).max(110.0)
        };

        self.config.window.width = target_inner_w;
        self.config.window.height = target_inner_h;
        self.last_known_size = Some([target_inner_w, target_inner_h]);

        self.sync_window_mode(ctx);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(
            target_inner_w,
            target_inner_h,
        )));
        self.mark_config_dirty();
        ctx.request_repaint();
    }

    /// Toggles **Compact / Horizontal Strip Layout**, resizing into a slim single-row pill bar
    /// and remembering the previous grid dimensions when switching back.
    fn set_compact_strip_mode(&mut self, ctx: &Context, target_strip: bool) {
        self.restore_dock_expanded_if_hidden();
        self.config.window.compact_strip_mode = target_strip;
        let (target_w, target_h) = if target_strip {
            if self.pre_strip_size.is_none() {
                self.pre_strip_size = Some([self.config.window.width, self.config.window.height]);
            }
            let count = self.config.buttons.len().max(1) as f32;
            let strip_w = (count * 138.0 + 16.0).clamp(240.0, 1180.0);
            let strip_h = if self.config.window.minimalist_mode {
                56.0
            } else {
                56.0 + self.last_top_bar_height
            };
            (strip_w, strip_h)
        } else {
            let [w, h] = self.pre_strip_size.take().unwrap_or([480.0, 220.0]);
            (w.max(140.0), h.max(90.0))
        };

        self.config.window.width = target_w;
        self.config.window.height = target_h;
        self.last_known_size = Some([target_w, target_h]);
        self.dock_edge = None;
        self.dock_expanded_pos = None;
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(target_w, target_h)));
        self.mark_config_dirty();
        ctx.request_repaint();
    }

    /// Restores the window to its expanded docked coordinates if Dock Auto-Hide currently has it slid off-edge.
    fn restore_dock_expanded_if_hidden(&mut self) {
        if self.dock_progress > 0.01 {
            if let (Some(hwnd), Some([ex, ey])) = (self.hwnd, self.dock_expanded_pos) {
                win32_window::set_window_pos_win32(hwnd, ex, ey);
            }
            self.dock_progress = 0.0;
        }
    }

    /// Handles Magnetic Screen-Edge Snapping (after user finishes dragging) and smooth
    /// Dock / Auto-Hide sliding when the cursor enters/leaves the docked screen edge.
    fn update_magnetic_snap_and_dock(&mut self, ctx: &Context) {
        let Some(hwnd) = self.hwnd else {
            return;
        };
        if !self.config.window.visible || self.startup_placement_frames > 0 {
            return;
        }

        let pointer_down = ctx.input(|i| i.pointer.any_down());

        // 1. Magnetic Screen-Edge Snapping (fires ~140ms after window movement settles)
        if self.config.window.magnetic_snap && self.snap_pending && !pointer_down {
            let settled = self
                .last_window_move_at
                .map(|t| t.elapsed() >= Duration::from_millis(140))
                .unwrap_or(true);
            if settled {
                self.snap_pending = false;
                if let Some(([sx, sy], edge)) =
                    win32_window::snap_window_to_monitor_edge_win32(hwnd, 18)
                {
                    self.dock_edge = edge;
                    self.dock_expanded_pos = Some([sx, sy]);
                    if let Some((_, _, work)) = win32_window::detect_nearest_dock_edge_win32(hwnd) {
                        self.dock_work_rect = Some(work);
                    }
                    self.sync_placement_from_win32(ctx.pixels_per_point());
                } else {
                    self.dock_edge = None;
                    self.dock_expanded_pos = None;
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }

        // 2. Dock / Auto-Hide Mode
        if !self.config.window.dock_auto_hide {
            self.restore_dock_expanded_if_hidden();
            return;
        }

        // Keep window expanded while user is interacting with popups, dialogs, or dragging
        let modal_open = self.editor.context_menu.is_some()
            || self.editor.selected_button_idx.is_some()
            || self.editor.visualizer_picker_open
            || self.editor.mini_mixer_open;
        if pointer_down || modal_open {
            self.dock_last_hover = Instant::now();
            self.restore_dock_expanded_if_hidden();
            return;
        }

        // Initialize dock edge if toggled on while not yet docked
        if self.dock_edge.is_none() || self.dock_expanded_pos.is_none() {
            if let Some((edge, win_r, work_r)) = win32_window::detect_nearest_dock_edge_win32(hwnd)
            {
                let win_w = (win_r[2] - win_r[0]).max(50);
                let win_h = (win_r[3] - win_r[1]).max(40);
                let (ex, ey) = match edge {
                    win32_window::DockEdge::Top => (
                        win_r[0].clamp(work_r[0], (work_r[2] - win_w).max(work_r[0])),
                        work_r[1],
                    ),
                    win32_window::DockEdge::Bottom => (
                        win_r[0].clamp(work_r[0], (work_r[2] - win_w).max(work_r[0])),
                        (work_r[3] - win_h).max(work_r[1]),
                    ),
                    win32_window::DockEdge::Left => (
                        work_r[0],
                        win_r[1].clamp(work_r[1], (work_r[3] - win_h).max(work_r[1])),
                    ),
                    win32_window::DockEdge::Right => (
                        (work_r[2] - win_w).max(work_r[0]),
                        win_r[1].clamp(work_r[1], (work_r[3] - win_h).max(work_r[1])),
                    ),
                };
                win32_window::set_window_pos_win32(hwnd, ex, ey);
                win32_window::set_always_on_top_win32(hwnd, true);
                self.dock_edge = Some(edge);
                self.dock_expanded_pos = Some([ex, ey]);
                self.dock_work_rect = Some(work_r);
                self.dock_progress = 0.0;
                self.dock_last_hover = Instant::now();
            } else {
                return;
            }
        }

        let (Some(edge), Some([ex, ey]), Some(win_r)) = (
            self.dock_edge,
            self.dock_expanded_pos,
            win32_window::get_window_rect_win32(hwnd),
        ) else {
            return;
        };
        let win_w = (win_r[2] - win_r[0]).max(50);
        let win_h = (win_r[3] - win_r[1]).max(40);
        let peek_px = 6;
        let (hx, hy) = match edge {
            win32_window::DockEdge::Top => (ex, ey - win_h + peek_px),
            win32_window::DockEdge::Bottom => (ex, ey + win_h - peek_px),
            win32_window::DockEdge::Left => (ex - win_w + peek_px, ey),
            win32_window::DockEdge::Right => (ex + win_w - peek_px, ey),
        };

        let cursor_in_zone = win32_window::get_cursor_pos_win32()
            .map(|[cx, cy]| {
                if self.dock_progress < 0.5 {
                    cx >= ex - 8 && cx <= ex + win_w + 8 && cy >= ey - 8 && cy <= ey + win_h + 8
                } else {
                    match edge {
                        win32_window::DockEdge::Top => {
                            cx >= ex - 6 && cx <= ex + win_w + 6 && cy >= ey - 4 && cy <= ey + 14
                        }
                        win32_window::DockEdge::Bottom => {
                            let b = ey + win_h;
                            cx >= ex - 6 && cx <= ex + win_w + 6 && cy >= b - 14 && cy <= b + 4
                        }
                        win32_window::DockEdge::Left => {
                            cx >= ex - 4 && cx <= ex + 14 && cy >= ey - 6 && cy <= ey + win_h + 6
                        }
                        win32_window::DockEdge::Right => {
                            let r = ex + win_w;
                            cx >= r - 14 && cx <= r + 4 && cy >= ey - 6 && cy <= ey + win_h + 6
                        }
                    }
                }
            })
            .unwrap_or(false);

        if cursor_in_zone {
            self.dock_last_hover = Instant::now();
        }

        let target_progress = if cursor_in_zone || self.dock_last_hover.elapsed() < Duration::from_millis(450) {
            0.0f32
        } else {
            1.0f32
        };

        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.dock_last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.08);
        self.dock_last_tick = now;

        let alpha = 1.0 - (-dt / 0.06).exp();
        let next = self.dock_progress + (target_progress - self.dock_progress) * alpha;
        self.dock_progress = if (target_progress - next).abs() < 0.008 {
            target_progress
        } else {
            next
        };

        let cur_x = (ex as f32 + (hx - ex) as f32 * self.dock_progress).round() as i32;
        let cur_y = (ey as f32 + (hy - ey) as f32 * self.dock_progress).round() as i32;
        if cur_x != win_r[0] || cur_y != win_r[1] {
            win32_window::set_window_pos_win32(hwnd, cur_x, cur_y);
        }

        if (self.dock_progress - target_progress).abs() > 0.001 {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(85));
        }
    }

    /// Audio Device Watchdog: detects newly plugged-in or wirelessly-connected devices and
    /// automatically switches to priority-watched buttons (or falls back when an active device unplugs).
    fn run_device_watchdog(&mut self) {
        let mut curr_present = HashSet::new();
        let mut curr_wireless = HashMap::new();
        for btn in &self.config.buttons {
            if self.audio.find_endpoint(&btn.device_id).is_some() {
                curr_present.insert(btn.device_id.clone());
            }
            if let Some(ws) = self.audio.get_device_wireless_status(&btn.device_id) {
                curr_wireless.insert(btn.device_id.clone(), ws.is_connected);
            }
        }

        if self.config.window.watchdog_enabled {
            // 1. Auto-switch on connect / wireless power-on for buttons with `auto_switch_on_connect`
            let mut switched_idx: Option<(usize, String)> = None;
            for (idx, btn) in self.config.buttons.iter().enumerate() {
                if !btn.auto_switch_on_connect {
                    continue;
                }
                let was_present = self.prev_present_ids.contains(&btn.device_id);
                let is_present = curr_present.contains(&btn.device_id);
                let wired_connected = !was_present && is_present;
                let wireless_woke = self
                    .prev_wireless_connected
                    .get(&btn.device_id)
                    .copied()
                    == Some(false)
                    && curr_wireless.get(&btn.device_id).copied() == Some(true);

                if wired_connected || wireless_woke {
                    switched_idx = Some((idx, btn.title.clone()));
                    break;
                }
            }

            if let Some((idx, title)) = switched_idx {
                self.switch_button_by_index(idx);
                self.editor
                    .set_status_message(format!("Watchdog: switched to {}", title));
            } else {
                // 2. Unplug fallback: if a previously-present button just unplugged, ensure we fall back
                //    to the highest-priority present button in the same direction if none is active.
                let mut fallback_switch: Option<(usize, String)> = None;
                for btn in &self.config.buttons {
                    let was_present = self.prev_present_ids.contains(&btn.device_id);
                    let is_present = curr_present.contains(&btn.device_id);
                    if was_present && !is_present {
                        let any_active_same_dir = self.config.buttons.iter().any(|b| {
                            b.direction == btn.direction
                                && curr_present.contains(&b.device_id)
                                && self.audio.is_device_active(&b.device_id, b.direction)
                        });
                        if !any_active_same_dir {
                            if let Some((fb_idx, fb_btn)) = self
                                .config
                                .buttons
                                .iter()
                                .enumerate()
                                .find(|(_, b)| {
                                    b.direction == btn.direction
                                        && curr_present.contains(&b.device_id)
                                        && b.auto_switch_on_connect
                                })
                                .or_else(|| {
                                    self.config.buttons.iter().enumerate().find(|(_, b)| {
                                        b.direction == btn.direction
                                            && curr_present.contains(&b.device_id)
                                    })
                                })
                            {
                                fallback_switch = Some((fb_idx, fb_btn.title.clone()));
                                break;
                            }
                        }
                    }
                }
                if let Some((fb_idx, fb_title)) = fallback_switch {
                    self.switch_button_by_index(fb_idx);
                    self.editor
                        .set_status_message(format!("Watchdog fallback → {}", fb_title));
                }
            }
        }

        self.prev_present_ids = curr_present;
        self.prev_wireless_connected = curr_wireless;
    }

    fn sync_window_mode(&self, ctx: &Context) {
        apply_theme(ctx, self.config.window.theme_mode);

        ctx.send_viewport_cmd(ViewportCommand::Decorations(
            !self.config.window.minimalist_mode,
        ));
        let level = if self.config.window.always_on_top {
            WindowLevel::AlwaysOnTop
        } else {
            WindowLevel::Normal
        };
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));

        if let Some(hwnd) = self.hwnd {
            win32_window::apply_window_taskbar_style(hwnd, self.config.window.hide_from_taskbar);
            win32_window::apply_dark_title_bar_win32(
                hwnd,
                self.config.window.theme_mode == ThemeMode::Dark,
            );
            win32_window::set_always_on_top_win32(hwnd, self.config.window.always_on_top);
        }
        if let Some(ref tray) = self.tray {
            tray.set_always_on_top_checked(self.config.window.always_on_top);
        }
    }

    fn close_child_viewports(&mut self, ctx: &Context) {
        self.editor.context_menu = None;
        self.editor.selected_button_idx = None;
        self.editor.was_open = false;
        self.editor.dialog_spawn_pos = None;
        self.editor.visualizer_picker_open = false;
        self.editor.visualizer_picker_was_open = false;
        self.editor.visualizer_picker_pos = None;
        let ctx_vp = context_menu_viewport_id();
        ctx.send_viewport_cmd_to(ctx_vp, ViewportCommand::Visible(false));
        ctx.send_viewport_cmd_to(ctx_vp, ViewportCommand::Close);
        let edit_vp = button_editor_viewport_id();
        ctx.send_viewport_cmd_to(edit_vp, ViewportCommand::Visible(false));
        ctx.send_viewport_cmd_to(edit_vp, ViewportCommand::Close);
        let viz_vp = visualizer_picker_viewport_id();
        ctx.send_viewport_cmd_to(viz_vp, ViewportCommand::Visible(false));
        ctx.send_viewport_cmd_to(viz_vp, ViewportCommand::Close);
        self.editor.mini_mixer_open = false;
        self.editor.mini_mixer_was_open = false;
        self.editor.mini_mixer_pos = None;
        let mix_vp = mini_mixer_viewport_id();
        ctx.send_viewport_cmd_to(mix_vp, ViewportCommand::Visible(false));
        ctx.send_viewport_cmd_to(mix_vp, ViewportCommand::Close);
    }

    fn set_visibility(&mut self, ctx: &Context, visible: bool) {
        if !visible {
            self.restore_dock_expanded_if_hidden();
            self.close_child_viewports(ctx);
            self.sync_placement_from_win32(ctx.pixels_per_point());
            ctx.request_repaint();
        }
        self.config.window.visible = visible;
        if let Some(hwnd) = self.hwnd {
            win32_window::set_window_visible_win32(hwnd, visible);
            win32_window::apply_window_taskbar_style(hwnd, self.config.window.hide_from_taskbar);
            win32_window::apply_dark_title_bar_win32(
                hwnd,
                self.config.window.theme_mode == ThemeMode::Dark,
            );
        }
        if !visible {
            let _ = config::save_config(&self.config);
            self.dirty_config = false;
        } else {
            self.mark_config_dirty();
        }
    }

    fn switch_button_by_index(&mut self, btn_idx: usize) {
        let Some(btn) = self.config.buttons.get(btn_idx).cloned() else {
            return;
        };
        match self
            .audio
            .switch_button_device(&btn.device_id, &btn.title, btn.direction)
        {
            Ok(resolved_id) => {
                self.editor.clear_status_message();
                if resolved_id != btn.device_id {
                    if let Some(slot) = self.config.buttons.get_mut(btn_idx) {
                        slot.device_id = resolved_id;
                    }
                    self.mark_config_dirty();
                }
            }
            Err(err) => {
                self.editor.set_status_message(err);
            }
        }
    }

    fn toggle_mute_button_by_index(&mut self, ctx: &Context, btn_idx: usize) {
        let Some(btn) = self.config.buttons.get(btn_idx).cloned() else {
            return;
        };
        match self.audio.toggle_mute_device(&btn.device_id, btn.direction) {
            Ok(is_muted) => {
                self.editor.clear_status_message();
                let vol_pct = (self.audio.get_device_volume(&btn.device_id) * 100.0).round() as u32;
                trigger_button_volume_popup(ctx, &btn.id, vol_pct, is_muted);
            }
            Err(err) => {
                self.editor.set_status_message(err);
            }
        }
    }

    fn adjust_volume_by_index(&mut self, ctx: &Context, btn_idx: usize, delta_pct: i32) {
        let Some(btn) = self.config.buttons.get(btn_idx).cloned() else {
            return;
        };
        let delta_scalar = (delta_pct as f32) / 100.0;
        match self
            .audio
            .adjust_device_volume(&btn.device_id, btn.direction, delta_scalar)
        {
            Ok(new_scalar) => {
                self.editor.clear_status_message();
                let vol_pct = (new_scalar * 100.0).round() as u32;
                let is_muted = self.audio.is_device_muted(&btn.device_id, btn.direction);
                trigger_button_volume_popup(ctx, &btn.id, vol_pct, is_muted);
            }
            Err(err) => {
                self.editor.set_status_message(err);
            }
        }
    }

    fn sync_jump_list_if_buttons_changed(&mut self) {
        let sig: Vec<(String, String)> = self
            .config
            .buttons
            .iter()
            .take(6)
            .map(|b| (b.id.clone(), b.title.clone()))
            .collect();
        if sig != self.last_jump_list_sig {
            self.last_jump_list_sig = sig;
            update_taskbar_jump_list_async(&self.config.buttons);
        }
    }

    /// Updates the System Tray live icon (crimson dot when active mic is muted) + dynamic hover
    /// tooltip, and fires a one-shot Windows Toast Notification when a wireless headset drops <= 15%.
    fn update_tray_live_status_and_battery_alerts(&mut self) {
        use crate::audio::EndpointDirection;

        // 1. Determine whether the active microphone is muted
        let active_mic_btn = self
            .config
            .buttons
            .iter()
            .find(|b| {
                b.direction == EndpointDirection::Input
                    && self.audio.is_device_active(&b.device_id, b.direction)
            });
        let mic_muted = if let Some(mic) = active_mic_btn {
            self.audio.is_device_muted(&mic.device_id, mic.direction)
        } else {
            self.audio.are_inputs_muted()
        };

        // 2. Check wireless battery levels for low-battery alert (<= 15%, not charging, once per discharge cycle)
        let mut active_out_title: Option<String> = None;
        let mut active_out_battery: Option<(u8, bool)> = None;

        for btn in &self.config.buttons {
            let is_active = self.audio.is_device_active(&btn.device_id, btn.direction);
            if btn.direction == EndpointDirection::Output && is_active {
                active_out_title = Some(btn.title.clone());
            }

            if let Some(ws) = self.audio.get_device_wireless_status(&btn.device_id) {
                if ws.is_wireless && ws.is_connected {
                    if let Some(pct) = ws.battery_pct {
                        if btn.direction == EndpointDirection::Output && is_active {
                            active_out_battery = Some((pct, ws.is_charging));
                        }
                        // Deduplicate alert per device title (so Output + Mic of same headset don't double-alert)
                        let key = btn.title.to_lowercase();
                        let notified = self.low_battery_notified.entry(key).or_insert(false);
                        if ws.is_charging || pct >= 25 {
                            *notified = false;
                        } else if pct <= 15 && !*notified {
                            *notified = true;
                            let msg = format!("{} battery is low ({}%)", btn.title, pct);
                            self.editor.set_status_message(msg.clone());
                            crate::tray::send_windows_toast_async(
                                "Lyre — Low Headset Battery".to_string(),
                                format!("{} is down to {}%. Plug in to charge.", btn.title, pct),
                            );
                        }
                    }
                }
            }
        }

        // 3. Build crisp dynamic tray tooltip & swap tray icon badge if mic mute state changed
        if let Some(ref mut tray) = self.tray {
            let mut parts = Vec::new();
            if let Some(title) = active_out_title {
                if let Some((pct, charging)) = active_out_battery {
                    if charging {
                        parts.push(format!("{} ({}% charging)", title, pct));
                    } else {
                        parts.push(format!("{} ({}%)", title, pct));
                    }
                } else {
                    parts.push(title);
                }
            }
            if mic_muted {
                parts.push("MIC MUTED".to_string());
            }
            let tooltip = if parts.is_empty() {
                "Lyre — Audio Switcher".to_string()
            } else {
                format!("Lyre — {}", parts.join(" · "))
            };
            tray.update_live_status(mic_muted, &tooltip);
        }
    }

    fn process_jump_list_commands(&mut self, ctx: &Context) {
        let cmds = self.jump_ipc.poll_commands();
        for cmd in cmds {
            match cmd {
                JumpListCommand::SwitchButton(btn_id) => {
                    if let Some(idx) = self.config.buttons.iter().position(|b| b.id == btn_id) {
                        let title = self.config.buttons[idx].title.clone();
                        self.switch_button_by_index(idx);
                        if self.editor.status_message.is_none() {
                            self.editor
                                .set_status_message(format!("Switched to {}", title));
                        }
                    }
                }
                JumpListCommand::ToggleMuteOutputs => {
                    if let Ok(muted) = self.audio.toggle_mute_outputs() {
                        self.editor.set_status_message(if muted {
                            "All outputs muted".to_string()
                        } else {
                            "Outputs unmuted".to_string()
                        });
                    }
                }
                JumpListCommand::ToggleMuteInputs => {
                    if let Ok(muted) = self.audio.toggle_mute_inputs() {
                        self.editor.set_status_message(if muted {
                            "All microphones muted".to_string()
                        } else {
                            "Microphones unmuted".to_string()
                        });
                    }
                }
                JumpListCommand::OpenVisualizerStudio => {
                    if !self.config.window.visible {
                        self.set_visibility(ctx, true);
                    }
                    self.editor
                        .open_visualizer_picker(self.hwnd, ctx.pixels_per_point());
                }
                JumpListCommand::ToggleMinimalist => {
                    if !self.config.window.visible {
                        self.set_visibility(ctx, true);
                    }
                    self.set_minimalist_mode(ctx, !self.config.window.minimalist_mode);
                }
                JumpListCommand::ShowWindow => {
                    self.set_visibility(ctx, true);
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
            }
        }
    }

    fn process_tray_commands(&mut self, ctx: &Context) {
        let mut commands = Vec::new();
        if let Some(ref tray) = self.tray {
            if tray.is_quit_requested() {
                self.quit_requested = true;
            }
            while let Some(cmd) = tray.poll_command() {
                commands.push(cmd);
            }
        }

        for cmd in commands {
            match cmd {
                TrayCommand::SetVisibility(visible) => {
                    if !visible {
                        self.close_child_viewports(ctx);
                        self.sync_placement_from_win32(ctx.pixels_per_point());
                    }
                    self.config.window.visible = visible;
                    if let Some(hwnd) = self.hwnd {
                        win32_window::apply_window_taskbar_style(hwnd, self.config.window.hide_from_taskbar);
                        win32_window::apply_dark_title_bar_win32(
                            hwnd,
                            self.config.window.theme_mode == ThemeMode::Dark,
                        );
                        win32_window::set_always_on_top_win32(hwnd, self.config.window.always_on_top);
                    }
                    if !visible {
                        let _ = config::save_config(&self.config);
                        self.dirty_config = false;
                    } else {
                        self.mark_config_dirty();
                    }
                }
                TrayCommand::SetAlwaysOnTop(top) => {
                    self.config.window.always_on_top = top;
                    self.sync_window_mode(ctx);
                    self.mark_config_dirty();
                }
                TrayCommand::OpenConfigMode => {
                    self.config.window.visible = true;
                    self.set_minimalist_mode(ctx, false);
                    if let Some(hwnd) = self.hwnd {
                        win32_window::set_window_visible_win32(hwnd, true);
                    }
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    self.mark_config_dirty();
                }
                TrayCommand::Quit => {
                    self.close_child_viewports(ctx);
                    self.sync_placement_from_win32(ctx.pixels_per_point());
                    self.config.window.visible = true;
                    let _ = config::save_config(&self.config);
                    self.dirty_config = false;
                    self.quit_requested = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                TrayCommand::ContextSwitchButton(idx) => {
                    self.switch_button_by_index(idx);
                }
                TrayCommand::ContextEditButton(idx) => {
                    if idx < self.config.buttons.len() {
                        self.editor.selected_button_idx = Some(idx);
                    }
                }
                TrayCommand::ContextDuplicateButton(idx) => {
                    if let Some(mut cloned) = self.config.buttons.get(idx).cloned() {
                        cloned.id = uuid::Uuid::new_v4().to_string();
                        cloned.badge_enabled = true;
                        cloned.badge_number = cloned.badge_number.saturating_add(1);
                        let insert_at = (idx + 1).min(self.config.buttons.len());
                        self.config.buttons.insert(insert_at, cloned);
                        self.mark_config_dirty();
                    }
                }
                TrayCommand::ContextDeleteButton(idx) => {
                    if idx < self.config.buttons.len() {
                        self.config.buttons.remove(idx);
                        if self.editor.selected_button_idx == Some(idx) {
                            self.editor.selected_button_idx = None;
                        }
                        self.mark_config_dirty();
                    }
                }
                TrayCommand::ContextAddButton => {
                    let new_btn = crate::ui::grid::create_new_button_from_audio(
                        &self.audio,
                        self.config.buttons.len(),
                    );
                    self.config.buttons.push(new_btn);
                    self.editor.selected_button_idx = Some(self.config.buttons.len() - 1);
                    self.mark_config_dirty();
                }
                TrayCommand::ContextToggleMuteOutputs => {
                    if let Err(err) = self.audio.toggle_mute_outputs() {
                        self.editor.set_status_message(err);
                    }
                }
                TrayCommand::ContextToggleMuteInputs => {
                    if let Err(err) = self.audio.toggle_mute_inputs() {
                        self.editor.set_status_message(err);
                    }
                }
                TrayCommand::ContextToggleMinimalist => {
                    self.set_minimalist_mode(ctx, !self.config.window.minimalist_mode);
                }
                TrayCommand::ContextToggleTheme => {
                    self.config.window.theme_mode = match self.config.window.theme_mode {
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::Dark,
                    };
                    self.sync_window_mode(ctx);
                    self.mark_config_dirty();
                }
                TrayCommand::ContextToggleLabels => {
                    let any_shown = self.config.buttons.iter().any(|b| b.show_label);
                    let next = !any_shown;
                    for btn in &mut self.config.buttons {
                        btn.show_label = next;
                    }
                    self.mark_config_dirty();
                }
            }
        }
    }

    /// Detects 8-way edge/corner resize interactions when operating in Minimalist Frameless Mode.
    fn handle_frameless_edge_resize(&self, ctx: &Context, _viewport_rect: Rect) -> bool {
        if !self.config.window.minimalist_mode || self.config.window.layout_locked {
            return false;
        }

        let border = 5.0;
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return false;
        };

        let full_rect = ctx.screen_rect();
        let left = (pos.x - full_rect.left()).abs() <= border;
        let right = (full_rect.right() - pos.x).abs() <= border;
        let top = (pos.y - full_rect.top()).abs() <= border;
        let bottom = (full_rect.bottom() - pos.y).abs() <= border;

        let dir = match (left, right, top, bottom) {
            (true, _, true, _) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe)),
            (_, true, true, _) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw)),
            (true, _, _, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw)),
            (_, true, _, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe)),
            (true, _, _, _) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
            (_, true, _, _) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
            (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
            (_, _, _, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
            _ => None,
        };

        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary)) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(resize_dir));
            }
            true
        } else {
            false
        }
    }

    /// Queries the live Win32 `HWND` for its current virtual-screen coordinates and display monitor,
    /// updating `self.config.window` whenever the window moves across pixels or monitors.
    fn sync_placement_from_win32(&mut self, pixels_per_point: f32) -> bool {
        if self.dock_progress > 0.01 {
            return false;
        }
        let Some(hwnd) = self.hwnd else {
            return false;
        };
        let Some(placement) = win32_window::query_window_placement_win32(hwnd) else {
            return false;
        };

        let pos_changed = self
            .config
            .window
            .physical_x
            .map(|px| (px - placement.physical_x).abs() > 1)
            .unwrap_or(true)
            || self
                .config
                .window
                .physical_y
                .map(|py| (py - placement.physical_y).abs() > 1)
                .unwrap_or(true);
        let mon_changed = self.config.window.monitor_name.as_deref()
            != Some(placement.monitor_name.as_str())
            || self.config.window.monitor_rect != Some(placement.monitor_rect);

        if pos_changed || mon_changed {
            let ppp = pixels_per_point.max(1.0);
            let lx = placement.physical_x as f32 / ppp;
            let ly = placement.physical_y as f32 / ppp;
            self.last_known_pos = Some([lx, ly]);
            self.config.window.x = Some(lx);
            self.config.window.y = Some(ly);
            self.config.window.physical_x = Some(placement.physical_x);
            self.config.window.physical_y = Some(placement.physical_y);
            self.config.window.monitor_name = Some(placement.monitor_name);
            self.config.window.monitor_rect = Some(placement.monitor_rect);
            self.config.window.monitor_rel_x = Some(placement.monitor_rel_x);
            self.config.window.monitor_rel_y = Some(placement.monitor_rel_y);
            self.last_window_move_at = Some(Instant::now());
            self.snap_pending = true;
            self.mark_config_dirty();
            true
        } else {
            false
        }
    }

    fn track_viewport_geometry(&mut self, ctx: &Context) {
        if self.startup_placement_frames > 0 {
            return;
        }

        let (inner_rect, outer_rect) = ctx.input(|i| {
            let vp = i.viewport();
            (vp.inner_rect, vp.outer_rect)
        });

        if let Some(inner) = inner_rect {
            let sz = [inner.width(), inner.height()];
            if sz[0] >= 80.0 && sz[1] >= 50.0 && self.mode_transition_frames == 0 {
                let changed = self
                    .last_known_size
                    .map(|prev| (prev[0] - sz[0]).abs() > 1.0 || (prev[1] - sz[1]).abs() > 1.0)
                    .unwrap_or(true);
                if changed {
                    self.last_known_size = Some(sz);
                    self.config.window.width = sz[0];
                    self.config.window.height = sz[1];
                    self.mark_config_dirty();
                }
            }
        }

        if self.hwnd.is_some() {
            self.sync_placement_from_win32(ctx.pixels_per_point());
        } else if let Some(outer) = outer_rect {
            let pos = [outer.min.x, outer.min.y];
            if pos[0] > -10000.0 && pos[1] > -10000.0 {
                let changed = self
                    .last_known_pos
                    .map(|prev| (prev[0] - pos[0]).abs() > 1.0 || (prev[1] - pos[1]).abs() > 1.0)
                    .unwrap_or(true);
                if changed {
                    self.last_known_pos = Some(pos);
                    self.config.window.x = Some(pos[0]);
                    self.config.window.y = Some(pos[1]);
                    self.mark_config_dirty();
                }
            }
        }
    }
}

impl eframe::App for LyreApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        match self.config.window.theme_mode {
            ThemeMode::Dark => [13.0 / 255.0, 14.0 / 255.0, 17.0 / 255.0, 1.0],
            ThemeMode::Light => [244.0 / 255.0, 245.0 / 255.0, 248.0 / 255.0, 1.0],
        }
    }

    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        // 1. One-time Win32 HWND setup: apply WS_EX_TOOLWINDOW, DWM immersive dark mode, and restore monitor placement
        if !self.initialized_window {
            apply_theme(ctx, self.config.window.theme_mode);
            if let Some(hwnd) = win32_window::extract_hwnd(frame) {
                self.hwnd = Some(hwnd);
                let _ = win32_window::restore_window_placement_win32(
                    hwnd,
                    &self.config.window,
                    ctx.pixels_per_point(),
                );
                win32_window::apply_window_taskbar_style(hwnd, self.config.window.hide_from_taskbar);
                win32_window::apply_dark_title_bar_win32(
                    hwnd,
                    self.config.window.theme_mode == ThemeMode::Dark,
                );
                win32_window::set_always_on_top_win32(hwnd, self.config.window.always_on_top);
                if let Some(ref tray) = self.tray {
                    tray.bind_window_and_context(hwnd, ctx.clone());
                }
            }
            self.initialized_window = true;
        }

        if self.startup_placement_frames > 0 {
            if let Some(hwnd) = self.hwnd {
                let _ = win32_window::restore_window_placement_win32(
                    hwnd,
                    &self.config.window,
                    ctx.pixels_per_point(),
                );
            }
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(
                self.config.window.width,
                self.config.window.height,
            )));
            self.startup_placement_frames -= 1;
            ctx.request_repaint();
        }

        // 2. Poll real-time COM IMMNotificationClient updates, run Audio Device Watchdog & System Tray commands
        if self.audio.poll_updates() {
            if self.audio.heal_stale_button_ids(&mut self.config.buttons) {
                self.mark_config_dirty();
            }
            self.run_device_watchdog();
        }
        self.process_tray_commands(ctx);
        self.process_jump_list_commands(ctx);
        self.sync_jump_list_if_buttons_changed();
        self.update_tray_live_status_and_battery_alerts();

        // 3. Intercept window close button (X): hide to System Tray unless Quit was explicitly requested
        if ctx.input(|i| i.viewport().close_requested()) {
            self.restore_dock_expanded_if_hidden();
            self.sync_placement_from_win32(ctx.pixels_per_point());
            if self.quit_requested {
                let _ = config::save_config(&self.config);
                self.dirty_config = false;
                return;
            } else {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.set_visibility(ctx, false);
            }
        }

        // 4. Keyboard shortcuts:
        //    - F2 or Ctrl+Comma: Toggle Minimalist Mode <-> Configuration/Edit Mode
        //    - Ctrl+Q: Quit Lyre
        let toggle_mode_shortcut = ctx.input(|i| {
            i.key_pressed(Key::F2) || (i.modifiers.ctrl && i.key_pressed(Key::Comma))
        });
        if toggle_mode_shortcut {
            self.set_minimalist_mode(ctx, !self.config.window.minimalist_mode);
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::Q)) {
            self.restore_dock_expanded_if_hidden();
            self.close_child_viewports(ctx);
            self.sync_placement_from_win32(ctx.pixels_per_point());
            self.config.window.visible = true;
            let _ = config::save_config(&self.config);
            self.dirty_config = false;
            self.quit_requested = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }

        // 5. Track window position and size changes, then apply Magnetic Snapping & Dock Auto-Hide
        self.track_viewport_geometry(ctx);
        self.update_magnetic_snap_and_dock(ctx);

        let edit_mode = !self.config.window.minimalist_mode;

        // 6. Top Configuration Toolbar (only shown when in Configuration / Edit Mode)
        if edit_mode {
            let mut enter_minimalist = false;
            let mut strip_toggled_to: Option<bool> = None;
            let (bar_bg, bar_border) = match self.config.window.theme_mode {
                ThemeMode::Dark => (
                    Color32::from_rgb(16, 18, 22),
                    Color32::from_rgb(34, 37, 46),
                ),
                ThemeMode::Light => (
                    Color32::from_rgb(248, 249, 252),
                    Color32::from_rgb(218, 222, 232),
                ),
            };

            let bar_resp = TopBottomPanel::top("lyre_config_top_bar")
                .frame(
                    EguiFrame::none()
                        .fill(bar_bg)
                        .stroke(Stroke::new(1.0, bar_border))
                        .inner_margin(Margin::symmetric(10.0, 7.0)),
                )
                .show(ctx, |ui| {
                    let prev_theme = self.config.window.theme_mode;
                    let prev_top = self.config.window.always_on_top;
                    let prev_strip = self.config.window.compact_strip_mode;
                    if render_top_config_bar(
                        ui,
                        &mut self.config,
                        &mut self.audio,
                        &mut self.editor,
                        &mut enter_minimalist,
                    ) {
                        if self.config.window.theme_mode != prev_theme
                            || self.config.window.always_on_top != prev_top
                        {
                            self.sync_window_mode(ctx);
                        }
                        if self.config.window.compact_strip_mode != prev_strip {
                            strip_toggled_to = Some(self.config.window.compact_strip_mode);
                        }
                        self.mark_config_dirty();
                    }
                });

            let bar_h = bar_resp.response.rect.height();
            if bar_h >= 20.0 {
                self.last_top_bar_height = bar_h;
            }

            if let Some(target_strip) = strip_toggled_to {
                self.set_compact_strip_mode(ctx, target_strip);
            }
            if enter_minimalist {
                self.set_minimalist_mode(ctx, true);
            }
        }

        // Enforce locked grid size across the mode transition so Win32/winit decoration changes
        // never stretch or squash the device cards.
        if self.mode_transition_frames > 0 {
            if let Some([gw, gh]) = self.locked_grid_size {
                let desired_w = gw.max(110.0);
                let desired_h = if self.config.window.minimalist_mode {
                    gh.max(68.0)
                } else {
                    (gh + self.last_top_bar_height).max(110.0)
                };
                self.config.window.width = desired_w;
                self.config.window.height = desired_h;
                self.last_known_size = Some([desired_w, desired_h]);
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(
                    desired_w, desired_h,
                )));
                ctx.request_repaint();
            }
            self.mode_transition_frames -= 1;
            if self.mode_transition_frames == 0 {
                self.locked_grid_size = None;
            }
        }

        // 7. Central Responsive Button Grid
        let panel_bg = match self.config.window.theme_mode {
            ThemeMode::Dark => Color32::from_rgb(13, 14, 17),
            ThemeMode::Light => Color32::from_rgb(244, 245, 248),
        };

        let avail_before_central = ctx.available_rect();
        if self.mode_transition_frames == 0
            && avail_before_central.width() >= 80.0
            && avail_before_central.height() >= 48.0
        {
            self.last_grid_panel_size =
                Some([avail_before_central.width(), avail_before_central.height()]);
        }

        CentralPanel::default()
            .frame(EguiFrame::none().fill(panel_bg).inner_margin(Margin::same(3.0)))
            .show(ctx, |ui| {
                let raw_rect = ui.max_rect();
                let viewport_rect = if let Some([gw, gh]) = self.locked_grid_size {
                    let target_w = (gw - 6.0).max(40.0);
                    let target_h = (gh - 6.0).max(40.0);
                    Rect::from_min_size(raw_rect.min, egui::vec2(target_w, target_h))
                } else {
                    raw_rect
                };
                let in_resize_zone = self.handle_frameless_edge_resize(ctx, raw_rect);

                let bg_event = render_button_grid(
                    ui,
                    viewport_rect,
                    &self.config,
                    &self.audio,
                    !self.config.window.minimalist_mode,
                    &mut self.icon_cache,
                );

                if !in_resize_zone {
                    match bg_event {
                        GridEvent::SwitchDevice(btn_idx) => {
                            self.editor.context_menu = None;
                            self.switch_button_by_index(btn_idx);
                        }
                        GridEvent::ToggleMuteDevice(btn_idx) => {
                            self.editor.context_menu = None;
                            self.toggle_mute_button_by_index(ctx, btn_idx);
                        }
                        GridEvent::AdjustVolume {
                            button_idx,
                            delta_pct,
                        } => {
                            self.adjust_volume_by_index(ctx, button_idx, delta_pct);
                        }
                        GridEvent::EditButton(idx) => {
                            self.editor.context_menu = None;
                            self.editor.selected_button_idx = Some(idx);
                        }
                        GridEvent::MoveButton { from, to } => {
                            self.editor.context_menu = None;
                            if from < self.config.buttons.len() && to < self.config.buttons.len() {
                                let item = self.config.buttons.remove(from);
                                self.config.buttons.insert(to, item);
                                if self.editor.selected_button_idx == Some(from) {
                                    self.editor.selected_button_idx = Some(to);
                                }
                                self.mark_config_dirty();
                            }
                        }
                        GridEvent::OpenContextMenu { button_idx } => {
                            self.editor.open_context_menu(
                                self.hwnd,
                                button_idx,
                                ctx.pixels_per_point(),
                            );
                        }
                        GridEvent::StartWindowDrag => {
                            if !self.config.window.layout_locked {
                                self.editor.context_menu = None;
                                if let Some(hwnd) = self.hwnd {
                                    win32_window::start_window_drag_win32(hwnd);
                                }
                                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                                ctx.request_repaint_after(Duration::from_millis(250));
                            }
                        }
                        GridEvent::AddFirstButton => {
                            self.editor.context_menu = None;
                            let new_btn = crate::ui::grid::create_new_button_from_audio(
                                &self.audio,
                                self.config.buttons.len(),
                            );
                            self.config.buttons.push(new_btn);
                            self.editor.selected_button_idx = Some(self.config.buttons.len() - 1);
                            self.mark_config_dirty();
                        }
                        GridEvent::None => {
                            let pointer_drag = ui.input(|i| {
                                i.pointer.is_decidedly_dragging()
                                    && ((i.pointer.primary_down() && i.modifiers.alt)
                                        || i.pointer.secondary_down())
                            });
                            if pointer_drag && self.editor.selected_button_idx.is_none() {
                                self.editor.context_menu = None;
                                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                            }
                        }
                    }
                }
            });

        // 8. Custom Linear / Raycast Matte Obsidian Right-Click Context Window
        match render_context_menu_viewport(ctx, &self.config, &self.audio, &mut self.editor) {
            ContextMenuAction::None => {}
            ContextMenuAction::SwitchButton(idx) => {
                self.switch_button_by_index(idx);
            }
            ContextMenuAction::ToggleMuteButton(idx) => {
                self.toggle_mute_button_by_index(ctx, idx);
            }
            ContextMenuAction::EditButton(idx) => {
                if idx < self.config.buttons.len() {
                    self.editor.selected_button_idx = Some(idx);
                }
            }
            ContextMenuAction::DuplicateButton(idx) => {
                if let Some(mut cloned) = self.config.buttons.get(idx).cloned() {
                    cloned.id = uuid::Uuid::new_v4().to_string();
                    cloned.badge_enabled = true;
                    cloned.badge_number = cloned.badge_number.saturating_add(1);
                    let insert_at = (idx + 1).min(self.config.buttons.len());
                    self.config.buttons.insert(insert_at, cloned);
                    self.mark_config_dirty();
                }
            }
            ContextMenuAction::DeleteButton(idx) => {
                if idx < self.config.buttons.len() {
                    self.config.buttons.remove(idx);
                    if self.editor.selected_button_idx == Some(idx) {
                        self.editor.selected_button_idx = None;
                    }
                    self.mark_config_dirty();
                }
            }
            ContextMenuAction::AddButton => {
                let new_btn = crate::ui::grid::create_new_button_from_audio(
                    &self.audio,
                    self.config.buttons.len(),
                );
                self.config.buttons.push(new_btn);
                self.editor.selected_button_idx = Some(self.config.buttons.len() - 1);
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleMuteOutputs => {
                if let Err(err) = self.audio.toggle_mute_outputs() {
                    self.editor.set_status_message(err);
                }
            }
            ContextMenuAction::ToggleMuteInputs => {
                if let Err(err) = self.audio.toggle_mute_inputs() {
                    self.editor.set_status_message(err);
                }
            }
            ContextMenuAction::ToggleMinimalist => {
                self.set_minimalist_mode(ctx, !self.config.window.minimalist_mode);
            }
            ContextMenuAction::ToggleTheme => {
                self.config.window.theme_mode = match self.config.window.theme_mode {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                };
                self.sync_window_mode(ctx);
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleLabels => {
                let any_shown = self.config.buttons.iter().any(|b| b.show_label);
                let next = !any_shown;
                for btn in &mut self.config.buttons {
                    btn.show_label = next;
                }
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleVuMeter => {
                self.config.window.show_vu_meter = !self.config.window.show_vu_meter;
                self.mark_config_dirty();
            }
            ContextMenuAction::OpenVisualizerPicker => {
                self.editor
                    .open_visualizer_picker(self.hwnd, ctx.pixels_per_point());
            }
            ContextMenuAction::OpenMiniMixer => {
                self.editor
                    .open_mini_mixer(self.hwnd, ctx.pixels_per_point());
            }
            ContextMenuAction::ToggleAlwaysOnTop => {
                self.config.window.always_on_top = !self.config.window.always_on_top;
                self.sync_window_mode(ctx);
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleLaunchAtStartup => {
                let target = !self.config.window.launch_at_startup;
                match config::set_launch_at_startup(target) {
                    Ok(()) => {
                        self.config.window.launch_at_startup = target;
                        self.mark_config_dirty();
                    }
                    Err(err) => {
                        self.editor.set_status_message(err);
                    }
                }
            }
            ContextMenuAction::ToggleCompactStrip => {
                let target = !self.config.window.compact_strip_mode;
                self.set_compact_strip_mode(ctx, target);
            }
            ContextMenuAction::ToggleMagneticSnap => {
                self.config.window.magnetic_snap = !self.config.window.magnetic_snap;
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleDockAutoHide => {
                self.config.window.dock_auto_hide = !self.config.window.dock_auto_hide;
                if !self.config.window.dock_auto_hide {
                    self.restore_dock_expanded_if_hidden();
                    self.dock_edge = None;
                    self.dock_expanded_pos = None;
                } else {
                    self.dock_last_hover = Instant::now();
                }
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleWatchdog => {
                self.config.window.watchdog_enabled = !self.config.window.watchdog_enabled;
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleHideFromTaskbar => {
                self.config.window.hide_from_taskbar = !self.config.window.hide_from_taskbar;
                if let Some(hwnd) = self.hwnd {
                    win32_window::apply_window_taskbar_style(
                        hwnd,
                        self.config.window.hide_from_taskbar,
                    );
                }
                self.editor.set_status_message(if self.config.window.hide_from_taskbar {
                    "Hidden from Taskbar (Tray only)".to_string()
                } else {
                    "Shown on Taskbar".to_string()
                });
                self.mark_config_dirty();
            }
            ContextMenuAction::ToggleLayoutLock => {
                self.config.window.layout_locked = !self.config.window.layout_locked;
                ctx.send_viewport_cmd(ViewportCommand::Resizable(
                    !self.config.window.layout_locked,
                ));
                self.editor.set_status_message(if self.config.window.layout_locked {
                    "Layout & Position Locked".to_string()
                } else {
                    "Layout & Position Unlocked".to_string()
                });
                self.mark_config_dirty();
            }
            ContextMenuAction::HideToTray => {
                self.set_visibility(ctx, false);
            }
            ContextMenuAction::QuitApp => {
                self.restore_dock_expanded_if_hidden();
                self.close_child_viewports(ctx);
                self.sync_placement_from_win32(ctx.pixels_per_point());
                self.config.window.visible = true;
                let _ = config::save_config(&self.config);
                self.dirty_config = false;
                self.quit_requested = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }

        // Keep background WASAPI Loopback FFT analyzer active only when needed (0% CPU when hidden or using Classic Studio VU)
        let need_fft = (self.config.window.visible
            && self.config.window.show_vu_meter
            && self.config.window.visualizer_style.uses_fft_loopback())
            || self.editor.visualizer_picker_open;
        self.audio.set_spectrum_enabled(need_fft);

        // 9. Per-button Customization Modal (opens on the same monitor as main_hwnd)
        if render_button_editor_modal(
            ctx,
            self.hwnd,
            &mut self.config,
            &mut self.audio,
            &mut self.editor,
            &mut self.icon_cache,
        ) {
            self.mark_config_dirty();
        }

        // 9a. Live-animated Visualizer Studio picker viewport
        if render_visualizer_picker_viewport(ctx, &mut self.config, &self.audio, &mut self.editor) {
            self.mark_config_dirty();
            if self.config.window.show_vu_meter {
                self.editor.set_status_message(format!(
                    "Visualizer: {}",
                    self.config.window.visualizer_style.display_name()
                ));
            }
        }

        // 9b. Floating Mini Mixer popover (Apps & Sonar Channels)
        render_mini_mixer_viewport(ctx, &self.config, &mut self.audio, &mut self.editor);

        // 9b. Brief auto-fading status/error toast overlay (e.g. clicking an unplugged device)
        if let Some(msg) = self.editor.status_message.clone() {
            let elapsed = self
                .editor
                .status_message_at
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            let total_secs = 2.4f32;
            let fade_secs = 0.45f32;
            if elapsed >= total_secs {
                self.editor.clear_status_message();
            } else {
                let opacity = if elapsed > total_secs - fade_secs {
                    ((total_secs - elapsed) / fade_secs).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                draw_status_toast(ctx, &msg, opacity, self.config.window.theme_mode);
                ctx.request_repaint_after(Duration::from_millis(24));
            }
        }

        // 10. Debounced auto-save to %APPDATA%/Lyre/config.json (deferred while pointer is held/dragging)
        let pointer_busy = ctx.input(|i| i.pointer.any_down());
        if self.dirty_config
            && !pointer_busy
            && self.last_config_change.elapsed() >= Duration::from_millis(250)
        {
            let _ = config::save_config(&self.config);
            self.dirty_config = false;
        } else if self.dirty_config {
            ctx.request_repaint_after(Duration::from_millis(260));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.sync_placement_from_win32(1.0);
        let _ = config::save_config(&self.config);
    }
}

/// Renders a sleek, non-interactive **Linear / Raycast Matte Obsidian** toast pill at the
/// bottom-center of the main window when an action reports a status/error message.
fn draw_status_toast(ctx: &Context, message: &str, opacity: f32, theme_mode: ThemeMode) {
    let alpha = |a: u8| -> u8 { ((a as f32) * opacity).round().clamp(0.0, 255.0) as u8 };
    let screen = ctx.screen_rect();
    if screen.width() < 80.0 || screen.height() < 50.0 {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("lyre_status_toast_layer"),
    ));

    let font = egui::FontId::new(11.5, egui::FontFamily::Proportional);
    let max_text_w = (screen.width() - 40.0).max(60.0);
    let galley = painter.layout(
        message.to_string(),
        font,
        Color32::WHITE,
        max_text_w,
    );
    let pill_w = (galley.size().x + 24.0).min(screen.width() - 16.0);
    let pill_h = (galley.size().y + 12.0).max(26.0);
    let pill_rect = Rect::from_center_size(
        egui::pos2(screen.center().x, screen.bottom() - 10.0 - pill_h * 0.5),
        egui::vec2(pill_w, pill_h),
    );
    let rounding = egui::Rounding::same(8.0);

    let is_info_toast = message.starts_with("Watchdog");
    let (bg, border, text_col) = match (theme_mode, is_info_toast) {
        (ThemeMode::Dark, true) => (
            Color32::from_rgba_unmultiplied(16, 18, 24, alpha(242)),
            Color32::from_rgba_unmultiplied(34, 197, 94, alpha(165)),
            Color32::from_rgba_unmultiplied(134, 239, 172, alpha(255)),
        ),
        (ThemeMode::Light, true) => (
            Color32::from_rgba_unmultiplied(255, 255, 255, alpha(248)),
            Color32::from_rgba_unmultiplied(22, 163, 74, alpha(165)),
            Color32::from_rgba_unmultiplied(21, 128, 61, alpha(255)),
        ),
        (ThemeMode::Dark, false) => (
            Color32::from_rgba_unmultiplied(16, 18, 24, alpha(242)),
            Color32::from_rgba_unmultiplied(239, 68, 68, alpha(165)),
            Color32::from_rgba_unmultiplied(252, 165, 165, alpha(255)),
        ),
        (ThemeMode::Light, false) => (
            Color32::from_rgba_unmultiplied(255, 255, 255, alpha(248)),
            Color32::from_rgba_unmultiplied(220, 38, 38, alpha(165)),
            Color32::from_rgba_unmultiplied(185, 28, 28, alpha(255)),
        ),
    };

    painter.rect_filled(pill_rect, rounding, bg);
    painter.rect_stroke(pill_rect, rounding, Stroke::new(1.0, border));
    painter.galley(
        egui::pos2(
            pill_rect.center().x - galley.size().x * 0.5,
            pill_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        text_col,
    );
}
