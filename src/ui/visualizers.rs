//! Five hardware-accelerated (`egui::Mesh` GPU vertex-colored) real-time studio audio visualizers
//! paired with per-frame VSync-locked exponential smoothing and Newtonian peak/ripple physics:
//!
//! 1. `StudioVu`        — Silky GPU vertical gradient rising VU meter + dual-pass luminous crest.
//! 2. `SpectrumBars`    — 32-band GPU gradient EQ + mirror reflection + Newtonian gravity peak caps.
//! 3. `OrbitalHalo`     — Dual-layer radial FFT halo + GPU radial aura mesh + momentum rotation.
//! 4. `LiquidAurora`    — 3-layer 64-segment GPU triangle-strip silk aurora waves + 3-pass crest bloom.
//! 5. `AcousticRipples` — True beat-spawned expanding shockwave rings + GPU-filled CRT oscilloscope.

use std::f32::consts::{PI, TAU};

use egui::epaint::{Mesh, Vertex};
use egui::{Color32, Pos2, Rect, Shape, Stroke, Vec2};

use crate::audio::{SpectrumFrame, SPECTRUM_BANDS, WAVEFORM_SAMPLES};
use crate::config::{ThemeMode, VisualizerStyle};

/// A single beat-spawned expanding acoustic ripple ring.
#[derive(Debug, Clone, Copy)]
struct RippleRing {
    age: f32,
    duration: f32,
    strength: f32,
    harmonic: bool,
}

/// Per-frame VSync-interpolated visualizer physics state (eliminates WASAPI cadence jitter
/// and provides a smooth Hybrid Standby / Fade Envelope so visualizers never blink in or out).
#[derive(Debug, Clone)]
pub struct VisualizerAnimState {
    pub bands: [f32; SPECTRUM_BANDS],
    pub peak_caps: [f32; SPECTRUM_BANDS],
    cap_vel: [f32; SPECTRUM_BANDS],
    cap_hold: [f32; SPECTRUM_BANDS],
    pub waveform: [f32; WAVEFORM_SAMPLES],
    pub bass: f32,
    pub mid: f32,
    pub treble: f32,
    pub beat_pulse: f32,
    pub orbital_angle: f32,
    pub wave_phase: f32,
    /// Smooth master visibility envelope (`0.0..=1.0`):
    /// - `1.0` during live audio + 1.6s silence grace hold
    /// - `~0.24` calm ambient standby on the active output card when silent
    /// - `0.0` smoothly faded out on inactive or silent mic cards
    pub presence: f32,
    /// Smoothly tracks whether this card is in active-output standby (`0.0..=1.0`).
    pub standby_blend: f32,
    /// Remaining silence grace hold in seconds before easing down from `1.0` to standby/off.
    silence_hold_remaining: f32,
    /// `true` while live audio energy, ripples, or presence transitions are actively animating.
    pub is_active_signal: bool,
    last_beat_counter: u64,
    ripples: Vec<RippleRing>,
}

impl Default for VisualizerAnimState {
    fn default() -> Self {
        Self {
            bands: [0.0; SPECTRUM_BANDS],
            peak_caps: [0.0; SPECTRUM_BANDS],
            cap_vel: [0.0; SPECTRUM_BANDS],
            cap_hold: [0.0; SPECTRUM_BANDS],
            waveform: [0.0; WAVEFORM_SAMPLES],
            bass: 0.0,
            mid: 0.0,
            treble: 0.0,
            beat_pulse: 0.0,
            orbital_angle: 0.0,
            wave_phase: 0.0,
            presence: 0.0,
            standby_blend: 0.0,
            silence_hold_remaining: 0.0,
            is_active_signal: false,
            last_beat_counter: 0,
            ripples: Vec::with_capacity(8),
        }
    }
}

const STANDBY_PRESENCE_FLOOR: f32 = 0.25;
const SILENCE_HOLD_SECS: f32 = 1.6;

impl VisualizerAnimState {
    /// Returns `true` whenever the visualizer has non-zero visibility and should be drawn.
    #[inline]
    pub fn is_visible(&self) -> bool {
        self.presence > 0.004
    }

