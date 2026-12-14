use egui::{
    Align2, Color32, CursorIcon, FontId, Pos2, Rect, Rounding, Sense, Stroke, Ui, Vec2,
};

use crate::audio::{DeviceWirelessStatus, EndpointDirection};
use crate::config::{parse_hex_color, ButtonConfig, IconSource, ThemeMode, VisualizerStyle};
use crate::ui::icons::IconCache;
use crate::ui::theme::{button_font_family, resolve_button_palette};
use crate::ui::visualizers::{draw_visualizer_background, VisualizerAnimState};

/// Transient pop-up overlay shown briefly on a button card while scrolling volume or middle-clicking mute.
#[derive(Debug, Clone, Copy)]
pub struct ButtonVolumePopup {
    /// Current volume percentage (`0..=100`).
    pub volume_pct: u32,
    /// Whether the endpoint is currently muted.
    pub is_muted: bool,
    /// Animated opacity (`0.0..=1.0`) for smooth fade-out.
    pub opacity: f32,
}

/// Computed proportional metrics for a button of cell size `(width, height)`.
#[derive(Debug, Clone, Copy)]
pub struct ProportionalButtonMetrics {
    pub unit_l: f32,
    pub scale_s: f32,
    pub corner_radius: f32,
    pub base_stroke_width: f32,
    pub icon_size: f32,
    pub icon_center_offset_y: f32,
    pub badge_radius: f32,
    pub badge_offset: Vec2,
    pub badge_font_size: f32,
    pub label_font_size: f32,
    pub label_offset_y: f32,
}

impl ProportionalButtonMetrics {
    pub const REF_SIZE: f32 = 96.0;

    pub fn compute(cell_width: f32, cell_height: f32, show_label: bool) -> Self {
        let unit_l = cell_width.min(cell_height).max(20.0);
        let scale_s = unit_l / Self::REF_SIZE;
        let corner_radius = (0.14 * unit_l).clamp(4.0, 22.0);
        let base_stroke_width = (1.15 * scale_s).clamp(1.0, 3.0);

        // Button image size increased by 50% (0.39 * 1.5 = 0.585 when label shown; 0.72 when icon-only)
        let (icon_size, icon_center_offset_y) = if show_label {
            (0.585 * unit_l, -0.025 * unit_l)
        } else {
            (0.72 * unit_l, 0.03 * unit_l)
        };

        let badge_radius = (0.135 * icon_size).max(5.5);
        let badge_offset = Vec2::new(0.35 * icon_size, -0.33 * icon_size);
        let badge_font_size = (1.20 * badge_radius).clamp(6.8, 30.0);

        // Reduced text font size and lowered vertical offset so it fits cleanly beneath the 50% larger icon
        let label_font_size = (0.095 * unit_l).clamp(6.5, 18.5);
        let label_offset_y = 0.37 * unit_l;

        Self {
            unit_l,
            scale_s,
            corner_radius,
            base_stroke_width,
            icon_size,
            icon_center_offset_y,
            badge_radius,
            badge_offset,
            badge_font_size,
            label_font_size,
            label_offset_y,
        }
    }
}

/// Computes the hit-box `Rect` for the top-right three-vertical-ellipses (`⋮`) edit button.
pub fn compute_ellipsis_menu_rect(cell_rect: Rect, scale_s: f32) -> Rect {
    let menu_w = (20.0 * scale_s).clamp(16.0, 28.0);
    let menu_h = (22.0 * scale_s).clamp(17.0, 30.0);
    let menu_margin = (5.0 * scale_s).clamp(3.5, 7.5);
    Rect::from_min_size(
        Pos2::new(
            cell_rect.right() - menu_w - menu_margin,
            cell_rect.top() + menu_margin,
        ),
        Vec2::new(menu_w, menu_h),
    )
}

