//! Real-time Windows WASAPI Loopback audio capture + pure-Rust 1024-point Radix-2 FFT
//! spectrum analyzer for Lyre's hardware-accelerated background audio visualizers.
//!
//! Runs on a dedicated low-priority background thread (`lyre-fft-loopback`) ONLY when an
//! FFT-based visualizer is enabled, consuming 0% CPU when disabled or using Classic Studio VU.
//! Automatically reconnects whenever the default Windows playback device changes.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::audio::enumerator::create_device_enumerator;

pub const FFT_SIZE: usize = 1024;
pub const SPECTRUM_BANDS: usize = 32;
pub const WAVEFORM_SAMPLES: usize = 64;

const WAVE_FORMAT_PCM_TAG: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
// KSDATAFORMAT_SUBTYPE_IEEE_FLOAT = 00000003-0000-0010-8000-00aa00389b71
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_DATA1: u32 = 0x0000_0003;

/// Real-time frequency spectrum, band energies, beat transient pulse, and oscilloscope trace.
#[derive(Debug, Clone)]
pub struct SpectrumFrame {
    /// 32 log-spaced frequency bands (36 Hz -> 16 kHz), normalized `0.0..=1.0`.
    pub bands: [f32; SPECTRUM_BANDS],
    /// Downsampled time-domain waveform (`-1.0..=1.0`) for live oscilloscope rendering.
    pub waveform: [f32; WAVEFORM_SAMPLES],
    /// Normalized sub-bass / bass energy (`36..240 Hz`), `0.0..=1.0`.
    pub bass: f32,
    /// Normalized mid-range energy (`240..2400 Hz`), `0.0..=1.0`.
    pub mid: f32,
    /// Normalized treble / brilliance energy (`2400..16000 Hz`), `0.0..=1.0`.
    pub treble: f32,
    /// Transient beat energy (`0.0..=1.0`) that spikes sharply on bass kicks and decays smoothly.
    pub beat_pulse: f32,
    /// Monotonically increasing counter incremented on each detected beat onset.
    pub beat_counter: u64,
    /// `true` when live desktop audio is currently active (non-silent).
    pub is_live: bool,
}

impl Default for SpectrumFrame {
    fn default() -> Self {
        Self {
            bands: [0.0; SPECTRUM_BANDS],
            waveform: [0.0; WAVEFORM_SAMPLES],
            bass: 0.0,
            mid: 0.0,
            treble: 0.0,
            beat_pulse: 0.0,
            beat_counter: 0,
            is_live: false,
        }
    }
}

impl SpectrumFrame {
    /// Synthesizes a lively, organic 32-band spectrum frame from a scalar peak meter value
    /// (used for Microphone cards or non-default endpoints where WASAPI loopback isn't attached).
    pub fn synthesize_from_peak(peak: f32, time_s: f64, seed: f32) -> Self {
        let p = peak.clamp(0.0, 1.0);
        if p < 0.008 {
            return Self::default();
        }
        let t = time_s as f32;
        let mut bands = [0.0f32; SPECTRUM_BANDS];
        for i in 0..SPECTRUM_BANDS {
            let fi = i as f32 / (SPECTRUM_BANDS - 1) as f32;
            // Two shifting vocal/harmonic formants so it breathes naturally
            let f1 = (-((fi - (0.20 + 0.06 * (t * 2.1 + seed).sin())) * 4.5).powi(2)).exp();
            let f2 = (-((fi - (0.52 + 0.10 * (t * 3.4 + seed * 2.0).cos())) * 4.2).powi(2)).exp() * 0.72;
            let body = (f1 * 0.85 + f2 * 0.65 + 0.18 * (1.0 - fi * 0.7)).clamp(0.0, 1.0);
            let shimmer = 0.75 + 0.25 * (t * (6.0 + fi * 11.0) + fi * 7.5 + seed).sin();
            bands[i] = (p * body * shimmer * 1.25).clamp(0.0, 1.0);
        }

        let bass = bands[0..6].iter().sum::<f32>() / 6.0;
        let mid = bands[6..20].iter().sum::<f32>() / 14.0;
        let treble = bands[20..32].iter().sum::<f32>() / 12.0;

        let mut waveform = [0.0f32; WAVEFORM_SAMPLES];
        for (i, sample) in waveform.iter_mut().enumerate() {
            let x = i as f32 / (WAVEFORM_SAMPLES - 1) as f32;
            let env = (x * PI).sin().max(0.0).powf(0.75);
            *sample = env
                * p
                * (0.55 * (x * 16.0 + t * 16.0 + seed).sin()
                    + 0.30 * (x * 31.0 - t * 23.0).sin()
                    + 0.15 * (x * 53.0 + t * 37.0).cos());
        }

        let beat_pulse = if p > 0.38 { ((p - 0.32) * 1.6).clamp(0.0, 1.0) } else { 0.0 };
        let beat_counter = if p > 0.42 { ((t * 2.4) as u64).max(1) } else { 0 };

        Self {
            bands,
            waveform,
            bass,
            mid,
            treble,
            beat_pulse,
            beat_counter,
            is_live: true,
        }
    }