    /// Advances all bands, Newtonian peak-hold caps, beat-spawned ripples, orbital momentum,
    /// and the Hybrid Standby / Smooth Fade Envelope by exact frame `dt`.
    ///
    /// - `is_active_output`: `true` for the currently active playback card (settles smoothly into
    ///   calm ambient standby instead of disappearing when silent); `false` for mic/inactive cards
    ///   (smoothly fades out to `0.0` after the 1.6s grace hold).
    pub fn step(&mut self, target: &SpectrumFrame, vu_level: f32, is_active_output: bool, dt: f32) {
        let dt = dt.clamp(0.001, 0.05);

        let attack = 1.0 - (-dt * 36.0).exp();
        let release = 1.0 - (-dt * 11.5).exp();
        let wf_alpha = 1.0 - (-dt * 28.0).exp();

        let mut any_energy = false;

        // 1. Per-band smooth interpolation + Newtonian gravity peak-hold caps
        for i in 0..SPECTRUM_BANDS {
            let t_val = target.bands[i].clamp(0.0, 1.0);
            let prev = self.bands[i];
            let a = if t_val > prev { attack } else { release };
            let next = prev + (t_val - prev) * a;
            self.bands[i] = if next < 0.003 { 0.0 } else { next };

            if self.bands[i] >= self.peak_caps[i] {
                self.peak_caps[i] = self.bands[i];
                self.cap_vel[i] = 0.0;
                self.cap_hold[i] = 0.14;
            } else if self.cap_hold[i] > 0.0 {
                self.cap_hold[i] = (self.cap_hold[i] - dt).max(0.0);
            } else {
                self.cap_vel[i] = (self.cap_vel[i] + 2.8 * dt).min(2.4);
                self.peak_caps[i] = (self.peak_caps[i] - self.cap_vel[i] * dt).max(self.bands[i]);
            }

            if self.bands[i] > 0.006 || self.peak_caps[i] > 0.01 {
                any_energy = true;
            }
        }

        // 2. Smooth oscilloscope waveform
        for i in 0..WAVEFORM_SAMPLES {
            let tw = target.waveform[i].clamp(-1.0, 1.0);
            self.waveform[i] += (tw - self.waveform[i]) * wf_alpha;
            if self.waveform[i].abs() < 0.002 && !target.is_live {
                self.waveform[i] = 0.0;
            }
        }

        // 3. Macro band energies + beat pulse
        let smooth_macro = |curr: &mut f32, tgt: f32| {
            let a = if tgt > *curr { attack } else { release };
            *curr += (tgt - *curr) * a;
            if *curr < 0.003 {
                *curr = 0.0;
            }
        };
        smooth_macro(&mut self.bass, target.bass);
        smooth_macro(&mut self.mid, target.mid);
        smooth_macro(&mut self.treble, target.treble);

        if target.beat_pulse > self.beat_pulse {
            self.beat_pulse += (target.beat_pulse - self.beat_pulse) * (1.0 - (-dt * 45.0).exp());
        } else {
            self.beat_pulse *= (-dt * 7.5).exp();
            if self.beat_pulse < 0.008 {
                self.beat_pulse = 0.0;
            }
        }

        // 4. Spawn real expanding shockwave ripples on every beat onset
        if target.beat_counter != self.last_beat_counter && target.beat_counter > 0 {
            self.last_beat_counter = target.beat_counter;
            let strength = (0.55 + 0.45 * target.bass.max(target.beat_pulse)).clamp(0.45, 1.0);
            self.ripples.push(RippleRing {
                age: 0.0,
                duration: 0.95,
                strength,
                harmonic: false,
            });
            if strength > 0.65 {
                self.ripples.push(RippleRing {
                    age: -0.09,
                    duration: 0.85,
                    strength: strength * 0.6,
                    harmonic: true,
                });
            }
            if self.ripples.len() > 10 {
                let excess = self.ripples.len() - 10;
                self.ripples.drain(0..excess);
            }
        }

        for r in &mut self.ripples {
            r.age += dt;
        }
        self.ripples.retain(|r| r.age < r.duration);
        if !self.ripples.is_empty() {
            any_energy = true;
        }

        // 5. Hybrid Standby + Smooth Fade Envelope with 1.6s silence grace hold
        let has_live_audio = target.is_live || vu_level > 0.012 || any_energy;
        if has_live_audio {
            self.silence_hold_remaining = SILENCE_HOLD_SECS;
        } else {
            self.silence_hold_remaining = (self.silence_hold_remaining - dt).max(0.0);
        }

        let target_standby = if is_active_output { 1.0 } else { 0.0 };
        self.standby_blend += (target_standby - self.standby_blend) * (1.0 - (-dt * 4.5).exp());
        if self.standby_blend < 0.003 {
            self.standby_blend = 0.0;
        }

        let target_presence = if has_live_audio || self.silence_hold_remaining > 0.0 {
            1.0
        } else {
            STANDBY_PRESENCE_FLOOR * self.standby_blend
        };

        let presence_rate = if target_presence > self.presence {
            12.0 // smooth ~180 ms fade-in
        } else {
            2.3 // silky ~800 ms fade-out / settle to standby
        };
        self.presence += (target_presence - self.presence) * (1.0 - (-dt * presence_rate).exp());
        if self.presence < 0.004 && target_presence < 0.004 {
            self.presence = 0.0;
        }

        // 6. Continuous orbital angular velocity + aurora phase momentum
        let spin_speed = 0.14 + self.bass * 0.68 + self.beat_pulse * 0.45;
        self.orbital_angle = (self.orbital_angle + spin_speed * dt) % TAU;
        let flow_speed = 0.55 + self.mid * 1.55 + self.treble * 0.85;
        self.wave_phase += flow_speed * dt;

        let is_transitioning = (self.presence - target_presence).abs() > 0.008;
        self.is_active_signal = has_live_audio || is_transitioning;
    }
}