/// Truncates `text` with a trailing `…` based on actual rendered glyph width in `font_id`
/// so labels never clip or crowd card margins (especially with wide display fonts like `BitcountPropSingle`).
fn truncate_to_pixel_width(
    painter: &egui::Painter,
    text: &str,
    font_id: &FontId,
    max_width: f32,
) -> String {
    let full_w = painter
        .layout_no_wrap(text.to_string(), font_id.clone(), Color32::WHITE)
        .size()
        .x;
    if full_w <= max_width || max_width <= 8.0 {
        return text.to_string();
    }

    let chars: Vec<char> = text.chars().collect();
    let mut lo = 1usize;
    let mut hi = chars.len();
    let mut best = 1usize;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        let w = painter
            .layout_no_wrap(candidate, font_id.clone(), Color32::WHITE)
            .size()
            .x;
        if w <= max_width {
            best = mid;
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    chars[..best].iter().collect::<String>() + "…"
}

/// Renders a single proportionally scaled audio device button inside `cell_rect`
/// using the **Linear / Raycast Matte Obsidian** aesthetic (uniform matte carbon card,
/// subtle animated Studio VU background meter, crisp 1px hairline border, subtle icon well,
/// flush studio rectangular LED indicator, and brief scroll-wheel volume popup HUD).
#[allow(clippy::too_many_arguments)]
pub fn draw_audio_button(
    ui: &mut Ui,
    cell_rect: Rect,
    btn: &ButtonConfig,
    is_active: bool,
    is_muted: bool,
    is_device_present: bool,
    wireless_status: Option<&DeviceWirelessStatus>,
    is_pressed: bool,
    is_being_dragged: bool,
    vu_level: f32,
    visualizer_style: VisualizerStyle,
    viz_anim: &VisualizerAnimState,
    volume_popup: Option<ButtonVolumePopup>,
    theme_mode: ThemeMode,
    edit_mode: bool,
    icon_cache: &mut IconCache,
) {
    if !is_being_dragged {
        let id = ui.make_persistent_id(&btn.id);
        let _response = ui.interact(cell_rect, id, Sense::hover());
    }

    let metrics =
        ProportionalButtonMetrics::compute(cell_rect.width(), cell_rect.height(), btn.show_label);
    let menu_rect = compute_ellipsis_menu_rect(cell_rect, metrics.scale_s);

    let pointer_pos = ui.input(|i| i.pointer.latest_pos().or_else(|| i.pointer.hover_pos()));
    let is_hovered = pointer_pos.map(|p| cell_rect.contains(p)).unwrap_or(false) || is_being_dragged;
    let menu_hovered = !is_being_dragged && pointer_pos.map(|p| menu_rect.contains(p)).unwrap_or(false);

    if is_being_dragged {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if is_hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let palette = resolve_button_palette(
        theme_mode,
        &btn.color_hex,
        is_active,
        is_hovered,
        is_pressed && !menu_hovered,
    );

    let draw_rect = if is_being_dragged {
        cell_rect.expand2(cell_rect.size() * 0.016)
    } else if is_pressed && !menu_hovered {
        cell_rect.shrink(1.0)
    } else {
        cell_rect
    };

    let painter = if is_being_dragged {
        ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("lyre_dragged_card_layer"),
        ))
    } else {
        ui.painter_at(cell_rect.expand(10.0 * metrics.scale_s))
    };
    let rounding = Rounding::same(metrics.corner_radius);

    // 1. Subtle soft elevation shadow & optional active halo
    let shadow_offset = if is_being_dragged {
        Vec2::new(0.0, (4.5 * metrics.scale_s).clamp(3.0, 8.0))
    } else {
        Vec2::new(0.0, (1.5 * metrics.scale_s).clamp(1.0, 3.0))
    };
    let shadow_alpha = if is_being_dragged { 145 } else { 90 };
    painter.rect_filled(
        draw_rect.translate(shadow_offset),
        rounding,
        match theme_mode {
            ThemeMode::Dark => Color32::from_rgba_unmultiplied(0, 0, 0, shadow_alpha),
            ThemeMode::Light => Color32::from_rgba_unmultiplied(15, 23, 42, shadow_alpha / 4),
        },
    );

    if let Some(glow) = palette.glow_color {
        let glow_expand = (2.0 * metrics.scale_s).clamp(1.2, 4.5);
        painter.rect_filled(
            draw_rect.expand(glow_expand),
            Rounding::same(metrics.corner_radius + glow_expand * 0.5),
            glow,
        );
    }

    // 2. Uniform Matte Card Fill (Zero two-tone split bands)
    let body_fill = if is_device_present {
        palette.body_fill
    } else {
        Color32::from_rgba_unmultiplied(
            palette.body_fill.r(),
            palette.body_fill.g(),
            palette.body_fill.b(),
            135,
        )
    };
    painter.rect_filled(draw_rect, rounding, body_fill);

    // 2b. Real-Time Background Audio Visualizer (GPU Mesh + Hybrid Standby / Smooth Fade)
    if (vu_level > 0.004 || viz_anim.is_visible()) && !is_muted && is_device_present {
        let [ar, ag, ab] = parse_hex_color(&btn.color_hex).unwrap_or([59, 130, 246]);
        draw_visualizer_background(
            &painter,
            draw_rect,
            metrics.corner_radius,
            visualizer_style,
            vu_level.clamp(0.0, 1.0),
            viz_anim,
            [ar, ag, ab],
            is_active,
            theme_mode,
            false,
        );
    }

    // 3. Crisp 1px Hairline Border + Single Top-Edge Rim Highlight
    let stroke_width = if is_being_dragged {
        (metrics.base_stroke_width * 2.0).max(1.8)
    } else {
        metrics.base_stroke_width * palette.border_width_mult
    };
    let border_color = if is_device_present {
        palette.border_color
    } else {
        Color32::from_rgba_unmultiplied(
            palette.border_color.r(),
            palette.border_color.g(),
            palette.border_color.b(),
            92,
        )
    };
    painter.rect_stroke(
        draw_rect,
        rounding,
        Stroke::new(stroke_width, border_color),
    );

    let rim_inset = (metrics.corner_radius * 0.85).max(5.0);
    if draw_rect.width() > rim_inset * 2.2 {
        let rim_y = draw_rect.top() + 1.0;
        let rim_col = if is_device_present {
            palette.top_rim_highlight
        } else {
            Color32::from_rgba_unmultiplied(
                palette.top_rim_highlight.r(),
                palette.top_rim_highlight.g(),
                palette.top_rim_highlight.b(),
                palette.top_rim_highlight.a() / 2,
            )
        };
        painter.line_segment(
            [
                Pos2::new(draw_rect.left() + rim_inset, rim_y),
                Pos2::new(draw_rect.right() - rim_inset, rim_y),
            ],
            Stroke::new(1.0, rim_col),
        );
    }

    // 4. Studio Equipment Rectangular LED Indicator (Top-Center)
    //    - Muted  -> Lit Red studio rectangular light
    //    - Active -> Lit Green studio rectangular light
    //    - Unused -> Recessed Matte Grey rectangular slot
    draw_studio_led_indicator(
        &painter,
        draw_rect,
        metrics.scale_s,
        is_active && is_device_present,
        is_muted && is_device_present,
        theme_mode,
    );

    // 5. Centered Device Icon + Subtle Raycast/Linear Squircle Icon Well
    let show_direction_tag = btn.direction == EndpointDirection::Input || edit_mode;
    let active_wireless = wireless_status.filter(|ws| ws.is_wireless && is_device_present);
    let has_meta_row = show_direction_tag || active_wireless.is_some();

    let icon_shift_y = if has_meta_row && btn.show_label && !btn.title.is_empty() {
        -0.025 * metrics.unit_l
    } else {
        0.0
    };
    let icon_center = Pos2::new(
        draw_rect.center().x,
        draw_rect.center().y + metrics.icon_center_offset_y + icon_shift_y,
    );

    if matches!(btn.icon, IconSource::Preset(_)) {
        let max_well_h = if btn.show_label {
            draw_rect.height() * 0.56
        } else {
            draw_rect.height() * 0.72
        };
        let well_size = (metrics.icon_size * 0.98).min(max_well_h).min(draw_rect.width() * 0.76);
        let well_rect = Rect::from_center_size(icon_center, Vec2::splat(well_size));
        let well_rounding = Rounding::same((well_size * 0.24).clamp(4.0, 14.0));
        let (well_fill, well_stroke) = if is_device_present {
            (palette.icon_well_fill, palette.icon_well_stroke)
        } else {
            (
                Color32::from_rgba_unmultiplied(
                    palette.icon_well_fill.r(),
                    palette.icon_well_fill.g(),
                    palette.icon_well_fill.b(),
                    palette.icon_well_fill.a() / 2,
                ),
                Color32::from_rgba_unmultiplied(
                    palette.icon_well_stroke.r(),
                    palette.icon_well_stroke.g(),
                    palette.icon_well_stroke.b(),
                    palette.icon_well_stroke.a() / 2,
                ),
            )
        };
        painter.rect_filled(well_rect, well_rounding, well_fill);
        painter.rect_stroke(well_rect, well_rounding, Stroke::new(1.0, well_stroke));
    }

    let max_icon_bound = if btn.show_label {
        draw_rect.height() * 0.58
    } else {
        draw_rect.height() * 0.74
    };
    let icon_draw_size = match btn.icon {
        IconSource::Preset(_) => (metrics.icon_size * 0.84).min(max_icon_bound * 0.92),
        IconSource::CustomPath(_) => (metrics.icon_size * 1.06).min(max_icon_bound),
    };
    let icon_rect = Rect::from_center_size(icon_center, Vec2::splat(icon_draw_size));

    if let Some(tex) = icon_cache.get_texture(ui.ctx(), &btn.icon, icon_draw_size * 1.5) {
        let base_tint = match btn.icon {
            IconSource::Preset(_) => palette.icon_tint,
            // Preserve true colors and alpha transparency for uploaded PNG/WebP/SVG/ICO/JPG
            IconSource::CustomPath(_) => Color32::WHITE,
        };
        let tint = if is_device_present {
            base_tint
        } else {
            Color32::from_rgba_unmultiplied(base_tint.r(), base_tint.g(), base_tint.b(), 108)
        };
        painter.image(
            tex.id(),
            icon_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
    } else {
        let fallback_tint = if is_device_present {
            palette.icon_tint
        } else {
            Color32::from_rgba_unmultiplied(
                palette.icon_tint.r(),
                palette.icon_tint.g(),
                palette.icon_tint.b(),
                108,
            )
        };
        painter.circle_stroke(
            icon_center,
            metrics.icon_size * 0.35,
            Stroke::new(2.0 * metrics.scale_s, fallback_tint),
        );
    }

    let btn_font = button_font_family(ui.ctx());

    // 6. Optional Circular Corner Number Badge (1, 2, 3...) overlapping top-right of the icon well
    if btn.badge_enabled {
        let badge_center = icon_center + metrics.badge_offset;
        painter.circle_filled(
            badge_center,
            metrics.badge_radius + (1.5 * metrics.scale_s).max(1.2),
            palette.body_fill,
        );
        painter.circle_filled(badge_center, metrics.badge_radius, palette.badge_bg);
        painter.text(
            badge_center,
            Align2::CENTER_CENTER,
            btn.badge_number.to_string(),
            FontId::new(metrics.badge_font_size, btn_font.clone()),
            palette.badge_fg,
        );
    }

    // 7. Optional Text Label ("Icon + Text Title" vs "Icon-Only") rendered in Bitcount Prop Single
    //    Uses exact measured glyph width so labels never crowd card borders or clip early.
    if btn.show_label && !btn.title.is_empty() {
        let label_y = if has_meta_row {
            draw_rect.center().y + 0.33 * metrics.unit_l
        } else {
            draw_rect.center().y + metrics.label_offset_y
        };
        let label_pos = Pos2::new(draw_rect.center().x, label_y);
        let label_font = FontId::new(metrics.label_font_size, btn_font.clone());
        let side_pad = (14.0 * metrics.scale_s).clamp(10.0, 20.0);
        let max_label_w = (draw_rect.width() - side_pad).max(16.0);
        let display_title = truncate_to_pixel_width(&painter, &btn.title, &label_font, max_label_w);
        let label_color = if is_device_present {
            palette.text_color
        } else {
            Color32::from_rgba_unmultiplied(
                palette.text_color.r(),
                palette.text_color.g(),
                palette.text_color.b(),
                115,
            )
        };

        painter.text(
            label_pos,
            Align2::CENTER_CENTER,
            display_title,
            label_font,
            label_color,
        );
    }

    // 8. Clean Centered Telemetry Row beneath the title (MIC/OUT tag · Battery % / Wireless / Zzz)
    //    Keeps the top of the card ultra-clean (just the Studio LED) with zero corner crowding.
    if has_meta_row {
        let row_y = if btn.show_label && !btn.title.is_empty() {
            draw_rect.center().y + 0.432 * metrics.unit_l
        } else {
            draw_rect.bottom() - (10.5 * metrics.scale_s).clamp(8.5, 14.0)
        };
        let dir_tag = if show_direction_tag {
            Some(match btn.direction {
                EndpointDirection::Output => "OUT",
                EndpointDirection::Input => "MIC",
            })
        } else {
            None
        };
        let tag_color = if is_device_present {
            palette.subtext_color
        } else {
            Color32::from_rgba_unmultiplied(
                palette.subtext_color.r(),
                palette.subtext_color.g(),
                palette.subtext_color.b(),
                75,
            )
        };
        let time_s = ui.input(|i| i.time);
        if active_wireless.map(|ws| ws.is_connected && ws.is_charging).unwrap_or(false) {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        draw_centered_telemetry_row(
            &painter,
            Pos2::new(draw_rect.center().x, row_y),
            dir_tag,
            tag_color,
            active_wireless,
            metrics.scale_s,
            &btn_font,
            time_s,
        );
    }

    // 9. Three Vertical Ellipses (`⋮`) Edit Button in the Top-Right Corner
    //    Always visible in Edit Mode, and visible on hover in Minimalist Mode.
    if edit_mode || is_hovered {
        if menu_hovered {
            let hover_pill = match theme_mode {
                ThemeMode::Dark => Color32::from_rgba_unmultiplied(255, 255, 255, 32),
                ThemeMode::Light => Color32::from_rgba_unmultiplied(0, 0, 0, 22),
            };
            painter.rect_filled(menu_rect, Rounding::same(menu_rect.width() * 0.35), hover_pill);
        }

        let dot_r = (1.45 * metrics.scale_s).clamp(1.2, 2.4);
        let dot_spacing = (4.3 * metrics.scale_s).clamp(3.3, 6.8);
        let dot_alpha = if menu_hovered {
            255
        } else if is_hovered {
            205
        } else {
            135
        };
        let dot_color = Color32::from_rgba_unmultiplied(
            palette.text_color.r(),
            palette.text_color.g(),
            palette.text_color.b(),
            dot_alpha,
        );

        let cx = menu_rect.center().x;
        let cy = menu_rect.center().y;
        painter.circle_filled(Pos2::new(cx, cy - dot_spacing), dot_r, dot_color);
        painter.circle_filled(Pos2::new(cx, cy), dot_r, dot_color);
        painter.circle_filled(Pos2::new(cx, cy + dot_spacing), dot_r, dot_color);
    }

    // 10. Brief Scroll-Wheel Volume / Middle-Click Mute HUD Pop-Up Overlay
    if let Some(popup) = volume_popup {
        if popup.opacity > 0.01 {
            let [ar, ag, ab] = parse_hex_color(&btn.color_hex).unwrap_or([59, 130, 246]);
            draw_volume_popup_overlay(
                &painter,
                draw_rect,
                metrics.scale_s,
                popup,
                [ar, ag, ab],
                &btn_font,
                theme_mode,
            );
        }
    }
}

/// Renders a brief, auto-fading **Linear / Raycast Matte Obsidian** volume/mute HUD pill
/// over the lower portion of the button card when scrolling the wheel or middle-clicking.
fn draw_volume_popup_overlay(
    painter: &egui::Painter,
    draw_rect: Rect,
    scale_s: f32,
    popup: ButtonVolumePopup,
    accent_rgb: [u8; 3],
    btn_font: &egui::FontFamily,
    theme_mode: ThemeMode,
) {
    let alpha_f = popup.opacity.clamp(0.0, 1.0);
    let scale_alpha = |a: u8| -> u8 { ((a as f32) * alpha_f).round().clamp(0.0, 255.0) as u8 };

    let pill_w = (draw_rect.width() * 0.84).clamp(48.0, 148.0);
    let pill_h = (24.0 * scale_s).clamp(19.0, 30.0);
    let bottom_margin = (6.5 * scale_s).clamp(4.5, 10.0);
    let pill_rect = Rect::from_center_size(
        Pos2::new(
            draw_rect.center().x,
            draw_rect.bottom() - bottom_margin - pill_h * 0.5,
        ),
        Vec2::new(pill_w, pill_h),
    );
    let pill_rounding = Rounding::same((6.0 * scale_s).clamp(4.5, 8.0));

    let [ar, ag, ab] = if popup.is_muted {
        [239, 68, 68]
    } else {
        accent_rgb
    };

    let (bg_col, border_col, text_col, track_bg) = match theme_mode {
        ThemeMode::Dark => (
            Color32::from_rgba_unmultiplied(11, 12, 16, scale_alpha(238)),
            Color32::from_rgba_unmultiplied(ar, ag, ab, scale_alpha(195)),
            if popup.is_muted {
                Color32::from_rgba_unmultiplied(252, 165, 165, scale_alpha(255))
            } else {
                Color32::from_rgba_unmultiplied(248, 250, 252, scale_alpha(255))
            },
            Color32::from_rgba_unmultiplied(34, 38, 48, scale_alpha(230)),
        ),
        ThemeMode::Light => (
            Color32::from_rgba_unmultiplied(250, 251, 254, scale_alpha(244)),
            Color32::from_rgba_unmultiplied(ar, ag, ab, scale_alpha(185)),
            if popup.is_muted {
                Color32::from_rgba_unmultiplied(220, 38, 38, scale_alpha(255))
            } else {
                Color32::from_rgba_unmultiplied(15, 23, 42, scale_alpha(255))
            },
            Color32::from_rgba_unmultiplied(214, 218, 228, scale_alpha(230)),
        ),
    };

    painter.rect_filled(pill_rect, pill_rounding, bg_col);
    painter.rect_stroke(pill_rect, pill_rounding, Stroke::new(1.0, border_col));

    let label_text = if popup.is_muted {
        "MUTED".to_string()
    } else {
        format!("VOL {}%", popup.volume_pct.min(100))
    };
    let font_sz = (10.2 * scale_s).clamp(8.0, 12.8);
    painter.text(
        Pos2::new(pill_rect.center().x, pill_rect.top() + pill_h * 0.36),
        Align2::CENTER_CENTER,
        label_text,
        FontId::new(font_sz, btn_font.clone()),
        text_col,
    );

    // Mini horizontal studio progress bar inside the bottom of the HUD pill
    let bar_pad_x = (7.0 * scale_s).clamp(5.0, 10.0);
    let bar_h = (3.2 * scale_s).clamp(2.4, 4.2);
    let bar_y = pill_rect.bottom() - (4.2 * scale_s).clamp(3.2, 5.6);
    let track_rect = Rect::from_min_max(
        Pos2::new(pill_rect.left() + bar_pad_x, bar_y - bar_h),
        Pos2::new(pill_rect.right() - bar_pad_x, bar_y),
    );
    let bar_rounding = Rounding::same(bar_h * 0.5);
    painter.rect_filled(track_rect, bar_rounding, track_bg);

    let fill_ratio = if popup.is_muted {
        0.0
    } else {
        (popup.volume_pct.min(100) as f32) / 100.0
    };
    if fill_ratio > 0.0 {
        let fill_w = (track_rect.width() * fill_ratio).max(bar_h);
        let fill_rect = Rect::from_min_size(track_rect.min, Vec2::new(fill_w, track_rect.height()));
        painter.rect_filled(
            fill_rect,
            bar_rounding,
            Color32::from_rgba_unmultiplied(ar, ag, ab, scale_alpha(240)),
        );
    }
}

/// Renders a recessed **Linear / Raycast Matte Obsidian** drop-target slot in the grid
/// while a button tile is actively being dragged to reorder.
pub fn draw_drop_target_slot(
    ui: &mut Ui,
    cell_rect: Rect,
    accent_hex: &str,
    theme_mode: ThemeMode,
) {
    let metrics = ProportionalButtonMetrics::compute(cell_rect.width(), cell_rect.height(), true);
    let slot_rect = cell_rect.shrink(2.0);
    let rounding = Rounding::same(metrics.corner_radius);
    let [ar, ag, ab] = parse_hex_color(accent_hex).unwrap_or([59, 130, 246]);

    let (slot_fill, slot_border) = match theme_mode {
        ThemeMode::Dark => (
            Color32::from_rgba_unmultiplied(ar, ag, ab, 18),
            Color32::from_rgba_unmultiplied(ar, ag, ab, 150),
        ),
        ThemeMode::Light => (
            Color32::from_rgba_unmultiplied(ar, ag, ab, 24),
            Color32::from_rgba_unmultiplied(ar, ag, ab, 165),
        ),
    };

    let painter = ui.painter_at(cell_rect.expand(4.0));
    painter.rect_filled(slot_rect, rounding, slot_fill);
    painter.rect_stroke(slot_rect, rounding, Stroke::new(1.5, slot_border));
}

/// Draws a flush, modern studio-equipment rectangular LED indicator near the top-center of a button:
/// - **Muted (`is_muted`):** Uniform Crimson Red rectangular studio LED (`#EF4444`) with soft ambient halo.
/// - **Active (`is_active && !is_muted`):** Uniform Emerald Green rectangular studio LED (`#22C55E`) with soft ambient halo.
/// - **Unused (`!is_active && !is_muted`):** Recessed Matte Grey rectangular slot (`#23262F`).
fn draw_studio_led_indicator(
    painter: &egui::Painter,
    draw_rect: Rect,
    scale_s: f32,
    is_active: bool,
    is_muted: bool,
    theme_mode: ThemeMode,
) {
    let led_w = (draw_rect.width() * 0.25).clamp(15.0, 38.0);
    let led_h = (5.0 * scale_s).clamp(3.8, 7.2);
    let top_offset = (9.5 * scale_s).clamp(6.5, 13.5);
    let led_rect = Rect::from_center_size(
        Pos2::new(draw_rect.center().x, draw_rect.top() + top_offset),
        Vec2::new(led_w, led_h),
    );
    let led_rounding = Rounding::same((1.5 * scale_s).clamp(1.2, 2.4));

    if is_muted {
        // RED STUDIO LED (Muted)
        painter.rect_filled(
            led_rect.expand((2.4 * scale_s).clamp(1.5, 4.5)),
            Rounding::same(3.0 * scale_s),
            Color32::from_rgba_unmultiplied(239, 68, 68, 48),
        );
        painter.rect_filled(led_rect, led_rounding, Color32::from_rgb(239, 68, 68));
        painter.rect_stroke(
            led_rect,
            led_rounding,
            Stroke::new(1.0, Color32::from_rgb(248, 113, 113)),
        );
    } else if is_active {
        // GREEN STUDIO LED (In Use / Active)
        painter.rect_filled(
            led_rect.expand((2.4 * scale_s).clamp(1.5, 4.5)),
            Rounding::same(3.0 * scale_s),
            Color32::from_rgba_unmultiplied(34, 197, 94, 48),
        );
        painter.rect_filled(led_rect, led_rounding, Color32::from_rgb(34, 197, 94));
        painter.rect_stroke(
            led_rect,
            led_rounding,
            Stroke::new(1.0, Color32::from_rgb(74, 222, 128)),
        );
    } else {
        // EMPTY MATTE GREY STUDIO LED SLOT (Unused)
        let (unlit_fill, bezel_stroke) = match theme_mode {
            ThemeMode::Dark => (
                Color32::from_rgb(30, 33, 41),
                Color32::from_rgb(48, 52, 64),
            ),
            ThemeMode::Light => (
                Color32::from_rgb(214, 218, 228),
                Color32::from_rgb(182, 188, 202),
            ),
        };
        painter.rect_filled(led_rect, led_rounding, unlit_fill);
        painter.rect_stroke(led_rect, led_rounding, Stroke::new(1.0, bezel_stroke));
    }
}

/// Draws the mini battery icon (outline + terminal nub + proportional fill bar).
/// When `is_charging`, adds a soft ambient glow and a silky animated liquid shimmer sweeping
/// left -> right inside the battery bar (clean, zero clutter).
fn draw_mini_battery_icon(
    painter: &egui::Painter,
    bat_rect: Rect,
    pct_clamped: u8,
    fill_col: Color32,
    is_charging: bool,
    time_s: f64,
) {
    let cy = bat_rect.center().y;
    let bat_h = bat_rect.height();

    if is_charging {
        let pulse = 0.5 + 0.5 * ((time_s as f32) * 3.0).sin();
        let glow_a = (20.0 + 18.0 * pulse) as u8;
        painter.rect_filled(
            bat_rect.expand(1.6),
            Rounding::same(2.4),
            Color32::from_rgba_unmultiplied(fill_col.r(), fill_col.g(), fill_col.b(), glow_a),
        );
    }

    painter.rect_stroke(bat_rect, Rounding::same(1.3), Stroke::new(0.95, fill_col));
    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(bat_rect.right() + 0.5, cy - bat_h * 0.24),
            Vec2::new(1.3, bat_h * 0.48),
        ),
        Rounding::same(0.5),
        fill_col,
    );

    let full_inner_w = (bat_rect.width() - 2.2).max(1.0);
    let inner_h = (bat_rect.height() - 2.2).max(1.0);
    let inner_bounds = Rect::from_min_size(
        Pos2::new(bat_rect.left() + 1.1, bat_rect.top() + 1.1),
        Vec2::new(full_inner_w, inner_h),
    );
    let fill_w = (full_inner_w * (pct_clamped as f32 / 100.0)).max(1.1);
    let fill_rect = Rect::from_min_size(inner_bounds.min, Vec2::new(fill_w, inner_h));

    painter.rect_filled(fill_rect, Rounding::same(0.7), fill_col);

    // Animated liquid charging shimmer gliding left -> right inside the battery interior
    if is_charging {
        let clipped = painter.with_clip_rect(inner_bounds);
        let phase = ((time_s as f32) * 0.65).fract();
        let sweep_w = (full_inner_w * 0.48).max(2.6);
        let travel = full_inner_w + sweep_w * 1.4;
        let center_x = inner_bounds.left() - sweep_w * 0.7 + phase * travel;

        // Soft outer shimmer band + crisp bright inner highlight
        let outer = Rect::from_center_size(Pos2::new(center_x, cy), Vec2::new(sweep_w, inner_h));
        let core = Rect::from_center_size(Pos2::new(center_x, cy), Vec2::new(sweep_w * 0.42, inner_h));
        clipped.rect_filled(
            outer,
            Rounding::same(0.5),
            Color32::from_rgba_unmultiplied(224, 247, 255, 115),
        );
        clipped.rect_filled(
            core,
            Rounding::same(0.4),
            Color32::from_rgba_unmultiplied(255, 255, 255, 205),
        );
    }
}