    /// Generates a rich, evolving 124 BPM studio synthwave/electronic groove for the Visualizer Studio
    /// live preview cards when no desktop audio is currently playing.
    pub fn demo_preview(time_s: f64) -> Self {
        let t = time_s as f32;
        let bpm = 124.0f32;
        let beat_f = t * (bpm / 60.0);
        let beat_frac = beat_f.fract();
        let beat_idx = beat_f.floor() as u64;
        let bar_pos = (beat_idx % 8) as f32;

        // Punchy sub-kick on every beat + syncopated ghost kick
        let kick = (-beat_frac * 7.2).exp();
        let ghost_kick = if beat_idx % 4 == 2 && beat_frac > 0.5 {
            (-((beat_frac - 0.5) * 12.0)).exp() * 0.62
        } else {
            0.0
        };
        let sub_energy = (kick + ghost_kick).clamp(0.0, 1.0);

        // Crisp snare on beats 2 & 4
        let snare = if beat_idx % 2 == 1 {
            (-beat_frac * 9.5).exp()
        } else {
            0.0
        };

        // 16th-note shimmering hi-hats
        let hat_phase = (beat_f * 4.0).fract();
        let hat = (-hat_phase * 14.0).exp() * (0.45 + 0.35 * ((beat_f * 2.0).sin().abs()));

        // Evolving arpeggiated synth lead sweeping across mid/high frequencies
        let arp_center = 0.28 + 0.24 * (0.5 + 0.5 * (t * 1.35 + bar_pos * 0.45).sin());
        let pad_center = 0.46 + 0.14 * (t * 0.65).cos();

        let mut bands = [0.0f32; SPECTRUM_BANDS];
        for i in 0..SPECTRUM_BANDS {
            let fi = i as f32 / (SPECTRUM_BANDS - 1) as f32;
            let bass_lobe = sub_energy * (-((fi - 0.06) * 7.5).powi(2)).exp() * 1.02;
            let warm_low = (0.28 + 0.45 * sub_energy) * (-((fi - 0.17) * 6.0).powi(2)).exp();
            let snare_lobe = snare * (-((fi - 0.44) * 5.0).powi(2)).exp() * 0.72;
            let arp_lobe = (0.42 + 0.44 * (t * 4.2 + fi * 5.0).sin().abs())
                * (-((fi - arp_center) * 7.2).powi(2)).exp();
            let pad_lobe = 0.32 * (-((fi - pad_center) * 4.2).powi(2)).exp();
            let treble_lobe = (hat * 0.78 + 0.22 * (t * 8.5 + fi * 14.0).sin().abs())
                * (-((fi - 0.84) * 4.5).powi(2)).exp();
            let air = 0.07 * (0.5 + 0.5 * (t * 3.8 + fi * 11.0).sin());

            bands[i] = (bass_lobe + warm_low + snare_lobe + arp_lobe + pad_lobe + treble_lobe + air)
                .clamp(0.04, 1.0);
        }

        let bass = bands[0..6].iter().sum::<f32>() / 6.0;
        let mid = bands[6..20].iter().sum::<f32>() / 14.0;
        let treble = bands[20..32].iter().sum::<f32>() / 12.0;

        // Clean harmonic oscilloscope wave with phase-locked fundamental + crisp overtones
        let mut waveform = [0.0f32; WAVEFORM_SAMPLES];
        for (i, sample) in waveform.iter_mut().enumerate() {
            let x = i as f32 / (WAVEFORM_SAMPLES - 1) as f32;
            let env = (x * PI).sin().max(0.0).powf(0.6);
            let w1 = 0.54 * (0.35 + 0.65 * sub_energy) * (x * 12.56 + t * 13.0).sin();
            let w2 = 0.30 * (0.3 + 0.7 * mid) * (x * 25.13 - t * 20.5).sin();
            let w3 = 0.18 * (0.2 + 0.8 * treble) * (x * 50.26 + t * 34.0).cos();
            let w4 = 0.12 * snare * (x * 78.0 - t * 55.0).sin();
            *sample = (env * (w1 + w2 + w3 + w4)).clamp(-1.0, 1.0);
        }

        Self {
            bands,
            waveform,
            bass,
            mid,
            treble,
            beat_pulse: kick,
            beat_counter: beat_idx + 1,
            is_live: false,
        }
    }
}