/// Dispatches to the selected hardware-accelerated audio visualizer, clipped cleanly inside `draw_rect`.
#[allow(clippy::too_many_arguments)]
pub fn draw_visualizer_background(
    painter: &egui::Painter,
    draw_rect: Rect,
    corner_radius: f32,
    style: VisualizerStyle,
    vu_level: f32,
    anim: &VisualizerAnimState,
    accent_rgb: [u8; 3],
    is_active: bool,
    theme_mode: ThemeMode,
    is_compact_strip: bool,
) {
    let inner = draw_rect.shrink(1.2);
    if inner.width() <= 8.0 || inner.height() <= 8.0 {
        return;
    }

    // Harmonious studio color triad derived from the button's custom accent color
    let primary_rgb = if is_active {
        [
            ((accent_rgb[0] as u16 * 3 + 34) / 4) as u8,
            ((accent_rgb[1] as u16 * 3 + 197) / 4) as u8,
            ((accent_rgb[2] as u16 * 3 + 94) / 4) as u8,
        ]
    } else {
        accent_rgb
    };
    let secondary_rgb = [
        ((accent_rgb[0] as u16 + 56) / 2) as u8,
        ((accent_rgb[1] as u16 + 218) / 2) as u8,
        ((accent_rgb[2] as u16 + 245) / 2) as u8,
    ];
    let hot_rgb = [
        ((secondary_rgb[0] as u16 + 245) / 2) as u8,
        ((secondary_rgb[1] as u16 + 252) / 2) as u8,
        ((secondary_rgb[2] as u16 + 255) / 2) as u8,
    ];

    let presence = anim.presence.clamp(0.0, 1.0);
    if presence <= 0.004 && vu_level <= 0.004 {
        return;
    }

    match style {
        VisualizerStyle::StudioVu => {
            draw_studio_vu_mesh(
                painter,
                inner,
                corner_radius,
                vu_level,
                anim,
                presence,
                primary_rgb,
                hot_rgb,
                theme_mode,
            );
        }
        VisualizerStyle::SpectrumBars => {
            draw_fft_spectrum_mesh(
                painter,
                inner,
                corner_radius,
                anim,
                presence,
                primary_rgb,
                secondary_rgb,
                hot_rgb,
                theme_mode,
                is_compact_strip,
            );
        }
        VisualizerStyle::OrbitalHalo => {
            draw_orbital_halo_mesh(
                painter,
                inner,
                anim,
                presence,
                primary_rgb,
                secondary_rgb,
                hot_rgb,
                theme_mode,
                is_compact_strip,
            );
        }
        VisualizerStyle::LiquidAurora => {
            draw_liquid_aurora_mesh(
                painter,
                inner,
                anim,
                presence,
                accent_rgb,
                primary_rgb,
                secondary_rgb,
                theme_mode,
            );
        }
        VisualizerStyle::AcousticRipples => {
            draw_acoustic_ripples_and_scope_mesh(
                painter,
                inner,
                anim,
                presence,
                accent_rgb,
                primary_rgb,
                secondary_rgb,
                hot_rgb,
                theme_mode,
                is_compact_strip,
            );
        }
    }
}

#[inline]
fn scale_alpha(a: f32, presence: f32) -> u8 {
    (a * presence).round().clamp(0.0, 255.0) as u8
}

/// 1. Classic Studio VU — smooth GPU vertical gradient Mesh + dual-pass luminous crest.
///    In standby on the active output card, rests as a gentle breathing low horizon glow.
#[allow(clippy::too_many_arguments)]
fn draw_studio_vu_mesh(
    painter: &egui::Painter,
    inner: Rect,
    corner_radius: f32,
    vu_level: f32,
    anim: &VisualizerAnimState,
    presence: f32,
    rgb: [u8; 3],
    hot_rgb: [u8; 3],
    theme_mode: ThemeMode,
) {
    let p = presence.max(vu_level.clamp(0.0, 1.0));
    if p <= 0.004 {
        return;
    }
    let clipped = painter.with_clip_rect(inner);
    let breathe = 0.86 + 0.14 * (anim.wave_phase * 0.7).sin();
    let standby_floor = 0.075 * anim.standby_blend * breathe;
    let effective_vu = vu_level.max(standby_floor).clamp(0.0, 1.0);

    let max_h = inner.height() * 0.88;
    let fill_h = (max_h * effective_vu).clamp(2.0, max_h);
    let top_y = inner.bottom() - fill_h;

    let top_a = scale_alpha(
        match theme_mode {
            ThemeMode::Dark => (32.0 + 48.0 * effective_vu).clamp(22.0, 82.0),
            ThemeMode::Light => (38.0 + 52.0 * effective_vu).clamp(26.0, 92.0),
        },
        p,
    );
    let bot_a = ((top_a as f32) * 0.14) as u8;

    let mut mesh = Mesh::default();
    add_vertical_gradient_quad(
        &mut mesh,
        Rect::from_min_max(Pos2::new(inner.left(), top_y), inner.max),
        Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], top_a),
        Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], bot_a),
    );
    clipped.add(Shape::mesh(mesh));

    // Dual-pass illuminated studio crest horizon
    let inset = if top_y > inner.bottom() - corner_radius {
        (corner_radius * 0.52).max(3.0)
    } else {
        2.5
    };
    if inner.width() > inset * 2.5 {
        let p0 = Pos2::new(inner.left() + inset, top_y);
        let p1 = Pos2::new(inner.right() - inset, top_y);
        let core_a = scale_alpha((72.0 + 100.0 * effective_vu).clamp(55.0, 178.0), p);
        clipped.line_segment(
            [p0, p1],
            Stroke::new(4.2, Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], (core_a as f32 * 0.25) as u8)),
        );
        clipped.line_segment(
            [p0, p1],
            Stroke::new(1.25, Color32::from_rgba_unmultiplied(hot_rgb[0], hot_rgb[1], hot_rgb[2], core_a)),
        );
    }
}