/// Draws a clean, borderless centered telemetry row beneath the button title:
/// e.g. `MIC  •  🔋 56%`, `🔋 56%`, or `MIC  •  Zzz`.
/// Keeps the top of the card uncluttered (only the Studio LED) and well away from rounded borders.
#[allow(clippy::too_many_arguments)]
fn draw_centered_telemetry_row(
    painter: &egui::Painter,
    center: Pos2,
    dir_tag: Option<&str>,
    tag_color: Color32,
    wireless: Option<&DeviceWirelessStatus>,
    scale_s: f32,
    btn_font: &egui::FontFamily,
    time_s: f64,
) {
    let s = scale_s.clamp(0.75, 1.3);
    let tag_font = FontId::new((8.2 * s).clamp(6.8, 10.2), btn_font.clone());
    let pct_font = FontId::new((8.4 * s).clamp(7.2, 10.4), egui::FontFamily::Proportional);

    // Measure Part 1: optional direction tag ("MIC" / "OUT")
    let tag_galley = dir_tag.map(|t| painter.layout_no_wrap(t.to_string(), tag_font.clone(), tag_color));
    let tag_w = tag_galley.as_ref().map(|g| g.size().x).unwrap_or(0.0);

    // Measure Part 2: optional wireless / battery telemetry
    let bat_w = (9.5 * s).clamp(8.0, 11.5);
    let bat_h = (5.8 * s).clamp(4.8, 7.0);
    let mut pct_galley_and_col: Option<(std::sync::Arc<egui::Galley>, Color32, u8, bool)> = None;

    let wireless_w = if let Some(ws) = wireless {
        if ws.is_connected {
            if let Some(pct) = ws.battery_pct {
                let pct_clamped = pct.min(100);
                let col = if ws.is_charging {
                    Color32::from_rgb(56, 189, 248)
                } else if pct_clamped >= 50 {
                    Color32::from_rgb(34, 197, 94)
                } else if pct_clamped >= 20 {
                    Color32::from_rgb(245, 158, 11)
                } else {
                    Color32::from_rgb(239, 68, 68)
                };
                let galley = painter.layout_no_wrap(format!("{}%", pct_clamped), pct_font.clone(), col);
                let w = bat_w + 1.8 + 3.2 + galley.size().x;
                pct_galley_and_col = Some((galley, col, pct_clamped, ws.is_charging));
                w
            } else {
                10.5 * s
            }
        } else {
            15.5 * s
        }
    } else {
        0.0
    };

    let has_both = dir_tag.is_some() && wireless.is_some();
    let sep_w = if has_both { 11.0 * s } else { 0.0 };
    let total_w = tag_w + sep_w + wireless_w;

    let mut cursor_x = center.x - total_w * 0.5;
    let cy = center.y;

    // 1. Draw direction tag ("MIC" / "OUT")
    if let Some(galley) = tag_galley {
        painter.galley(
            Pos2::new(cursor_x, cy - galley.size().y * 0.5),
            galley,
            tag_color,
        );
        cursor_x += tag_w;
    }

    // 2. Draw subtle separator dot when both parts are present
    if has_both {
        let dot_col = Color32::from_rgba_unmultiplied(
            tag_color.r(),
            tag_color.g(),
            tag_color.b(),
            135,
        );
        painter.circle_filled(
            Pos2::new(cursor_x + sep_w * 0.5, cy),
            (1.15 * s).clamp(0.95, 1.5),
            dot_col,
        );
        cursor_x += sep_w;
    }

    // 3. Draw wireless / battery / Zzz telemetry (frameless, clean)
    if let Some(ws) = wireless {
        if ws.is_connected {
            if let Some((galley, fill_col, pct_clamped, is_charging)) = pct_galley_and_col {
                // Mini battery body + terminal nub + animated charging shimmer
                let bat_rect = Rect::from_min_size(
                    Pos2::new(cursor_x, cy - bat_h * 0.5),
                    Vec2::new(bat_w, bat_h),
                );
                draw_mini_battery_icon(painter, bat_rect, pct_clamped, fill_col, is_charging, time_s);

                let text_x = bat_rect.right() + 4.0;
                painter.galley(
                    Pos2::new(text_x, cy - galley.size().y * 0.5),
                    galley,
                    fill_col,
                );
            } else {
                // Emerald 2.4 GHz wireless dot + signal arcs
                let col = Color32::from_rgb(34, 197, 94);
                let c = Pos2::new(cursor_x + 5.2 * s, cy + 1.8 * s);
                painter.circle_filled(c, (1.4 * s).clamp(1.1, 2.0), col);
                for (r_mult, alpha) in [(3.4f32, 210u8), (5.8f32, 130u8)] {
                    let r = r_mult * s;
                    let pts: Vec<Pos2> = (0..=6)
                        .map(|i| {
                            let t = i as f32 / 6.0;
                            let ang = -std::f32::consts::FRAC_PI_4 * 3.0
                                + t * (std::f32::consts::FRAC_PI_2);
                            Pos2::new(c.x + r * ang.cos(), c.y + r * ang.sin())
                        })
                        .collect();
                    painter.add(egui::Shape::line(
                        pts,
                        Stroke::new(
                            (1.1 * s).clamp(0.95, 1.5),
                            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), alpha),
                        ),
                    ));
                }
            }
        } else {
            // Crisp amber staggered vector "Zzz" icon
            let col = Color32::from_rgb(245, 158, 11);
            let draw_z = |c: Pos2, half_w: f32, half_h: f32, stroke_w: f32, alpha: u8| {
                let color = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), alpha);
                painter.add(egui::Shape::line(
                    vec![
                        Pos2::new(c.x - half_w, c.y - half_h),
                        Pos2::new(c.x + half_w, c.y - half_h),
                        Pos2::new(c.x - half_w, c.y + half_h),
                        Pos2::new(c.x + half_w, c.y + half_h),
                    ],
                    Stroke::new(stroke_w, color),
                ));
            };
            draw_z(Pos2::new(cursor_x + 2.4 * s, cy + 2.0 * s), 1.9 * s, 2.1 * s, (1.1 * s).clamp(0.95, 1.5), 175);
            draw_z(Pos2::new(cursor_x + 7.0 * s, cy - 0.1 * s), 2.3 * s, 2.5 * s, (1.2 * s).clamp(1.0, 1.65), 215);
            draw_z(Pos2::new(cursor_x + 12.2 * s, cy - 2.3 * s), 2.7 * s, 2.9 * s, (1.3 * s).clamp(1.1, 1.8), 255);
        }
    }
}