/// In-place iterative Cooley-Tukey Radix-2 FFT (`n` must be a power of 2).
pub fn fft_radix2(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    // Butterfly stages
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let ang = -2.0 * PI / (len as f32);
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();

        let mut i = 0usize;
        while i < n {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;

                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;

                let next_re = w_re * wlen_re - w_im * wlen_im;
                let next_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
                w_im = next_im;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Precomputed Hann window + stateful 1024-pt FFT DSP processor.
struct DspState {
    window: [f32; FFT_SIZE],
    ring: [f32; FFT_SIZE],
    ring_pos: usize,
    smoothed_bands: [f32; SPECTRUM_BANDS],
    last_waveform: [f32; WAVEFORM_SAMPLES],
    bass_avg: f32,
    beat_pulse: f32,
    beat_counter: u64,
    last_beat_at: Instant,
    last_frame_at: Instant,
}

impl DspState {
    fn new() -> Self {
        let mut window = [0.0f32; FFT_SIZE];
        for (i, w) in window.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * (i as f32) / ((FFT_SIZE - 1) as f32)).cos());
        }
        let now = Instant::now();
        Self {
            window,
            ring: [0.0; FFT_SIZE],
            ring_pos: 0,
            smoothed_bands: [0.0; SPECTRUM_BANDS],
            last_waveform: [0.0; WAVEFORM_SAMPLES],
            bass_avg: 0.0,
            beat_pulse: 0.0,
            beat_counter: 0,
            last_beat_at: now - Duration::from_secs(1),
            last_frame_at: now,
        }
    }

    fn push_sample(&mut self, s: f32) {
        self.ring[self.ring_pos] = s;
        self.ring_pos = (self.ring_pos + 1) & (FFT_SIZE - 1);
    }

    fn decay_silence(&mut self) -> SpectrumFrame {
        let dt = self.last_frame_at.elapsed().as_secs_f32().clamp(0.004, 0.1);
        self.last_frame_at = Instant::now();
        let decay = (-dt * 10.0).exp();
        let wf_decay = (-dt * 12.0).exp();
        let mut any_active = false;
        for b in &mut self.smoothed_bands {
            *b *= decay;
            if *b < 0.003 {
                *b = 0.0;
            } else {
                any_active = true;
            }
        }
        for w in &mut self.last_waveform {
            *w *= wf_decay;
            if w.abs() < 0.003 {
                *w = 0.0;
            } else {
                any_active = true;
            }
        }
        self.beat_pulse *= (-dt * 9.0).exp();
        if self.beat_pulse < 0.008 {
            self.beat_pulse = 0.0;
        }
        self.bass_avg *= decay;

        let bass = self.smoothed_bands[0..6].iter().sum::<f32>() / 6.0;
        let mid = self.smoothed_bands[6..20].iter().sum::<f32>() / 14.0;
        let treble = self.smoothed_bands[20..32].iter().sum::<f32>() / 12.0;

        SpectrumFrame {
            bands: self.smoothed_bands,
            waveform: self.last_waveform,
            bass,
            mid,
            treble,
            beat_pulse: self.beat_pulse,
            beat_counter: self.beat_counter,
            is_live: any_active,
        }
    }

    fn compute_frame(&mut self, sample_rate: u32) -> SpectrumFrame {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame_at).as_secs_f32().clamp(0.004, 0.1);
        self.last_frame_at = now;

        let mut re = [0.0f32; FFT_SIZE];
        let mut im = [0.0f32; FFT_SIZE];
        let mut energy_sum = 0.0f32;

        for i in 0..FFT_SIZE {
            let s = self.ring[(self.ring_pos + i) & (FFT_SIZE - 1)];
            energy_sum += s * s;
            re[i] = s * self.window[i];
        }

        let rms = (energy_sum / (FFT_SIZE as f32)).sqrt();
        if rms < 0.0005 {
            return self.decay_silence();
        }

        // Trigger-stabilized oscilloscope waveform (finds rising zero-crossing so the wave doesn't jitter!)
        let mut waveform = [0.0f32; WAVEFORM_SAMPLES];
        let wf_span = 256usize;
        let search_start = FFT_SIZE - wf_span - 128;
        let mut trigger_offset = search_start;
        for off in search_start..(search_start + 128) {
            let prev = self.ring[(self.ring_pos + off) & (FFT_SIZE - 1)];
            let next = self.ring[(self.ring_pos + off + 1) & (FFT_SIZE - 1)];
            if prev <= 0.0 && next > 0.0 {
                trigger_offset = off;
                break;
            }
        }
        let step = wf_span / WAVEFORM_SAMPLES;
        let gain = (0.48 / rms.max(0.07)).clamp(1.0, 3.4);
        for (i, out) in waveform.iter_mut().enumerate() {
            let idx = (self.ring_pos + trigger_offset + i * step) & (FFT_SIZE - 1);
            *out = (self.ring[idx] * gain).clamp(-1.0, 1.0);
        }
        self.last_waveform = waveform;

        fft_radix2(&mut re, &mut im);

        let sr = (sample_rate.max(8000)) as f32;
        let bin_hz = sr / (FFT_SIZE as f32);
        let half_bins = FFT_SIZE / 2;

        // Logarithmic 32-band mapping: 36 Hz -> min(16 kHz, Nyquist * 0.92)
        let f_min = 36.0f32;
        let f_max = (sr * 0.46).min(16_000.0).max(4_000.0);
        let ratio = (f_max / f_min).powf(1.0 / (SPECTRUM_BANDS as f32));

        let attack_alpha = 1.0 - (-dt * 42.0).exp();
        let release_alpha = 1.0 - (-dt * 14.0).exp();

        let mut raw_bands = [0.0f32; SPECTRUM_BANDS];
        for b in 0..SPECTRUM_BANDS {
            let f0 = f_min * ratio.powi(b as i32);
            let f1 = f_min * ratio.powi((b + 1) as i32);
            let k0 = ((f0 / bin_hz).floor() as usize).clamp(1, half_bins - 1);
            let k1 = ((f1 / bin_hz).ceil() as usize).clamp(k0 + 1, half_bins);

            let mut mag_peak = 0.0f32;
            let mut mag_sum = 0.0f32;
            for k in k0..k1 {
                let m = (re[k] * re[k] + im[k] * im[k]).sqrt() / (FFT_SIZE as f32 * 0.25);
                if m > mag_peak {
                    mag_peak = m;
                }
                mag_sum += m;
            }
            let avg = mag_sum / ((k1 - k0) as f32);
            let mag = mag_peak * 0.65 + avg * 0.35;

            let tilt = 1.0 + (b as f32 / SPECTRUM_BANDS as f32) * 1.55;
            let db = 20.0 * (mag * tilt + 1e-6).log10();
            let norm = ((db + 54.0) / 48.0).clamp(0.0, 1.0).powf(1.12);
            raw_bands[b] = norm;

            let prev = self.smoothed_bands[b];
            let alpha = if norm > prev { attack_alpha } else { release_alpha };
            let next = prev + (norm - prev) * alpha;
            self.smoothed_bands[b] = if next < 0.005 { 0.0 } else { next };
        }

        let bass = self.smoothed_bands[0..6].iter().sum::<f32>() / 6.0;
        let mid = self.smoothed_bands[6..20].iter().sum::<f32>() / 14.0;
        let treble = self.smoothed_bands[20..32].iter().sum::<f32>() / 12.0;

        // Beat transient detector
        let raw_bass = raw_bands[0..4].iter().sum::<f32>() / 4.0;
        let beat_cooldown_ok = now.duration_since(self.last_beat_at) >= Duration::from_millis(190);
        if beat_cooldown_ok && raw_bass > 0.25 && raw_bass > self.bass_avg * 1.28 + 0.05 {
            self.beat_pulse = 1.0;
            self.beat_counter = self.beat_counter.wrapping_add(1);
            self.last_beat_at = now;
        } else {
            self.beat_pulse *= (-dt * 8.0).exp();
            if self.beat_pulse < 0.01 {
                self.beat_pulse = 0.0;
            }
        }
        self.bass_avg = self.bass_avg * 0.88 + raw_bass * 0.12;

        SpectrumFrame {
            bands: self.smoothed_bands,
            waveform,
            bass,
            mid,
            treble,
            beat_pulse: self.beat_pulse,
            beat_counter: self.beat_counter,
            is_live: true,
        }
    }
}