/// 2. 32-Band GPU Gradient Studio FFT Spectrum Bars + Glossy Reflection + Newtonian Peak-Hold Caps.
#[allow(clippy::too_many_arguments)]
fn draw_fft_spectrum_mesh(
    painter: &egui::Painter,
    inner: Rect,
    corner_radius: f32,
    anim: &VisualizerAnimState,
    presence: f32,
    primary_rgb: [u8; 3],
    secondary_rgb: [u8; 3],
    hot_rgb: [u8; 3],
    theme_mode: ThemeMode,
    is_compact_strip: bool,
) {
    let clipped = painter.with_clip_rect(inner);
    let pad_x = (corner_radius * 0.42).clamp(4.0, 9.0);
    let usable_w = (inner.width() - pad_x * 2.0).max(16.0);

    let bar_count = if usable_w < 84.0 {
        16usize
    } else if usable_w < 125.0 {
        22usize
    } else {
        SPECTRUM_BANDS
    };

    let gap = (usable_w / (bar_count as f32) * 0.24).clamp(1.0, 2.4);
    let bar_w = ((usable_w - gap * (bar_count.saturating_sub(1) as f32)) / (bar_count as f32))
        .max(1.8);

    let reflect_h = if is_compact_strip {
        0.0
    } else {
        (inner.height() * 0.13).clamp(6.0, 14.0)
    };
    let baseline_y = inner.bottom() - reflect_h - 2.0;
    let max_bar_h = (baseline_y - inner.top() - 5.0).max(12.0) * 0.90;

    let mut mesh = Mesh::default();

    // Soft ambient sub-bass horizon glow (smoothly scaled by presence)
    let glow_a = scale_alpha((16.0 + 30.0 * anim.bass).clamp(12.0, 48.0), presence);
    add_vertical_gradient_quad(
        &mut mesh,
        Rect::from_min_max(
            Pos2::new(inner.left(), baseline_y - inner.height() * 0.30),
            Pos2::new(inner.right(), baseline_y),
        ),
        Color32::from_rgba_unmultiplied(primary_rgb[0], primary_rgb[1], primary_rgb[2], 0),
        Color32::from_rgba_unmultiplied(primary_rgb[0], primary_rgb[1], primary_rgb[2], glow_a),
    );

    for i in 0..bar_count {
        let src_f = (i as f32) * ((SPECTRUM_BANDS - 1) as f32) / ((bar_count - 1).max(1) as f32);
        let idx0 = (src_f.floor() as usize).min(SPECTRUM_BANDS - 1);
        let idx1 = (idx0 + 1).min(SPECTRUM_BANDS - 1);
        let frac = src_f - (idx0 as f32);

        let raw_val = (anim.bands[idx0] * (1.0 - frac) + anim.bands[idx1] * frac).clamp(0.0, 1.0);
        // Whisper-quiet breathing floor along the baseline in standby (zero snap-off!)
        let standby_tick = 0.022
            * anim.standby_blend
            * (0.65 + 0.35 * (anim.wave_phase * 0.8 + (i as f32) * 0.45).sin());
        let val = raw_val.max(standby_tick);
        let cap = (anim.peak_caps[idx0] * (1.0 - frac) + anim.peak_caps[idx1] * frac).clamp(raw_val, 1.0);

        let x0 = inner.left() + pad_x + (i as f32) * (bar_w + gap);
        let x1 = x0 + bar_w;

        let t_col = i as f32 / (bar_count.saturating_sub(1).max(1) as f32);
        let r = lerp_u8(primary_rgb[0], secondary_rgb[0], t_col);
        let g = lerp_u8(primary_rgb[1], secondary_rgb[1], t_col);
        let b = lerp_u8(primary_rgb[2], secondary_rgb[2], t_col);

        if val > 0.002 {
            let h = (max_bar_h * val).max(1.2);
            let y0 = baseline_y - h;
            let bar_fade = (val / 0.025).clamp(0.0, 1.0);
            let top_a = scale_alpha(
                match theme_mode {
                    ThemeMode::Dark => (54.0 + 115.0 * val).clamp(44.0, 175.0),
                    ThemeMode::Light => (62.0 + 118.0 * val).clamp(50.0, 185.0),
                } * bar_fade,
                presence,
            );
            let bot_a = ((top_a as f32) * 0.18) as u8;

            let tip_r = lerp_u8(r, hot_rgb[0], (val * 0.72).clamp(0.0, 0.75));
            let tip_g = lerp_u8(g, hot_rgb[1], (val * 0.72).clamp(0.0, 0.75));
            let tip_b = lerp_u8(b, hot_rgb[2], (val * 0.72).clamp(0.0, 0.75));

            let mid_y = y0 + h * 0.32;
            add_vertical_gradient_quad(
                &mut mesh,
                Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, mid_y)),
                Color32::from_rgba_unmultiplied(tip_r, tip_g, tip_b, top_a),
                Color32::from_rgba_unmultiplied(r, g, b, ((top_a as f32) * 0.78) as u8),
            );
            add_vertical_gradient_quad(
                &mut mesh,
                Rect::from_min_max(Pos2::new(x0, mid_y), Pos2::new(x1, baseline_y)),
                Color32::from_rgba_unmultiplied(r, g, b, ((top_a as f32) * 0.78) as u8),
                Color32::from_rgba_unmultiplied(r, g, b, bot_a),
            );

            if reflect_h > 2.0 {
                let ref_len = (h * 0.26).min(reflect_h);
                add_vertical_gradient_quad(
                    &mut mesh,
                    Rect::from_min_max(
                        Pos2::new(x0, baseline_y + 1.0),
                        Pos2::new(x1, baseline_y + 1.0 + ref_len),
                    ),
                    Color32::from_rgba_unmultiplied(r, g, b, ((top_a as f32) * 0.24) as u8),
                    Color32::from_rgba_unmultiplied(r, g, b, 0),
                );
            }
        }

        // Smoothly fading Newtonian peak-hold cap
        if cap > 0.008 {
            let cap_fade = ((cap - 0.008) / 0.04).clamp(0.0, 1.0);
            let cap_y = (baseline_y - max_bar_h * cap - 2.0).max(inner.top() + 3.0);
            let cap_a = scale_alpha((110.0 + 130.0 * cap).clamp(95.0, 240.0) * cap_fade, presence);
            add_vertical_gradient_quad(
                &mut mesh,
                Rect::from_min_size(Pos2::new(x0, cap_y), Vec2::new(bar_w, 1.85)),
                Color32::from_rgba_unmultiplied(hot_rgb[0], hot_rgb[1], hot_rgb[2], cap_a),
                Color32::from_rgba_unmultiplied(r, g, b, ((cap_a as f32) * 0.85) as u8),
            );
        }
    }

    if !mesh.indices.is_empty() {
        clipped.add(Shape::mesh(mesh));
    }

    // Delicate luminous baseline hairline (always smooth, scaled by presence)
    if reflect_h > 2.0 {
        clipped.line_segment(
            [
                Pos2::new(inner.left() + pad_x, baseline_y + 0.5),
                Pos2::new(inner.right() - pad_x, baseline_y + 0.5),
            ],
            Stroke::new(
                0.85,
                Color32::from_rgba_unmultiplied(
                    primary_rgb[0],
                    primary_rgb[1],
                    primary_rgb[2],
                    scale_alpha(64.0, presence),
                ),
            ),
        );
    }
}