/// Draws a compact, crisp Wireless Link / Battery micro-badge on wireless headset cards:
/// - If connected and `battery_pct` is available: mini battery bar + percentage (Emerald >=50%, Amber 20-49%, Red <20%, Cyan accent + bolt when charging).
/// - If connected without `battery_pct`: Emerald 2.4 GHz wireless arc icon.
/// - If disconnected / asleep: staggered amber vector **Zzz** icon.
#[allow(clippy::too_many_arguments)]
fn draw_wireless_badge(
    painter: &egui::Painter,
    anchor_right_center: Pos2,
    min_left_x: f32,
    ws: &DeviceWirelessStatus,
    scale_s: f32,
    ellipsis_visible: bool,
    theme_mode: ThemeMode,
    time_s: f64,
) {
    // Shift left slightly when the top-right `⋮` edit button is visible so they never overlap
    let x_right = if ellipsis_visible {
        anchor_right_center.x - (16.5 * scale_s).clamp(14.0, 22.0)
    } else {
        anchor_right_center.x
    };
    let cy = anchor_right_center.y;

    if ws.is_connected {
        if let Some(pct) = ws.battery_pct {
            let pct_clamped = pct.min(100);
            let fill_col = if ws.is_charging {
                Color32::from_rgb(56, 189, 248) // Bright Studio Cyan when charging
            } else if pct_clamped >= 50 {
                Color32::from_rgb(34, 197, 94)
            } else if pct_clamped >= 20 {
                Color32::from_rgb(245, 158, 11)
            } else {
                Color32::from_rgb(239, 68, 68)
            };
            let s = scale_s.clamp(0.75, 1.25);
            let font = FontId::new((8.2 * s).clamp(7.2, 10.0), egui::FontFamily::Proportional);
            let text = format!("{}%", pct_clamped);
            let galley = painter.layout_no_wrap(text.clone(), font.clone(), fill_col);
            let bat_w = (9.5 * s).clamp(8.0, 11.5);
            let bat_h = (6.0 * s).clamp(5.2, 7.2);
            let pill_w = 3.5 + bat_w + 1.5 + 3.0 + galley.size().x + 3.5;
            let pill_h = (12.5 * s).clamp(11.0, 14.5);

            // If hovering/edit-mode `⋮` leaves too little room between the pill and the center LED,
            // yield cleanly to `⋮` rather than colliding with the LED.
            if ellipsis_visible && (x_right - pill_w) < min_left_x {
                return;
            }

            let pill_rect = Rect::from_min_size(
                Pos2::new(x_right - pill_w, cy - pill_h * 0.5),
                Vec2::new(pill_w, pill_h),
            );
            let bg = match theme_mode {
                ThemeMode::Dark => Color32::from_rgba_unmultiplied(15, 17, 23, 222),
                ThemeMode::Light => Color32::from_rgba_unmultiplied(242, 244, 250, 236),
            };
            painter.rect_filled(pill_rect, Rounding::same(3.8), bg);
            painter.rect_stroke(
                pill_rect,
                Rounding::same(3.8),
                Stroke::new(
                    0.8,
                    Color32::from_rgba_unmultiplied(fill_col.r(), fill_col.g(), fill_col.b(), 125),
                ),
            );

            // Battery outline + terminal nub + animated charging shimmer
            let bat_rect = Rect::from_min_size(
                Pos2::new(pill_rect.left() + 3.5, cy - bat_h * 0.5),
                Vec2::new(bat_w, bat_h),
            );
            draw_mini_battery_icon(painter, bat_rect, pct_clamped, fill_col, ws.is_charging, time_s);

            let text_x = bat_rect.right() + 4.0;
            painter.text(
                Pos2::new(text_x, cy),
                Align2::LEFT_CENTER,
                text,
                font,
                fill_col,
            );
            return;
        }

        // Subtle Emerald 2.4GHz wireless connected dot + two tiny signal arcs
        let col = Color32::from_rgb(34, 197, 94);
        let c = Pos2::new(x_right - 4.0, cy + 1.5);
        painter.circle_filled(c, (1.6 * scale_s).clamp(1.3, 2.2), col);
        for (r_mult, alpha) in [(3.8f32, 210u8), (6.4f32, 130u8)] {
            let r = (r_mult * scale_s).clamp(r_mult * 0.8, r_mult * 1.3);
            let pts: Vec<Pos2> = (0..=6)
                .map(|i| {
                    let t = i as f32 / 6.0;
                    let ang = -std::f32::consts::FRAC_PI_4 * 3.0
                        + t * (std::f32::consts::FRAC_PI_2);
                    Pos2::new(c.x + r * ang.cos(), c.y + r * ang.sin())
                })
                .collect();
            painter.add(egui::Shape::line(
                pts,
                Stroke::new(
                    (1.15 * scale_s).clamp(1.0, 1.6),
                    Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), alpha),
                ),
            ));
        }
    } else {
        // Headset powered off / asleep while dongle is plugged in -> crisp vector "Zzz" icon
        let col = Color32::from_rgb(245, 158, 11);
        let draw_z = |center: Pos2, half_w: f32, half_h: f32, stroke_w: f32, alpha: u8| {
            let c = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), alpha);
            let tl = Pos2::new(center.x - half_w, center.y - half_h);
            let tr = Pos2::new(center.x + half_w, center.y - half_h);
            let bl = Pos2::new(center.x - half_w, center.y + half_h);
            let br = Pos2::new(center.x + half_w, center.y + half_h);
            painter.add(egui::Shape::line(
                vec![tl, tr, bl, br],
                Stroke::new(stroke_w, c),
            ));
        };

        let s = scale_s.clamp(0.75, 1.35);
        // Three ascending staggered Z strokes (bottom-left smallest -> top-right largest)
        draw_z(Pos2::new(x_right - 13.0 * s, cy + 2.4 * s), 2.1 * s, 2.3 * s, (1.15 * s).clamp(1.0, 1.6), 175);
        draw_z(Pos2::new(x_right - 8.2 * s, cy + 0.1 * s), 2.5 * s, 2.8 * s, (1.25 * s).clamp(1.05, 1.75), 215);
        draw_z(Pos2::new(x_right - 2.8 * s, cy - 2.6 * s), 3.0 * s, 3.3 * s, (1.35 * s).clamp(1.15, 1.9), 255);
    }
}