/// Manages the background WASAPI Loopback FFT analyzer thread.
pub struct SpectrumAnalyzer {
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    device_gen: Arc<AtomicU64>,
    latest: Arc<Mutex<SpectrumFrame>>,
}

impl SpectrumAnalyzer {
    pub fn new() -> Self {
        let enabled = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let device_gen = Arc::new(AtomicU64::new(0));
        let latest = Arc::new(Mutex::new(SpectrumFrame::default()));

        let en_bg = enabled.clone();
        let stop_bg = stop.clone();
        let gen_bg = device_gen.clone();
        let latest_bg = latest.clone();

        let _ = std::thread::Builder::new()
            .name("lyre-fft-loopback".to_string())
            .spawn(move || {
                run_loopback_thread(en_bg, stop_bg, gen_bg, latest_bg);
            });

        Self {
            enabled,
            stop,
            device_gen,
            latest,
        }
    }

    pub fn set_enabled(&self, active: bool) {
        let prev = self.enabled.swap(active, Ordering::Relaxed);
        if prev && !active {
            if let Ok(mut guard) = self.latest.lock() {
                *guard = SpectrumFrame::default();
            }
        }
    }

    pub fn notify_device_changed(&self) {
        self.device_gen.fetch_add(1, Ordering::Release);
    }

