//! Crisp, DPI-independent monochrome vector micro-icons (`13×13` / `14×14`) for Lyre's
//! right-click context menu, Mini Mixer channels, and navigation chevrons.
//! Completely eliminates missing-glyph tofu boxes (`□`) across all Windows fonts.

use std::f32::consts::{PI, TAU};

use egui::{Color32, Pos2, Rect, Rounding, Shape, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuIcon {
    SetActive,
    MuteOutput,
    MuteMic,
    Customize,
    Duplicate,
    Delete,
    AddDevice,
    Mixer,
    Visualizer,
    Frameless,
    DarkMode,
    Labels,
    CompactStrip,
    AlwaysOnTop,
    LockLayout,
    EdgeSnap,
    AutoHideDock,
    AutoSwitch,
    TrayOnly,
    Startup,
    // Sonar Channel & Fallback Icons
    ChannelMaster,
    ChannelGame,
    ChannelMedia,
    ChannelAux,
    ChannelMic,
    SystemSounds,
}

/// Draws a crisp right-pointing vector chevron (`>`) centered at `center`, replacing Unicode `▸`.
pub fn draw_chevron_right(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let hw = size * 0.28;
    let hh = size * 0.44;
    painter.add(Shape::line(
        vec![
            Pos2::new(center.x - hw, center.y - hh),
            Pos2::new(center.x + hw, center.y),
            Pos2::new(center.x - hw, center.y + hh),
        ],
        Stroke::new(1.3, color),
    ));
}

/// Draws a crisp `13×13` monochrome vector icon centered at `c` using `col`.
pub fn draw_menu_icon(painter: &egui::Painter, c: Pos2, icon: MenuIcon, col: Color32) {
    let st = Stroke::new(1.25, col);
    let thin = Stroke::new(1.1, col);

    match icon {
        MenuIcon::SetActive => {
            // Crisp check inside circle
            painter.circle_stroke(c, 5.5, thin);
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - 2.6, c.y + 0.2),
                    Pos2::new(c.x - 0.6, c.y + 2.2),
                    Pos2::new(c.x + 2.9, c.y - 2.0),
                ],
                st,
            ));
        }
        MenuIcon::MuteOutput => {
            // Speaker + crisp X slash
            draw_speaker_body(painter, Pos2::new(c.x - 2.0, c.y), col);
            painter.line_segment([Pos2::new(c.x + 2.2, c.y - 2.4), Pos2::new(c.x + 5.6, c.y + 2.4)], st);
            painter.line_segment([Pos2::new(c.x + 5.6, c.y - 2.4), Pos2::new(c.x + 2.2, c.y + 2.4)], st);
        }
        MenuIcon::MuteMic | MenuIcon::ChannelMic => {
            // Studio condenser capsule + U-cradle + stem
            let cap = Rect::from_center_size(Pos2::new(c.x, c.y - 1.8), Vec2::new(4.4, 6.4));
            painter.rect_stroke(cap, Rounding::same(2.2), st);
            let arc: Vec<Pos2> = (0..=8)
                .map(|i| {
                    let ang = (i as f32 / 8.0) * PI;
                    Pos2::new(c.x + 4.0 * ang.cos(), c.y - 0.5 + 3.6 * ang.sin())
                })
                .collect();
            painter.add(Shape::line(arc, thin));
            painter.line_segment([Pos2::new(c.x, c.y + 3.1), Pos2::new(c.x, c.y + 5.4)], thin);
            painter.line_segment([Pos2::new(c.x - 2.4, c.y + 5.4), Pos2::new(c.x + 2.4, c.y + 5.4)], thin);
            if icon == MenuIcon::MuteMic {
                painter.line_segment([Pos2::new(c.x - 5.2, c.y - 4.8), Pos2::new(c.x + 5.2, c.y + 4.8)], st);
            }
        }
        MenuIcon::Customize => {
            // 3 horizontal sliders with offset knobs
            for (dy, kx) in [(-3.6f32, -2.0f32), (0.0, 2.2), (3.6, -0.8)] {
                painter.line_segment([Pos2::new(c.x - 5.4, c.y + dy), Pos2::new(c.x + 5.4, c.y + dy)], thin);
                painter.circle_filled(Pos2::new(c.x + kx, c.y + dy), 1.65, col);
            }
        }
        MenuIcon::Duplicate => {
            // Overlapping rounded cards
            let back = Rect::from_center_size(Pos2::new(c.x - 1.6, c.y - 1.6), Vec2::splat(7.4));
            let front = Rect::from_center_size(Pos2::new(c.x + 1.8, c.y + 1.8), Vec2::splat(7.4));
            painter.rect_stroke(back, Rounding::same(1.6), thin);
            painter.rect_stroke(front, Rounding::same(1.6), st);
        }
        MenuIcon::Delete => {
            // Minimalist trash bin
            painter.line_segment([Pos2::new(c.x - 4.8, c.y - 3.2), Pos2::new(c.x + 4.8, c.y - 3.2)], st);
            painter.line_segment([Pos2::new(c.x - 1.8, c.y - 5.0), Pos2::new(c.x + 1.8, c.y - 5.0)], st);
            let bin = Rect::from_min_max(Pos2::new(c.x - 3.6, c.y - 3.0), Pos2::new(c.x + 3.6, c.y + 5.2));
            painter.rect_stroke(bin, Rounding::same(1.2), thin);
            painter.line_segment([Pos2::new(c.x - 1.3, c.y - 1.0), Pos2::new(c.x - 1.3, c.y + 3.2)], thin);
            painter.line_segment([Pos2::new(c.x + 1.3, c.y - 1.0), Pos2::new(c.x + 1.3, c.y + 3.2)], thin);
        }
        MenuIcon::AddDevice => {
            // Plus inside subtle circle
            painter.circle_stroke(c, 5.5, thin);
            painter.line_segment([Pos2::new(c.x - 2.8, c.y), Pos2::new(c.x + 2.8, c.y)], st);
            painter.line_segment([Pos2::new(c.x, c.y - 2.8), Pos2::new(c.x, c.y + 2.8)], st);
        }
        MenuIcon::Mixer => {
            // 3 vertical studio faders with knobs
            for (dx, ky) in [(-3.8f32, -1.6f32), (0.0, 2.0), (3.8, -2.6)] {
                painter.line_segment([Pos2::new(c.x + dx, c.y - 5.2), Pos2::new(c.x + dx, c.y + 5.2)], thin);
                painter.rect_filled(
                    Rect::from_center_size(Pos2::new(c.x + dx, c.y + ky), Vec2::new(3.0, 2.2)),
                    Rounding::same(0.8),
                    col,
                );
            }
        }
        MenuIcon::Visualizer => {
            // 5 audio spectrum bars
            for (dx, hh) in [(-4.4f32, 2.0f32), (-2.2, 4.4), (0.0, 5.4), (2.2, 3.6), (4.4, 2.4)] {
                painter.line_segment(
                    [Pos2::new(c.x + dx, c.y - hh), Pos2::new(c.x + dx, c.y + hh)],
                    Stroke::new(1.35, col),
                );
            }
        }
        MenuIcon::Frameless => {
            // 4 corner crop brackets
            let r = 5.0;
            let l = 2.4;
            for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = Pos2::new(c.x + sx * r, c.y + sy * r);
                painter.line_segment([corner, Pos2::new(corner.x - sx * l, corner.y)], st);
                painter.line_segment([corner, Pos2::new(corner.x, corner.y - sy * l)], st);
            }
        }
        MenuIcon::DarkMode => {
            // Clean crescent moon
            let outer: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let ang = -0.35 + (i as f32 / 12.0) * (PI * 1.38);
                    Pos2::new(c.x + 5.0 * ang.cos(), c.y + 5.0 * ang.sin())
                })
                .collect();
            painter.add(Shape::line(outer, st));
            let inner: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let ang = 0.25 + (i as f32 / 10.0) * (PI * 0.95);
                    Pos2::new(c.x + 2.0 + 3.8 * ang.cos(), c.y - 1.5 + 3.8 * ang.sin())
                })
                .collect();
            painter.add(Shape::line(inner, thin));
        }
        MenuIcon::Labels => {
            // Crisp 'T' typography glyph
            painter.line_segment([Pos2::new(c.x - 4.4, c.y - 4.4), Pos2::new(c.x + 4.4, c.y - 4.4)], st);
            painter.line_segment([Pos2::new(c.x, c.y - 4.4), Pos2::new(c.x, c.y + 4.8)], st);
            painter.line_segment([Pos2::new(c.x - 2.0, c.y + 4.8), Pos2::new(c.x + 2.0, c.y + 4.8)], thin);
        }
        MenuIcon::CompactStrip => {
            // Slim horizontal pill with 3 dots
            let pill = Rect::from_center_size(c, Vec2::new(11.4, 5.4));
            painter.rect_stroke(pill, Rounding::same(2.7), st);
            for dx in [-3.0f32, 0.0, 3.0] {
                painter.circle_filled(Pos2::new(c.x + dx, c.y), 1.0, col);
            }
        }
        MenuIcon::AlwaysOnTop => {
            // Stacked windows with front highlighted
            let back = Rect::from_center_size(Pos2::new(c.x + 1.8, c.y + 1.8), Vec2::splat(7.2));
            let front = Rect::from_center_size(Pos2::new(c.x - 1.8, c.y - 1.8), Vec2::splat(7.2));
            painter.rect_stroke(back, Rounding::same(1.5), thin);
            painter.rect_filled(front, Rounding::same(1.5), col);
        }
        MenuIcon::LockLayout => {
            // Padlock body + shackle
            let body = Rect::from_min_max(Pos2::new(c.x - 4.0, c.y - 0.6), Pos2::new(c.x + 4.0, c.y + 5.0));
            painter.rect_stroke(body, Rounding::same(1.4), st);
            let shackle: Vec<Pos2> = (0..=8)
                .map(|i| {
                    let ang = PI + (i as f32 / 8.0) * PI;
                    Pos2::new(c.x + 2.6 * ang.cos(), c.y - 0.8 + 3.4 * ang.sin())
                })
                .collect();
            painter.add(Shape::line(shackle, st));
            painter.circle_filled(Pos2::new(c.x, c.y + 2.2), 1.0, col);
        }
        MenuIcon::EdgeSnap => {
            // Monitor edge line + magnetizing arrow
            painter.line_segment([Pos2::new(c.x + 4.6, c.y - 5.2), Pos2::new(c.x + 4.6, c.y + 5.2)], st);
            painter.line_segment([Pos2::new(c.x - 4.8, c.y), Pos2::new(c.x + 2.2, c.y)], st);
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - 0.4, c.y - 2.6),
                    Pos2::new(c.x + 2.4, c.y),
                    Pos2::new(c.x - 0.4, c.y + 2.6),
                ],
                st,
            ));
        }
        MenuIcon::AutoHideDock => {
            // Screen box with slim docked bar on right edge
            let box_r = Rect::from_center_size(c, Vec2::new(11.0, 9.0));
            painter.rect_stroke(box_r, Rounding::same(1.8), thin);
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(box_r.right() - 3.0, box_r.top() + 1.8), Pos2::new(box_r.right() - 1.2, box_r.bottom() - 1.8)),
                Rounding::same(0.8),
                col,
            );
        }
        MenuIcon::AutoSwitch => {
            // Wireless radar arcs
            painter.circle_filled(Pos2::new(c.x, c.y + 3.2), 1.3, col);
            for r in [3.6f32, 6.2] {
                let pts: Vec<Pos2> = (0..=8)
                    .map(|i| {
                        let ang = -PI * 0.78 + (i as f32 / 8.0) * (PI * 0.56);
                        Pos2::new(c.x + r * ang.cos(), c.y + 3.2 + r * ang.sin())
                    })
                    .collect();
                painter.add(Shape::line(pts, thin));
            }
        }
        MenuIcon::TrayOnly => {
            // Taskbar tray box + downward chevron
            let tray = Rect::from_min_max(Pos2::new(c.x - 5.2, c.y + 1.4), Pos2::new(c.x + 5.2, c.y + 5.0));
            painter.rect_stroke(tray, Rounding::same(1.2), thin);
            painter.line_segment([Pos2::new(c.x, c.y - 5.0), Pos2::new(c.x, c.y - 0.4)], st);
            painter.add(Shape::line(
                vec![
                    Pos2::new(c.x - 2.4, c.y - 2.4),
                    Pos2::new(c.x, c.y - 0.2),
                    Pos2::new(c.x + 2.4, c.y - 2.4),
                ],
                st,
            ));
        }
        MenuIcon::Startup => {
            // Clean power-on / launch bolt
            let arc: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let ang = -PI * 0.22 + (i as f32 / 12.0) * (PI * 1.44);
                    Pos2::new(c.x + 4.8 * ang.cos(), c.y + 0.5 + 4.8 * ang.sin())
                })
                .collect();
            painter.add(Shape::line(arc, thin));
            painter.line_segment([Pos2::new(c.x, c.y - 5.2), Pos2::new(c.x, c.y - 0.6)], st);
        }
        MenuIcon::ChannelMaster | MenuIcon::SystemSounds => {
            // Speaker + two crisp sound arcs
            draw_speaker_body(painter, Pos2::new(c.x - 2.0, c.y), col);
            for r in [3.2f32, 5.4] {
                let pts: Vec<Pos2> = (0..=6)
                    .map(|i| {
                        let ang = -0.65 + (i as f32 / 6.0) * 1.3;
                        Pos2::new(c.x + 0.8 + r * ang.cos(), c.y + r * ang.sin())
                    })
                    .collect();
                painter.add(Shape::line(pts, thin));
            }
        }
        MenuIcon::ChannelGame => {
            // Minimalist gamepad silhouette (pill + D-pad + 2 buttons)
            let pad = Rect::from_center_size(c, Vec2::new(12.2, 7.6));
            painter.rect_stroke(pad, Rounding::same(3.6), st);
            // D-pad left
            painter.line_segment([Pos2::new(c.x - 3.6, c.y), Pos2::new(c.x - 1.4, c.y)], thin);
            painter.line_segment([Pos2::new(c.x - 2.5, c.y - 1.1), Pos2::new(c.x - 2.5, c.y + 1.1)], thin);
            // Buttons right
            painter.circle_filled(Pos2::new(c.x + 2.2, c.y - 1.1), 0.9, col);
            painter.circle_filled(Pos2::new(c.x + 3.6, c.y + 1.0), 0.9, col);
        }
        MenuIcon::ChannelMedia => {
            // Crisp play triangle inside rounded frame
            let frame = Rect::from_center_size(c, Vec2::splat(11.0));
            painter.rect_stroke(frame, Rounding::same(2.6), thin);
            painter.add(Shape::convex_polygon(
                vec![
                    Pos2::new(c.x - 1.8, c.y - 2.8),
                    Pos2::new(c.x + 3.0, c.y),
                    Pos2::new(c.x - 1.8, c.y + 2.8),
                ],
                col,
                Stroke::NONE,
            ));
        }
        MenuIcon::ChannelAux => {
            // Smooth audio sine wave
            let pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let u = i as f32 / 12.0;
                    let x = c.x - 5.4 + u * 10.8;
                    let y = c.y - (u * TAU).sin() * 3.6;
                    Pos2::new(x, y)
                })
                .collect();
            painter.add(Shape::line(pts, st));
        }
    }
}

fn draw_speaker_body(painter: &egui::Painter, c: Pos2, col: Color32) {
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(c.x - 2.2, c.y), Vec2::new(2.6, 4.0)),
        Rounding::same(0.6),
        col,
    );
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(c.x - 1.0, c.y - 2.0),
            Pos2::new(c.x + 2.2, c.y - 4.5),
            Pos2::new(c.x + 2.2, c.y + 4.5),
            Pos2::new(c.x - 1.0, c.y + 2.0),
        ],
        col,
        Stroke::NONE,
    ));
}