/// 3. Orbital Radial FFT Spectrum Halo — GPU radial aura fan + continuous frequency ribbon ring
///    + 48 dual-direction luminous rays + calm breathing standby ring.
#[allow(clippy::too_many_arguments)]
fn draw_orbital_halo_mesh(
    painter: &egui::Painter,
    inner: Rect,
    anim: &VisualizerAnimState,
    presence: f32,
    primary_rgb: [u8; 3],
    secondary_rgb: [u8; 3],
    hot_rgb: [u8; 3],
    theme_mode: ThemeMode,
    is_compact_strip: bool,
) {
    let clipped = painter.with_clip_rect(inner);
    let min_dim = inner.width().min(inner.height());

    let center = if is_compact_strip {
        Pos2::new(inner.left() + inner.height() * 0.65, inner.center().y)
    } else {
        Pos2::new(inner.center().x, inner.center().y - inner.height() * 0.04)
    };

    let breathe = (anim.wave_phase * 0.7).sin() * 0.008 * anim.standby_blend;
    let base_r = min_dim * (if is_compact_strip { 0.23 } else { 0.235 } + breathe)
        + anim.bass * (min_dim * 0.048)
        + anim.beat_pulse * (min_dim * 0.022);
    let max_ray = min_dim * if is_compact_strip { 0.24 } else { 0.235 };

    // A. Hardware-accelerated GPU radial fan aura mesh (scaled smoothly by presence)
    let mut aura_mesh = Mesh::default();
    let fan_segs = 48usize;
    let aura_r = base_r + max_ray * (0.55 + 0.45 * anim.bass);
    let core_a = scale_alpha(
        match theme_mode {
            ThemeMode::Dark => (22.0 + 42.0 * (anim.bass * 0.65 + anim.beat_pulse * 0.35)).clamp(16.0, 64.0),
            ThemeMode::Light => (26.0 + 44.0 * (anim.bass * 0.65 + anim.beat_pulse * 0.35)).clamp(18.0, 70.0),
        },
        presence,
    );
    let center_v = aura_mesh.vertices.len() as u32;
    aura_mesh.vertices.push(Vertex {
        pos: center,
        uv: Pos2::ZERO,
        color: Color32::from_rgba_unmultiplied(primary_rgb[0], primary_rgb[1], primary_rgb[2], core_a),
    });
    for i in 0..=fan_segs {
        let ang = (i as f32 / fan_segs as f32) * TAU;
        let p = center + Vec2::new(ang.cos(), ang.sin()) * aura_r;
        aura_mesh.vertices.push(Vertex {
            pos: p,
            uv: Pos2::ZERO,
            color: Color32::from_rgba_unmultiplied(secondary_rgb[0], secondary_rgb[1], secondary_rgb[2], 0),
        });
        if i > 0 {
            aura_mesh.indices.push(center_v);
            aura_mesh.indices.push(center_v + i as u32);
            aura_mesh.indices.push(center_v + i as u32 + 1);
        }
    }
    if !aura_mesh.indices.is_empty() {
        clipped.add(Shape::mesh(aura_mesh));
    }

    // B. 48-point symmetrical radial FFT spectrum with GPU ribbon ring + crisp rays + sparks
    let ray_count = 48usize;
    let half = ray_count / 2;
    let rot = anim.orbital_angle;

    let mut ribbon_mesh = Mesh::default();
    let mut outer_pts = Vec::with_capacity(ray_count + 1);

    for i in 0..=ray_count {
        let idx = i % ray_count;
        let mirrored = if idx < half { idx } else { ray_count - 1 - idx };
        let band_f = (mirrored as f32) * ((SPECTRUM_BANDS - 1) as f32) / ((half - 1).max(1) as f32);
        let b0 = (band_f.floor() as usize).min(SPECTRUM_BANDS - 1);
        let b1 = (b0 + 1).min(SPECTRUM_BANDS - 1);
        let frac = band_f - (b0 as f32);
        let val = (anim.bands[b0] * (1.0 - frac) + anim.bands[b1] * frac).clamp(0.0, 1.0);

        let ang = (idx as f32 / ray_count as f32) * TAU - std::f32::consts::FRAC_PI_2 + rot;
        let dir = Vec2::new(ang.cos(), ang.sin());
        let ray_len = max_ray * val.powf(0.86);

        let p_in = center + dir * base_r;
        let p_out = center + dir * (base_r + 1.2 + ray_len);
        outer_pts.push(p_out);

        let t_col = mirrored as f32 / (half as f32);
        let r = lerp_u8(primary_rgb[0], secondary_rgb[0], t_col);
        let g = lerp_u8(primary_rgb[1], secondary_rgb[1], t_col);
        let b = lerp_u8(primary_rgb[2], secondary_rgb[2], t_col);

        let outer_a = scale_alpha((22.0 + 78.0 * val).clamp(14.0, 105.0), presence);
        let inner_a = scale_alpha(14.0, presence);
        let base_v = ribbon_mesh.vertices.len() as u32;
        ribbon_mesh.vertices.push(Vertex {
            pos: p_in,
            uv: Pos2::ZERO,
            color: Color32::from_rgba_unmultiplied(r, g, b, inner_a),
        });
        ribbon_mesh.vertices.push(Vertex {
            pos: p_out,
            uv: Pos2::ZERO,
            color: Color32::from_rgba_unmultiplied(r, g, b, outer_a),
        });
        if i > 0 {
            let prev = base_v - 2;
            ribbon_mesh.indices.extend_from_slice(&[
                prev,
                prev + 1,
                base_v + 1,
                prev,
                base_v + 1,
                base_v,
            ]);
        }
    }
    if !ribbon_mesh.indices.is_empty() {
        clipped.add(Shape::mesh(ribbon_mesh));
    }

    // Luminous continuous outer halo contour (smoothly scales down into standby ring)
    clipped.add(Shape::line(
        outer_pts,
        Stroke::new(
            1.2,
            Color32::from_rgba_unmultiplied(
                hot_rgb[0],
                hot_rgb[1],
                hot_rgb[2],
                scale_alpha((75.0 + 110.0 * (anim.bass * 0.5 + anim.mid * 0.5)).clamp(60.0, 190.0), presence),
            ),
        ),
    ));

    // Crisp individual frequency rays (smooth fade-in by amplitude, zero pop-in cutoff)
    let stroke_w = (min_dim * 0.016).clamp(1.2, 2.6);
    for i in 0..ray_count {
        let mirrored = if i < half { i } else { ray_count - 1 - i };
        let band_f = (mirrored as f32) * ((SPECTRUM_BANDS - 1) as f32) / ((half - 1).max(1) as f32);
        let b0 = (band_f.floor() as usize).min(SPECTRUM_BANDS - 1);
        let b1 = (b0 + 1).min(SPECTRUM_BANDS - 1);
        let frac = band_f - (b0 as f32);
        let val = (anim.bands[b0] * (1.0 - frac) + anim.bands[b1] * frac).clamp(0.0, 1.0);
        if val <= 0.005 {
            continue;
        }

        let ray_fade = (val / 0.08).clamp(0.0, 1.0);
        let ang = (i as f32 / ray_count as f32) * TAU - std::f32::consts::FRAC_PI_2 + rot;
        let dir = Vec2::new(ang.cos(), ang.sin());
        let ray_len = (max_ray * val.powf(0.86)).max(1.2);
        let p_out = center + dir * (base_r + 1.5 + ray_len);
        let p_echo = center + dir * (base_r - (ray_len * 0.24).min(base_r * 0.35));

        let t_col = mirrored as f32 / (half as f32);
        let r = lerp_u8(primary_rgb[0], secondary_rgb[0], t_col);
        let g = lerp_u8(primary_rgb[1], secondary_rgb[1], t_col);
        let b = lerp_u8(primary_rgb[2], secondary_rgb[2], t_col);
        let a = scale_alpha((68.0 + 145.0 * val).clamp(55.0, 215.0) * ray_fade, presence);

        clipped.line_segment([p_echo, p_out], Stroke::new(stroke_w, Color32::from_rgba_unmultiplied(r, g, b, a)));

        if val > 0.45 {
            let spark_fade = ((val - 0.45) / 0.15).clamp(0.0, 1.0);
            let spark = center + dir * (base_r + 4.5 + ray_len);
            clipped.circle_filled(
                spark,
                (stroke_w * 0.52).clamp(0.95, 1.6),
                Color32::from_rgba_unmultiplied(
                    hot_rgb[0],
                    hot_rgb[1],
                    hot_rgb[2],
                    ((a as f32) * spark_fade) as u8,
                ),
            );
        }
    }

    // Crisp inner orbital ring (calm glowing ring in standby!)
    clipped.circle_stroke(
        center,
        base_r,
        Stroke::new(
            1.1,
            Color32::from_rgba_unmultiplied(
                hot_rgb[0],
                hot_rgb[1],
                hot_rgb[2],
                scale_alpha((62.0 + 95.0 * anim.bass).clamp(52.0, 160.0), presence),
            ),
        ),
    );
}