    pub fn latest_frame(&self) -> SpectrumFrame {
        self.latest
            .try_lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl Drop for SpectrumAnalyzer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run_loopback_thread(
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    device_gen: Arc<AtomicU64>,
    latest: Arc<Mutex<SpectrumFrame>>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let mut dsp = DspState::new();

    while !stop.load(Ordering::Relaxed) {
        if !enabled.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(60));
            continue;
        }

        let start_gen = device_gen.load(Ordering::Acquire);
        let session_result = unsafe {
            run_single_loopback_session(&enabled, &stop, &device_gen, start_gen, &mut dsp, &latest)
        };

        if session_result.is_err() && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    unsafe {
        CoUninitialize();
    }
}

unsafe fn run_single_loopback_session(
    enabled: &AtomicBool,
    stop: &AtomicBool,
    device_gen: &AtomicU64,
    start_gen: u64,
    dsp: &mut DspState,
    latest: &Mutex<SpectrumFrame>,
) -> Result<(), ()> {
    let enumerator: IMMDeviceEnumerator = create_device_enumerator().map_err(|_| ())?;
    let device = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .map_err(|_| ())?;

    let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|_| ())?;
    let mix_fmt_ptr = audio_client.GetMixFormat().map_err(|_| ())?;
    if mix_fmt_ptr.is_null() {
        return Err(());
    }

    let fmt: WAVEFORMATEX = std::ptr::read_unaligned(mix_fmt_ptr);
    let channels = (fmt.nChannels as usize).max(1);
    let sample_rate = fmt.nSamplesPerSec.max(8000);
    let bits_per_sample = fmt.wBitsPerSample;