/// Renders a super-slim horizontal pill card for **Compact / Horizontal Strip Layout** mode:
/// `[ Vertical LED | Icon | Pixel-Truncated Title | Wireless Badge / ⋮ ]`
/// with full background Studio VU meter and scroll-wheel volume popup support.
#[allow(clippy::too_many_arguments)]
pub fn draw_compact_strip_button(
    ui: &mut Ui,
    cell_rect: Rect,
    btn: &ButtonConfig,
    is_active: bool,
    is_muted: bool,
    is_device_present: bool,
    wireless_status: Option<&DeviceWirelessStatus>,
    is_pressed: bool,
    is_being_dragged: bool,
    vu_level: f32,
    visualizer_style: VisualizerStyle,
    viz_anim: &VisualizerAnimState,
    volume_popup: Option<ButtonVolumePopup>,
    theme_mode: ThemeMode,
    edit_mode: bool,
    icon_cache: &mut IconCache,
) {
    if !is_being_dragged {
        let id = ui.make_persistent_id(&btn.id);
        let _response = ui.interact(cell_rect, id, Sense::hover());
    }

    let scale_s = (cell_rect.height() / 48.0).clamp(0.75, 1.35);
    let menu_rect = compute_ellipsis_menu_rect(cell_rect, scale_s * 0.9);
    let pointer_pos = ui.input(|i| i.pointer.latest_pos().or_else(|| i.pointer.hover_pos()));
    let is_hovered = pointer_pos.map(|p| cell_rect.contains(p)).unwrap_or(false) || is_being_dragged;
    let menu_hovered =
        !is_being_dragged && pointer_pos.map(|p| menu_rect.contains(p)).unwrap_or(false);

    if is_being_dragged {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if is_hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let palette = resolve_button_palette(
        theme_mode,
        &btn.color_hex,
        is_active,
        is_hovered,
        is_pressed && !menu_hovered,
    );
    let draw_rect = if is_being_dragged {
        cell_rect.expand2(Vec2::new(2.0, 1.5))
    } else if is_pressed && !menu_hovered {
        cell_rect.shrink(1.0)
    } else {
        cell_rect
    };

    let painter = if is_being_dragged {
        ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("lyre_dragged_card_layer"),
        ))
    } else {
        ui.painter_at(cell_rect.expand(6.0))
    };
    let corner_r = (draw_rect.height() * 0.24).clamp(6.0, 12.0);
    let rounding = Rounding::same(corner_r);

    // 1. Matte card fill
    let body_fill = if is_device_present {
        palette.body_fill
    } else {
        Color32::from_rgba_unmultiplied(
            palette.body_fill.r(),
            palette.body_fill.g(),
            palette.body_fill.b(),
            135,
        )
    };
    painter.rect_filled(draw_rect, rounding, body_fill);

    // 2. Real-time background audio visualizer (GPU Mesh + Hybrid Standby / Smooth Fade)
    if (vu_level > 0.004 || viz_anim.is_visible()) && !is_muted && is_device_present {
        let [ar, ag, ab] = parse_hex_color(&btn.color_hex).unwrap_or([59, 130, 246]);
        draw_visualizer_background(
            &painter,
            draw_rect,
            corner_r,
            visualizer_style,
            vu_level.clamp(0.0, 1.0),
            viz_anim,
            [ar, ag, ab],
            is_active,
            theme_mode,
            true,
        );
    }

    // 3. Hairline border
    let border_col = if is_device_present {
        palette.border_color
    } else {
        Color32::from_rgba_unmultiplied(
            palette.border_color.r(),
            palette.border_color.g(),
            palette.border_color.b(),
            92,
        )
    };
    painter.rect_stroke(
        draw_rect,
        rounding,
        Stroke::new(if is_active { 1.4 } else { 1.0 }, border_col),
    );

    // 4. Compact vertical Studio LED pill on left edge
    let led_w = (3.8 * scale_s).clamp(3.0, 5.0);
    let led_h = (draw_rect.height() * 0.48).clamp(12.0, 24.0);
    let led_rect = Rect::from_center_size(
        Pos2::new(draw_rect.left() + 8.0, draw_rect.center().y),
        Vec2::new(led_w, led_h),
    );
    let led_col = if is_muted && is_device_present {
        Color32::from_rgb(239, 68, 68)
    } else if is_active && is_device_present {
        Color32::from_rgb(34, 197, 94)
    } else if theme_mode == ThemeMode::Dark {
        Color32::from_rgb(38, 42, 52)
    } else {
        Color32::from_rgb(206, 210, 222)
    };
    if (is_active || is_muted) && is_device_present {
        painter.rect_filled(
            led_rect.expand(1.8),
            Rounding::same(3.0),
            Color32::from_rgba_unmultiplied(led_col.r(), led_col.g(), led_col.b(), 52),
        );
    }
    painter.rect_filled(led_rect, Rounding::same(2.0), led_col);

    // 5. Compact Device Icon
    let icon_size = (draw_rect.height() * 0.62).clamp(18.0, 32.0);
    let icon_center = Pos2::new(led_rect.right() + 7.0 + icon_size * 0.5, draw_rect.center().y);
    let icon_rect = Rect::from_center_size(icon_center, Vec2::splat(icon_size));
    if let Some(tex) = icon_cache.get_texture(ui.ctx(), &btn.icon, icon_size * 1.5) {
        let base_tint = match btn.icon {
            IconSource::Preset(_) => palette.icon_tint,
            IconSource::CustomPath(_) => Color32::WHITE,
        };
        let tint = if is_device_present {
            base_tint
        } else {
            Color32::from_rgba_unmultiplied(base_tint.r(), base_tint.g(), base_tint.b(), 108)
        };
        painter.image(
            tex.id(),
            icon_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            tint,
        );
    }

    // 6. Pixel-truncated label in Bitcount Prop Single
    let btn_font = button_font_family(ui.ctx());
    let badge_reserve = match wireless_status {
        Some(ws) if ws.is_wireless && is_device_present && ws.is_connected && ws.battery_pct.is_some() => 42.0,
        Some(ws) if ws.is_wireless && is_device_present => 20.0,
        _ => 0.0,
    };
    let right_reserve = if edit_mode || is_hovered { 22.0 } else { 10.0 } + badge_reserve;
    let text_left = icon_rect.right() + 7.0;
    let max_text_w = (draw_rect.right() - right_reserve - text_left).max(16.0);
    if btn.show_label && !btn.title.is_empty() && max_text_w > 18.0 {
        let font_id = FontId::new((11.0 * scale_s).clamp(9.0, 13.5), btn_font.clone());
        let label = truncate_to_pixel_width(&painter, &btn.title, &font_id, max_text_w);
        let text_col = if is_device_present {
            palette.text_color
        } else {
            Color32::from_rgba_unmultiplied(
                palette.text_color.r(),
                palette.text_color.g(),
                palette.text_color.b(),
                115,
            )
        };
        painter.text(
            Pos2::new(text_left, draw_rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font_id,
            text_col,
        );
    }

    // 7. Wireless badge (if wireless & present)
    if let Some(ws) = wireless_status {
        if ws.is_wireless && is_device_present {
            let time_s = ui.input(|i| i.time);
            if ws.is_connected && ws.is_charging {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
            }
            draw_wireless_badge(
                &painter,
                Pos2::new(draw_rect.right() - 7.0, draw_rect.center().y),
                icon_rect.right() + 6.0,
                ws,
                scale_s * 0.9,
                edit_mode || is_hovered,
                theme_mode,
                time_s,
            );
        }
    }

    // 8. Hover / Edit Mode `⋮` button
    if edit_mode || is_hovered {
        if menu_hovered {
            let hover_pill = match theme_mode {
                ThemeMode::Dark => Color32::from_rgba_unmultiplied(255, 255, 255, 32),
                ThemeMode::Light => Color32::from_rgba_unmultiplied(0, 0, 0, 22),
            };
            painter.rect_filled(menu_rect, Rounding::same(4.0), hover_pill);
        }
        let dot_r = 1.35;
        let dot_sp = 3.8;
        let cx = menu_rect.center().x;
        let cy = menu_rect.center().y;
        let dot_col = Color32::from_rgba_unmultiplied(
            palette.text_color.r(),
            palette.text_color.g(),
            palette.text_color.b(),
            if menu_hovered { 255 } else { 175 },
        );
        painter.circle_filled(Pos2::new(cx, cy - dot_sp), dot_r, dot_col);
        painter.circle_filled(Pos2::new(cx, cy), dot_r, dot_col);
        painter.circle_filled(Pos2::new(cx, cy + dot_sp), dot_r, dot_col);
    }

    // 9. Brief Volume/Mute HUD popup overlay
    if let Some(popup) = volume_popup {
        if popup.opacity > 0.01 {
            let [ar, ag, ab] = parse_hex_color(&btn.color_hex).unwrap_or([59, 130, 246]);
            draw_volume_popup_overlay(
                &painter,
                draw_rect,
                scale_s * 0.85,
                popup,
                [ar, ag, ab],
                &btn_font,
                theme_mode,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proportional_button_scaling_math() {
        let full = ProportionalButtonMetrics::compute(120.0, 120.0, true);
        let two_thirds = ProportionalButtonMetrics::compute(80.0, 80.0, true);

        let ratio = two_thirds.unit_l / full.unit_l;
        assert!((ratio - (2.0 / 3.0)).abs() < 1e-4);
        assert!((two_thirds.icon_size / full.icon_size - (2.0 / 3.0)).abs() < 1e-4);
        assert!((two_thirds.badge_radius / full.badge_radius - (2.0 / 3.0)).abs() < 1e-4);
        assert!((two_thirds.corner_radius / full.corner_radius - (2.0 / 3.0)).abs() < 1e-4);
    }
}