/// 4. Liquid Aurora — 3 layered 64-segment GPU triangle-strip silk waves driven independently
///    by live Sub-Bass, Mids, and Treble, settling into a calm low aurora tide in standby!
#[allow(clippy::too_many_arguments)]
fn draw_liquid_aurora_mesh(
    painter: &egui::Painter,
    inner: Rect,
    anim: &VisualizerAnimState,
    presence: f32,
    accent_rgb: [u8; 3],
    primary_rgb: [u8; 3],
    secondary_rgb: [u8; 3],
    theme_mode: ThemeMode,
) {
    let clipped = painter.with_clip_rect(inner);
    let p = anim.wave_phase;
    let segs = 64usize;

    let layers: [([u8; 3], [u8; 3], f32, f32, f32, f32, f32); 3] = [
        (
            accent_rgb,
            primary_rgb,
            (anim.bass * 1.18 + anim.beat_pulse * 0.18).clamp(0.0, 1.0),
            0.13,
            1.35,
            0.78,
            0.0,
        ),
        (
            primary_rgb,
            secondary_rgb,
            (anim.mid * 1.16).clamp(0.0, 1.0),
            0.09,
            2.15,
            -1.12,
            2.05,
        ),
        (
            secondary_rgb,
            [
                ((accent_rgb[0] as u16 + 185) / 2) as u8,
                ((accent_rgb[1] as u16 + 245) / 2) as u8,
                ((accent_rgb[2] as u16 + 255) / 2) as u8,
            ],
            (anim.treble * 1.25).clamp(0.0, 1.0),
            0.06,
            3.35,
            1.58,
            4.15,
        ),
    ];

    for (layer_idx, (c_left, c_right, raw_energy, base_h, freq, speed, ph)) in layers.iter().enumerate() {
        // Never pop layers in/out: smoothly scale down to a whisper-low standby tide
        let energy = raw_energy.max(0.05 * anim.standby_blend);
        let mut mesh = Mesh::default();
        let mut crest_pts = Vec::with_capacity(segs + 1);
        let top_a = scale_alpha(
            match theme_mode {
                ThemeMode::Dark => (32.0 + 74.0 * energy).clamp(24.0, 112.0),
                ThemeMode::Light => (38.0 + 78.0 * energy).clamp(28.0, 122.0),
            },
            presence,
        );

        for i in 0..=segs {
            let u = i as f32 / (segs as f32);
            let x = inner.left() + u * inner.width();
            let env = (0.30 + 0.70 * (u * PI).sin().max(0.0).powf(0.75)).clamp(0.30, 1.0);
            let w1 = (u * TAU * freq + p * speed + ph).sin();
            let w2 = (u * TAU * (freq * 1.62) - p * (speed * 0.72) + ph * 1.3).cos() * 0.45;
            let w3 = (u * TAU * (freq * 2.45) + p * (speed * 1.35)).sin() * 0.18;

            let amp = inner.height() * (0.04 + 0.30 * energy) * env;
            let h = inner.height() * (base_h + 0.38 * energy) + amp * (0.5 + 0.36 * (w1 + w2 + w3));
            let y = (inner.bottom() - h).clamp(inner.top() + 4.0, inner.bottom() - 2.0);
            crest_pts.push(Pos2::new(x, y));

            let r = lerp_u8(c_left[0], c_right[0], u);
            let g = lerp_u8(c_left[1], c_right[1], u);
            let b = lerp_u8(c_left[2], c_right[2], u);

            let base_v = mesh.vertices.len() as u32;
            mesh.vertices.push(Vertex {
                pos: Pos2::new(x, y),
                uv: Pos2::ZERO,
                color: Color32::from_rgba_unmultiplied(r, g, b, top_a),
            });
            mesh.vertices.push(Vertex {
                pos: Pos2::new(x, inner.bottom()),
                uv: Pos2::ZERO,
                color: Color32::from_rgba_unmultiplied(r, g, b, 0),
            });

            if i > 0 {
                let prev = base_v - 2;
                mesh.indices.extend_from_slice(&[
                    prev,
                    prev + 1,
                    base_v + 1,
                    prev,
                    base_v + 1,
                    base_v,
                ]);
            }
        }

        if !mesh.indices.is_empty() {
            clipped.add(Shape::mesh(mesh));
        }

        let mid_r = lerp_u8(c_left[0], c_right[0], 0.5);
        let mid_g = lerp_u8(c_left[1], c_right[1], 0.5);
        let mid_b = lerp_u8(c_left[2], c_right[2], 0.5);
        let core_a = scale_alpha((76.0 + 135.0 * energy).clamp(64.0, 215.0), presence);

        clipped.add(Shape::line(
            crest_pts.clone(),
            Stroke::new(6.5, Color32::from_rgba_unmultiplied(mid_r, mid_g, mid_b, (core_a as f32 * 0.14) as u8)),
        ));
        clipped.add(Shape::line(
            crest_pts.clone(),
            Stroke::new(2.8, Color32::from_rgba_unmultiplied(mid_r, mid_g, mid_b, (core_a as f32 * 0.36) as u8)),
        ));
        let core_w = if layer_idx == 2 { 1.35 } else { 1.1 };
        clipped.add(Shape::line(
            crest_pts,
            Stroke::new(
                core_w,
                Color32::from_rgba_unmultiplied(
                    mid_r.saturating_add(55),
                    mid_g.saturating_add(55),
                    mid_b.saturating_add(55),
                    core_a,
                ),
            ),
        ));
    }
}