    let is_float = match fmt.wFormatTag {
        WAVE_FORMAT_IEEE_FLOAT_TAG => true,
        WAVE_FORMAT_EXTENSIBLE_TAG => {
            let sub_data1 = std::ptr::read_unaligned((mix_fmt_ptr as *const u8).add(24) as *const u32);
            sub_data1 == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_DATA1
        }
        WAVE_FORMAT_PCM_TAG => false,
        _ => false,
    };

    let init_res = audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        300_000,
        0,
        mix_fmt_ptr,
        None,
    );
    CoTaskMemFree(Some(mix_fmt_ptr as *const _));
    init_res.map_err(|_| ())?;

    let capture_client: IAudioCaptureClient = audio_client.GetService().map_err(|_| ())?;
    audio_client.Start().map_err(|_| ())?;

    let mut idle_ticks = 0u32;

    while !stop.load(Ordering::Relaxed)
        && enabled.load(Ordering::Relaxed)
        && device_gen.load(Ordering::Acquire) == start_gen
    {
        std::thread::sleep(Duration::from_millis(10));

        let mut got_samples = false;
        loop {
            let packet_len = match capture_client.GetNextPacketSize() {
                Ok(n) => n,
                Err(e) => {
                    let _ = audio_client.Stop();
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        return Ok(());
                    }
                    return Err(());
                }
            };
            if packet_len == 0 {
                break;
            }

            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            if capture_client
                .GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, None)
                .is_err()
            {
                let _ = audio_client.Stop();
                return Err(());
            }

            let is_silent = (flags & 0x2) != 0;
            if !is_silent && !data_ptr.is_null() && frames > 0 {
                got_samples = true;
                let frame_count = frames as usize;
                if is_float && bits_per_sample == 32 {
                    let floats =
                        std::slice::from_raw_parts(data_ptr as *const f32, frame_count * channels);
                    for ch_frame in floats.chunks_exact(channels) {
                        let mono = if channels >= 2 {
                            (ch_frame[0] + ch_frame[1]) * 0.5
                        } else {
                            ch_frame[0]
                        };
                        dsp.push_sample(mono);
                    }
                } else if !is_float && bits_per_sample == 16 {
                    let ints =
                        std::slice::from_raw_parts(data_ptr as *const i16, frame_count * channels);
                    for ch_frame in ints.chunks_exact(channels) {
                        let mono = if channels >= 2 {
                            ((ch_frame[0] as f32) + (ch_frame[1] as f32)) / 65536.0
                        } else {
                            (ch_frame[0] as f32) / 32768.0
                        };
                        dsp.push_sample(mono);
                    }
                }
            }

            let _ = capture_client.ReleaseBuffer(frames);
        }

        let frame = if got_samples {
            idle_ticks = 0;
            dsp.compute_frame(sample_rate)
        } else {
            idle_ticks = idle_ticks.saturating_add(1);
            if idle_ticks > 4 {
                dsp.decay_silence()
            } else {
                continue;
            }
        };

        if let Ok(mut guard) = latest.lock() {
            *guard = frame;
        }
    }

    let _ = audio_client.Stop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_radix2_detects_pure_sine_bin() {
        let mut re = [0.0f32; FFT_SIZE];
        let mut im = [0.0f32; FFT_SIZE];
        let target_bin = 24usize;
        for i in 0..FFT_SIZE {
            re[i] = (2.0 * PI * (target_bin as f32) * (i as f32) / (FFT_SIZE as f32)).sin();
        }
        fft_radix2(&mut re, &mut im);

        let mut max_bin = 0usize;
        let mut max_mag = 0.0f32;
        for k in 1..(FFT_SIZE / 2) {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt();
            if mag > max_mag {
                max_mag = mag;
                max_bin = k;
            }
        }
        assert_eq!(max_bin, target_bin);
        assert!(max_mag > 400.0);
    }

    #[test]
    fn demo_preview_and_peak_synthesis_stay_normalized() {
        let demo = SpectrumFrame::demo_preview(1.25);
        assert!(demo.bands.iter().all(|&b| (0.0..=1.0).contains(&b)));
        assert!(demo.waveform.iter().all(|&w| (-1.0..=1.0).contains(&w)));

        let syn = SpectrumFrame::synthesize_from_peak(0.75, 2.5, 1.0);
        assert!(syn.is_live);
        assert!(syn.bass > 0.0 && syn.mid > 0.0);
    }
}