/// 5. Beat-Spawned Expanding Acoustic Shockwave Rings + GPU-Filled Phosphor CRT Oscilloscope.
///    In standby on the active output card, rests as a calm flat phosphor horizon trace (zero blink!).
#[allow(clippy::too_many_arguments)]
fn draw_acoustic_ripples_and_scope_mesh(
    painter: &egui::Painter,
    inner: Rect,
    anim: &VisualizerAnimState,
    presence: f32,
    accent_rgb: [u8; 3],
    primary_rgb: [u8; 3],
    secondary_rgb: [u8; 3],
    hot_rgb: [u8; 3],
    theme_mode: ThemeMode,
    is_compact_strip: bool,
) {
    let clipped = painter.with_clip_rect(inner);
    let min_dim = inner.width().min(inner.height());
    let center = if is_compact_strip {
        Pos2::new(inner.left() + inner.height() * 0.65, inner.center().y)
    } else {
        Pos2::new(inner.center().x, inner.center().y - inner.height() * 0.05)
    };

    // Part A: True beat-spawned expanding shockwave rings + soft central bass bloom
    if anim.beat_pulse > 0.02 || !anim.ripples.is_empty() {
        let bloom_a = scale_alpha((14.0 + 44.0 * anim.beat_pulse).clamp(0.0, 62.0), presence);
        if bloom_a > 2 {
            clipped.circle_filled(
                center,
                min_dim * (0.18 + 0.10 * anim.beat_pulse),
                Color32::from_rgba_unmultiplied(accent_rgb[0], accent_rgb[1], accent_rgb[2], bloom_a),
            );
        }

        let max_r = inner.width().max(inner.height()) * 0.64;
        let min_r = min_dim * 0.13;

        for r in &anim.ripples {
            if r.age < 0.0 {
                continue;
            }
            let p = (r.age / r.duration).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - p).powi(2);
            let radius = min_r + (max_r - min_r) * eased;
            let fade = (1.0 - p).powf(1.55);
            let rgb = if r.harmonic { secondary_rgb } else { primary_rgb };
            let core_a = scale_alpha(
                match theme_mode {
                    ThemeMode::Dark => (175.0 * fade * r.strength).clamp(0.0, 195.0),
                    ThemeMode::Light => (190.0 * fade * r.strength).clamp(0.0, 210.0),
                },
                presence,
            );
            if core_a > 2 {
                let sw = (0.9 + 1.8 * fade * r.strength).clamp(0.9, 2.8);
                clipped.circle_stroke(
                    center,
                    radius,
                    Stroke::new(
                        sw * 2.8,
                        Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], (core_a as f32 * 0.22) as u8),
                    ),
                );
                clipped.circle_stroke(
                    center,
                    radius,
                    Stroke::new(
                        sw,
                        Color32::from_rgba_unmultiplied(
                            rgb[0].saturating_add(36),
                            rgb[1].saturating_add(36),
                            rgb[2].saturating_add(36),
                            core_a,
                        ),
                    ),
                );
            }
        }
    }

    // Part B: GPU-Filled Phosphor CRT Oscilloscope (always smoothly visible via `presence`, never blinks!)
    let scope_y = if is_compact_strip {
        inner.center().y
    } else {
        inner.bottom() - inner.height() * 0.22
    };
    let scope_amp = inner.height() * if is_compact_strip { 0.36 } else { 0.18 };
    let pad_x = 4.0;
    let span_w = (inner.width() - pad_x * 2.0).max(12.0);

    let mut scope_pts = Vec::with_capacity(WAVEFORM_SAMPLES);
    let mut max_abs = 0.0f32;
    let mut fill_mesh = Mesh::default();

    for i in 0..WAVEFORM_SAMPLES {
        let u = i as f32 / ((WAVEFORM_SAMPLES - 1) as f32);
        let env = (u * PI).sin().max(0.0).powf(0.55);
        let s = anim.waveform[i] * env;
        max_abs = max_abs.max(s.abs());
        let x = inner.left() + pad_x + u * span_w;
        let y = (scope_y - s * scope_amp).clamp(inner.top() + 3.0, inner.bottom() - 3.0);
        scope_pts.push(Pos2::new(x, y));

        let r = lerp_u8(primary_rgb[0], secondary_rgb[0], u);
        let g = lerp_u8(primary_rgb[1], secondary_rgb[1], u);
        let b = lerp_u8(primary_rgb[2], secondary_rgb[2], u);
        let fill_a = scale_alpha((24.0 + 50.0 * s.abs()).clamp(12.0, 72.0), presence);

        let base_v = fill_mesh.vertices.len() as u32;
        fill_mesh.vertices.push(Vertex {
            pos: Pos2::new(x, y),
            uv: Pos2::ZERO,
            color: Color32::from_rgba_unmultiplied(r, g, b, fill_a),
        });
        fill_mesh.vertices.push(Vertex {
            pos: Pos2::new(x, scope_y),
            uv: Pos2::ZERO,
            color: Color32::from_rgba_unmultiplied(r, g, b, 0),
        });
        if i > 0 {
            let prev = base_v - 2;
            fill_mesh.indices.extend_from_slice(&[
                prev,
                prev + 1,
                base_v + 1,
                prev,
                base_v + 1,
                base_v,
            ]);
        }
    }

    // Subtle CRT zero-crossing baseline
    clipped.line_segment(
        [
            Pos2::new(inner.left() + pad_x, scope_y),
            Pos2::new(inner.right() - pad_x, scope_y),
        ],
        Stroke::new(
            0.7,
            Color32::from_rgba_unmultiplied(
                secondary_rgb[0],
                secondary_rgb[1],
                secondary_rgb[2],
                scale_alpha(38.0, presence),
            ),
        ),
    );

    if max_abs > 0.004 && !fill_mesh.indices.is_empty() {
        clipped.add(Shape::mesh(fill_mesh));
    }

    // Calm flat phosphor trace in standby, blooming into vibrant CRT trace on live audio!
    let core_a = scale_alpha((95.0 + 145.0 * max_abs.min(1.0)).clamp(85.0, 240.0), presence);
    clipped.add(Shape::line(
        scope_pts.clone(),
        Stroke::new(
            6.8,
            Color32::from_rgba_unmultiplied(
                secondary_rgb[0],
                secondary_rgb[1],
                secondary_rgb[2],
                (core_a as f32 * 0.14) as u8,
            ),
        ),
    ));
    clipped.add(Shape::line(
        scope_pts.clone(),
        Stroke::new(
            2.8,
            Color32::from_rgba_unmultiplied(
                secondary_rgb[0],
                secondary_rgb[1],
                secondary_rgb[2],
                (core_a as f32 * 0.38) as u8,
            ),
        ),
    ));
    clipped.add(Shape::line(
        scope_pts,
        Stroke::new(
            1.25,
            Color32::from_rgba_unmultiplied(hot_rgb[0], hot_rgb[1], hot_rgb[2], core_a),
        ),
    ));
}

/// Helper: appends a 2-triangle vertical gradient quad into `mesh`.
fn add_vertical_gradient_quad(mesh: &mut Mesh, rect: Rect, top_col: Color32, bot_col: Color32) {
    let base = mesh.vertices.len() as u32;
    mesh.vertices.push(Vertex {
        pos: rect.left_top(),
        uv: Pos2::ZERO,
        color: top_col,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_top(),
        uv: Pos2::ZERO,
        color: top_col,
    });
    mesh.vertices.push(Vertex {
        pos: rect.right_bottom(),
        uv: Pos2::ZERO,
        color: bot_col,
    });
    mesh.vertices.push(Vertex {
        pos: rect.left_bottom(),
        uv: Pos2::ZERO,
        color: bot_col,
    });
    mesh.indices.extend_from_slice(&[
        base,
        base + 1,
        base + 2,
        base,
        base + 2,
        base + 3,
    ]);
}

#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let tf = t.clamp(0.0, 1.0);
    ((a as f32) + ((b as f32) - (a as f32)) * tf).round().clamp(0.0, 255.0) as u8
}
