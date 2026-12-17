pub mod enumerator;
pub mod hid_battery;
pub mod mixer;
pub mod notifier;
pub mod policy_config;
pub mod sonar;
pub mod spectrum;
pub mod volume;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, IMMDeviceEnumerator,
    IMMNotificationClient,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};

pub use enumerator::{AudioEndpoint, AudioSnapshot, EndpointDirection};
use notifier::{AudioEndpointNotificationClient, NotificationSignal};
pub use policy_config::{
    clear_non_sonar_per_app_endpoint_overrides, clear_per_app_sonar_endpoint_overrides,
    set_default_endpoint_all_roles, set_default_endpoint_for_role,
};
pub use mixer::AppAudioSession;
pub use sonar::{
    is_sonar_virtual_name, DeviceWirelessStatus, SonarBridge, SonarChannelVolume,
    SonarRedirectionState,
};
pub use spectrum::{SpectrumAnalyzer, SpectrumFrame, SPECTRUM_BANDS, WAVEFORM_SAMPLES};
use volume::CachedEndpointHandles;

/// Manages COM audio endpoint enumeration, default endpoint switching,
/// SteelSeries Sonar local API redirection (with automatic fallback on non-Sonar PCs),
/// mute control, cached COM volume/peak meter handles, and real-time `IMMNotificationClient` event listening.
pub struct AudioEngine {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
    signal: Arc<NotificationSignal>,
    snapshot: AudioSnapshot,
    sonar: SonarBridge,
    sonar_state: Option<SonarRedirectionState>,
    bg_sonar_state: Arc<Mutex<Option<SonarRedirectionState>>>,
    bg_sonar_dirty: Arc<AtomicBool>,
    bg_sonar_stop: Arc<AtomicBool>,
    com_cache: RefCell<HashMap<String, CachedEndpointHandles>>,
    saved_sonar_mic_device_id: Option<String>,
    last_selected_physical_input_id: Option<String>,
    configured_physical_input_ids: RefCell<Vec<String>>,
    spectrum: SpectrumAnalyzer,
}

impl AudioEngine {
    /// Initializes COM on the current thread (if not already initialized), creates the
    /// `IMMDeviceEnumerator`, registers the `IMMNotificationClient` callback, probes
    /// SteelSeries Sonar (if installed), and captures the initial audio device snapshot.
    pub fn new() -> Result<Self, String> {
        ensure_com_initialized();

        let enumerator = enumerator::create_device_enumerator()?;
        let signal = NotificationSignal::new();
        let client_impl = AudioEndpointNotificationClient::new(signal.clone());
        let client: IMMNotificationClient = client_impl.into();

        unsafe {
            enumerator
                .RegisterEndpointNotificationCallback(&client)
                .map_err(|e| format!("RegisterEndpointNotificationCallback failed: {}", e))?;
        }

        let snapshot = enumerator::enumerate_audio_snapshot(&enumerator).unwrap_or_default();
        signal.take_dirty();

        let mut sonar = SonarBridge::new();
        let sonar_state = sonar.query_redirections();

        let bg_sonar_state = Arc::new(Mutex::new(sonar_state.clone()));
        let bg_sonar_dirty = Arc::new(AtomicBool::new(false));
        let bg_sonar_stop = Arc::new(AtomicBool::new(false));

        if SonarBridge::is_installed() {
            let state_arc = bg_sonar_state.clone();
            let dirty_arc = bg_sonar_dirty.clone();
            let stop_arc = bg_sonar_stop.clone();
            let sig_arc = signal.clone();
            std::thread::Builder::new()
                .name("lyre-sonar-poller".to_string())
                .spawn(move || {
                    let mut bg_bridge = SonarBridge::new();
                    while !stop_arc.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(3000));
                        if stop_arc.load(Ordering::Relaxed) {
                            break;
                        }
                        let latest = bg_bridge.query_redirections();
                        if let Ok(mut guard) = state_arc.lock() {
                            if *guard != latest {
                                *guard = latest;
                                dirty_arc.store(true, Ordering::Release);
                                if let Ok(ctx_guard) = sig_arc.egui_ctx.lock() {
                                    if let Some(ctx) = ctx_guard.as_ref() {
                                        ctx.request_repaint();
                                    }
                                }
                            }
                        }
                    }
                })
                .ok();
        }

        let saved_sonar_mic_device_id = sonar_state
            .as_ref()
            .and_then(|s| s.active_input_device_id.clone());

        Ok(Self {
            enumerator,
            client,
            signal,
            snapshot,
            sonar,
            sonar_state,
            bg_sonar_state,
            bg_sonar_dirty,
            bg_sonar_stop,
            com_cache: RefCell::new(HashMap::new()),
            saved_sonar_mic_device_id,
            last_selected_physical_input_id: None,
            configured_physical_input_ids: RefCell::new(Vec::new()),
            spectrum: SpectrumAnalyzer::new(),
        })
    }

    /// Enables or pauses the background WASAPI Loopback FFT analyzer thread.
    pub fn set_spectrum_enabled(&self, enabled: bool) {
        self.spectrum.set_enabled(enabled);
    }

    /// Non-blocking snapshot of the latest real-time FFT spectrum frame.
    pub fn latest_spectrum_frame(&self) -> SpectrumFrame {
        self.spectrum.latest_frame()
    }

    /// Enumerates live per-app Windows audio sessions across all active Render endpoints.
    pub fn list_app_audio_sessions(&self) -> Vec<AppAudioSession> {
        ensure_com_initialized();
        mixer::enumerate_app_audio_sessions(&self.enumerator)
    }

    /// Sets the volume (`0.0..=1.0`) for all audio sessions belonging to `pids`.
    pub fn set_app_session_volume(&self, pids: &[u32], volume: f32) -> Result<(), String> {
        ensure_com_initialized();
        mixer::set_app_session_volume(&self.enumerator, pids, volume)
    }

    /// Sets the mute state for all audio sessions belonging to `pids`.
    pub fn set_app_session_mute(&self, pids: &[u32], muted: bool) -> Result<(), String> {
        ensure_com_initialized();
        mixer::set_app_session_mute(&self.enumerator, pids, muted)
    }

    /// Queries SteelSeries Sonar Classic channel volumes (`Master`, `Game`, `Media`, `Aux`, `Mic`).
    pub fn query_sonar_channel_volumes(&mut self) -> Option<Vec<SonarChannelVolume>> {
        self.sonar.query_classic_channel_volumes()
    }

    /// Sets a SteelSeries Sonar Classic channel's volume (`0.0..=1.0`).
    pub fn set_sonar_channel_volume(&mut self, role: &str, volume: f32) -> bool {
        self.sonar.set_classic_channel_volume(role, volume)
    }

    /// Sets a SteelSeries Sonar Classic channel's mute state.
    pub fn set_sonar_channel_mute(&mut self, role: &str, muted: bool) -> bool {
        self.sonar.set_classic_channel_mute(role, muted)
    }

    /// Binds the `egui::Context` so external audio events immediately trigger a GUI repaint.
    pub fn set_egui_context(&self, ctx: egui::Context) {
        self.signal.set_egui_context(ctx);
    }

    /// Checks if `IMMNotificationClient` signaled any topology/default-device change or if the
    /// background SteelSeries Sonar poller observed a redirection change, without blocking the UI thread.
    pub fn poll_updates(&mut self) -> bool {
        let mut changed = false;
        if self.signal.take_dirty() {
            self.refresh();
            changed = true;
        }
        if self.bg_sonar_dirty.swap(false, Ordering::AcqRel) {
            if let Ok(guard) = self.bg_sonar_state.lock() {
                if self.sonar_state != *guard {
                    self.sonar_state = guard.clone();
                    self.invalidate_cached_mutes();
                    changed = true;
                }
            }
        }
        changed
    }

    /// Re-enumerates active Output and Input devices and retains valid cached COM handles.
    pub fn refresh(&mut self) {
        ensure_com_initialized();
        if let Ok(snap) = enumerator::enumerate_audio_snapshot(&self.enumerator) {
            self.snapshot = snap;
        }
        // Retain cached COM handles for endpoints that are still present in the snapshot
        self.com_cache.borrow_mut().retain(|id, handle| {
            handle.invalidate_mute();
            self.snapshot.outputs.iter().any(|ep| &ep.id == id)
                || self.snapshot.inputs.iter().any(|ep| &ep.id == id)
        });
        self.spectrum.notify_device_changed();
    }

    /// Returns the latest cached `AudioSnapshot`.
    pub fn snapshot(&self) -> &AudioSnapshot {
        &self.snapshot
    }

    /// Returns the latest cached SteelSeries Sonar redirection state (if Sonar is running).
    pub fn sonar_state(&self) -> Option<&SonarRedirectionState> {
        self.sonar_state.as_ref()
    }

    /// Returns live wireless connection & optional battery telemetry for `device_id`, if known.
    pub fn get_device_wireless_status(&self, device_id: &str) -> Option<DeviceWirelessStatus> {
        let lower = device_id.trim().to_lowercase();
        self.sonar_state
            .as_ref()?
            .wireless_statuses
            .get(&lower)
            .cloned()
    }

    /// Switches the Windows system default audio device (Render or Capture) directly via `IPolicyConfig`
    /// across all three roles (`eConsole`, `eMultimedia`, `eCommunications`) and refreshes the snapshot.
    pub fn switch_default_device(&mut self, device_id: &str) -> Result<(), String> {
        ensure_com_initialized();
        set_default_endpoint_all_roles(device_id)?;
        self.refresh();
        Ok(())
    }

    /// Returns `true` if BOTH the `eConsole` (Default) and `eCommunications` (Default Communications)
    /// Windows Default endpoints for `direction` are `SteelSeries Sonar - *` virtual devices.
    ///
    /// Why both roles must be checked:
    /// Voice apps like Discord bind to `eCommunications` (`Default Communications Device`) in addition
    /// to `eConsole`. If `eConsole` is `SteelSeries Sonar - Microphone` while `eCommunications` is a
    /// physical microphone (or vice versa), checking only `eConsole` would cause a physical mic click
    /// to only redirect Sonar while leaving `eCommunications` (and Discord) stuck on the wrong device.
    fn is_windows_default_sonar(&self, direction: EndpointDirection) -> bool {
        let (console_id, comm_id) = match direction {
            EndpointDirection::Output => (
                self.snapshot.default_output_id.as_deref(),
                self.snapshot.default_output_comm_id.as_deref(),
            ),
            EndpointDirection::Input => (
                self.snapshot.default_input_id.as_deref(),
                self.snapshot.default_input_comm_id.as_deref(),
            ),
        };
        let is_sonar_ep = |opt_id: Option<&str>| -> bool {
            opt_id
                .and_then(|id| self.find_endpoint(id))
                .map(|ep| is_sonar_virtual_name(&ep.name))
                .unwrap_or(false)
        };
        is_sonar_ep(console_id) && is_sonar_ep(comm_id.or(console_id))
    }

    fn find_sonar_output_endpoints(&self) -> (Option<String>, Option<String>, Vec<String>) {
        let mut all_ids = Vec::new();
        let mut gaming_id = None;
        let mut chat_id = None;
        for ep in &self.snapshot.outputs {
            if is_sonar_virtual_name(&ep.name) {
                let lower = ep.name.to_lowercase();
                if gaming_id.is_none()
                    && (lower.contains("steelseries sonar - gaming")
                        || lower.contains("sonar - gaming"))
                {
                    gaming_id = Some(ep.id.clone());
                }
                if chat_id.is_none()
                    && (lower.contains("steelseries sonar - chat") || lower.contains("sonar - chat"))
                {
                    chat_id = Some(ep.id.clone());
                }
                all_ids.push(ep.id.clone());
            }
        }
        (gaming_id, chat_id, all_ids)
    }

    fn find_sonar_input_endpoint(&self) -> Option<String> {
        self.snapshot
            .inputs
            .iter()
            .find(|ep| is_sonar_virtual_name(&ep.name))
            .map(|ep| ep.id.clone())
    }

    fn find_alternate_physical_mic(&self, exclude_ids: &[String]) -> Option<String> {
        self.snapshot
            .inputs
            .iter()
            .find(|ep| {
                let lower = ep.name.to_lowercase();
                !is_sonar_virtual_name(&ep.name)
                    && !lower.contains("steam")
                    && !lower.contains("cable")
                    && !exclude_ids.iter().any(|ex| ex == &ep.id)
            })
            .map(|ep| ep.id.clone())
    }

    fn unmute_endpoint_in_windows(&self, device_id: &str) {
        if device_id.is_empty() || self.find_endpoint(device_id).is_none() {
            return;
        }
        if self.cached_is_endpoint_muted(device_id) {
            let mut cache = self.com_cache.borrow_mut();
            let entry = cache
                .entry(device_id.to_string())
                .or_insert_with(|| CachedEndpointHandles::open(&self.enumerator, device_id));
            let _ = entry.set_mute(false);
        }
    }

    fn ensure_windows_default_is_sonar_output(&self) {
        let (gaming_id, chat_id, all_ids) = self.find_sonar_output_endpoints();
        if let Some(ref g_id) = gaming_id {
            if self.snapshot.default_output_id.as_deref() != Some(g_id.as_str()) {
                let _ = set_default_endpoint_for_role(g_id, eConsole);
                let _ = set_default_endpoint_for_role(g_id, eMultimedia);
            }
        }
        if let Some(ref c_id) = chat_id.as_ref().or(gaming_id.as_ref()) {
            if self.snapshot.default_output_comm_id.as_deref() != Some(c_id.as_str()) {
                let _ = set_default_endpoint_for_role(c_id, eCommunications);
            }
        }
        for id in &all_ids {
            self.unmute_endpoint_in_windows(id);
        }
    }

    fn bounce_windows_default_input_to_sonar(&self, physical_mic_id: &str, sonar_mic_id: &str) {
        // Momentary default-device bounce forces Windows Audiosrv to emit `OnDefaultDeviceChanged`
        // across `eConsole`, `eMultimedia`, and `eCommunications` so apps like Discord re-bind on the
        // very first click while leaving Windows Default Input pointed at `SteelSeries Sonar - Microphone`.
        let _ = set_default_endpoint_all_roles(physical_mic_id);
        let _ = set_default_endpoint_all_roles(sonar_mic_id);
        self.unmute_endpoint_in_windows(physical_mic_id);
        self.unmute_endpoint_in_windows(sonar_mic_id);
    }

    /// Sonar-First Hybrid Switcher:
    /// 1. Resolves the target endpoint by `device_id` (or fallback friendly name if its GUID changed).
    /// 2. When SteelSeries Sonar is running:
    ///    - For physical Outputs: cleans up any stale physical/non-Sonar per-app pins while keeping
    ///      valid Sonar channel bindings (`Media`, `Gaming`, `Chat`, `Aux`), redirects all 4 Sonar
    ///      render channels (and verifies `deviceId` + `isRunning` + unmuted), and keeps Windows
    ///      Default Output on `SteelSeries Sonar - Gaming` / `Chat` so Sonar EQ & ChatMix stay active.
    ///    - For physical Inputs: saves Sonar's previous non-button mic if needed, redirects Sonar's `mic`
    ///      channel to the chosen mic, and performs a 1ms Windows Default Input notification bounce
    ///      back to `SteelSeries Sonar - Microphone` so Discord switches on the first click.
    ///    - For `SteelSeries Sonar - Microphone`: restores Sonar's `mic` channel to the saved alternate
    ///      physical mic and bounces Windows Default Input onto `SteelSeries Sonar - Microphone`.
    /// 3. Automatic Windows Core Audio fallback: if Sonar is not installed or unavailable, clears Sonar
    ///    overrides and switches Windows Default (`eConsole`, `eMultimedia`, `eCommunications`) directly
    ///    to the selected device.
    pub fn switch_button_device(
        &mut self,
        device_id: &str,
        fallback_title: &str,
        direction: EndpointDirection,
    ) -> Result<String, String> {
        ensure_com_initialized();

        // Ensure snapshot is fresh if the target device isn't currently found
        if self.find_endpoint(device_id).is_none() {
            self.refresh();
        }

        let resolved_id = if self.find_endpoint(device_id).is_some() {
            device_id.to_string()
        } else {
            let list = match direction {
                EndpointDirection::Output => &self.snapshot.outputs,
                EndpointDirection::Input => &self.snapshot.inputs,
            };
            let lower_title = fallback_title.trim().to_lowercase();
            if lower_title.is_empty() {
                device_id.to_string()
            } else {
                list.iter()
                    .find(|ep| {
                        let ep_lower = ep.name.to_lowercase();
                        let short_lower =
                            crate::config::shorten_device_title(&ep.name).to_lowercase();
                        short_lower == lower_title
                            || ep_lower.contains(&lower_title)
                            || (short_lower.len() >= 4 && lower_title.contains(&short_lower))
                    })
                    .map(|ep| ep.id.clone())
                    .unwrap_or_else(|| device_id.to_string())
            }
        };

        // Short-circuit cleanly if the target device is disconnected/unplugged so Lyre never
        // sends failing PUTs to Sonar or runs the per-app override cleanup fallback.
        if self.find_endpoint(&resolved_id).is_none() {
            return Err(format!(
                "Device '{}' is currently disconnected/unplugged",
                fallback_title
            ));
        }

        let target_is_sonar_virtual = self
            .find_endpoint(&resolved_id)
            .map(|ep| is_sonar_virtual_name(&ep.name))
            .unwrap_or_else(|| is_sonar_virtual_name(fallback_title));

        if !target_is_sonar_virtual {
            match direction {
                EndpointDirection::Output => {
                    let (_, _, sonar_out_ids) = self.find_sonar_output_endpoints();
                    if !sonar_out_ids.is_empty() {
                        let _ = clear_non_sonar_per_app_endpoint_overrides(&sonar_out_ids);
                    }

                    if self
                        .sonar
                        .redirect_output_device(&resolved_id)
                        .unwrap_or(false)
                    {
                        let mut state = self.sonar_state.clone().unwrap_or_default();
                        state.active_output_device_id = Some(resolved_id.clone());
                        self.sonar_state = Some(state.clone());
                        if let Ok(mut guard) = self.bg_sonar_state.lock() {
                            *guard = Some(state);
                        }
                        self.ensure_windows_default_is_sonar_output();
                        self.unmute_endpoint_in_windows(&resolved_id);
                        self.refresh();
                        return Ok(resolved_id);
                    }

                    // Fallback when Sonar is not running or failed to verify all 4 channels
                    let _ = clear_per_app_sonar_endpoint_overrides(&sonar_out_ids);
                    set_default_endpoint_all_roles(&resolved_id)?;
                    self.unmute_endpoint_in_windows(&resolved_id);
                    self.refresh();
                    return Ok(resolved_id);
                }
                EndpointDirection::Input => {
                    if let Some(prev_in) = self
                        .sonar_state
                        .as_ref()
                        .and_then(|s| s.active_input_device_id.clone())
                    {
                        let is_dedicated_btn = self
                            .configured_physical_input_ids
                            .borrow()
                            .iter()
                            .any(|c| c == &prev_in);
                        if prev_in != resolved_id && !is_dedicated_btn {
                            self.saved_sonar_mic_device_id = Some(prev_in);
                        }
                    }

                    if self
                        .sonar
                        .redirect_input_device(&resolved_id)
                        .unwrap_or(false)
                    {
                        self.last_selected_physical_input_id = Some(resolved_id.clone());
                        let mut state = self.sonar_state.clone().unwrap_or_default();
                        state.active_input_device_id = Some(resolved_id.clone());
                        self.sonar_state = Some(state.clone());
                        if let Ok(mut guard) = self.bg_sonar_state.lock() {
                            *guard = Some(state);
                        }

                        if let Some(sonar_mic_id) = self.find_sonar_input_endpoint() {
                            self.bounce_windows_default_input_to_sonar(&resolved_id, &sonar_mic_id);
                        } else {
                            set_default_endpoint_all_roles(&resolved_id)?;
                            self.unmute_endpoint_in_windows(&resolved_id);
                        }
                        self.refresh();
                        return Ok(resolved_id);
                    }

                    // Fallback when Sonar is not running
                    let sonar_in_ids: Vec<String> = self
                        .snapshot
                        .inputs
                        .iter()
                        .filter(|ep| is_sonar_virtual_name(&ep.name))
                        .map(|ep| ep.id.clone())
                        .collect();
                    let _ = clear_per_app_sonar_endpoint_overrides(&sonar_in_ids);
                    set_default_endpoint_all_roles(&resolved_id)?;
                    self.unmute_endpoint_in_windows(&resolved_id);
                    self.refresh();
                    return Ok(resolved_id);
                }
            }
        }

        // Target is a SteelSeries Sonar virtual endpoint button (e.g., `SteelSeries Sonar - Microphone`)
        if direction == EndpointDirection::Input {
            self.last_selected_physical_input_id = None;
            let configured = self.configured_physical_input_ids.borrow().clone();
            let target_phys_mic = self
                .saved_sonar_mic_device_id
                .clone()
                .filter(|id| {
                    self.find_endpoint(id).is_some() && !configured.iter().any(|c| c == id)
                })
                .or_else(|| self.find_alternate_physical_mic(&configured));

            if let Some(phys_mic) = target_phys_mic {
                if self
                    .sonar
                    .redirect_input_device(&phys_mic)
                    .unwrap_or(false)
                {
                    let mut state = self.sonar_state.clone().unwrap_or_default();
                    state.active_input_device_id = Some(phys_mic.clone());
                    self.sonar_state = Some(state.clone());
                    if let Ok(mut guard) = self.bg_sonar_state.lock() {
                        *guard = Some(state);
                    }
                    self.bounce_windows_default_input_to_sonar(&phys_mic, &resolved_id);
                    self.refresh();
                    return Ok(resolved_id);
                }
            }
        }

        set_default_endpoint_all_roles(&resolved_id)?;
        self.unmute_endpoint_in_windows(&resolved_id);
        self.refresh();

        if let Some(ref mut state) = self.sonar_state {
            match direction {
                EndpointDirection::Output => state.active_output_device_id = None,
                EndpointDirection::Input => state.active_input_device_id = None,
            }
        }
        if let Ok(mut guard) = self.bg_sonar_state.lock() {
            if let Some(ref mut state) = *guard {
                match direction {
                    EndpointDirection::Output => state.active_output_device_id = None,
                    EndpointDirection::Input => state.active_input_device_id = None,
                }
            }
        }

        Ok(resolved_id)
    }

    /// Fast cached COM query for whether `device_id` is muted (activates `IAudioEndpointVolume` lazily once).
    fn cached_is_endpoint_muted(&self, device_id: &str) -> bool {
        if device_id.is_empty() || self.find_endpoint(device_id).is_none() {
            return false;
        }
        let mut cache = self.com_cache.borrow_mut();
        let entry = cache
            .entry(device_id.to_string())
            .or_insert_with(|| CachedEndpointHandles::open(&self.enumerator, device_id));
        entry.is_muted().unwrap_or(false)
    }

    /// Fast cached COM query for master volume scalar (`0.0..=1.0`) of `device_id`.
    fn cached_endpoint_volume(&self, device_id: &str) -> f32 {
        if device_id.is_empty() || self.find_endpoint(device_id).is_none() {
            return 0.0;
        }
        let mut cache = self.com_cache.borrow_mut();
        let entry = cache
            .entry(device_id.to_string())
            .or_insert_with(|| CachedEndpointHandles::open(&self.enumerator, device_id));
        entry.get_volume_scalar().unwrap_or(0.0)
    }

    /// Fast cached COM query for live audio peak meter (`0.0..=1.0`) of `device_id`.
    fn cached_endpoint_peak(&self, device_id: &str) -> f32 {
        if device_id.is_empty() || self.find_endpoint(device_id).is_none() {
            return 0.0;
        }
        let mut cache = self.com_cache.borrow_mut();
        let entry = cache
            .entry(device_id.to_string())
            .or_insert_with(|| CachedEndpointHandles::open(&self.enumerator, device_id));
        entry.get_peak_value().unwrap_or(0.0)
    }

    /// Invalidates cached mute states across all cached COM handles so mute changes reflect in 0ms.
    fn invalidate_cached_mutes(&self) {
        for handle in self.com_cache.borrow().values() {
            handle.invalidate_mute();
        }
    }

    /// Toggles Mute across all active Output (`eRender`) endpoints.
    pub fn toggle_mute_outputs(&mut self) -> Result<bool, String> {
        ensure_com_initialized();
        let target_mute = !self.are_outputs_muted();
        volume::set_mute_all(&self.enumerator, eRender, target_mute)?;
        self.invalidate_cached_mutes();
        Ok(target_mute)
    }

    /// Toggles Mute across all active Input (`eCapture`) microphone endpoints.
    pub fn toggle_mute_inputs(&mut self) -> Result<bool, String> {
        ensure_com_initialized();
        let target_mute = !self.are_inputs_muted();
        volume::set_mute_all(&self.enumerator, eCapture, target_mute)?;
        self.invalidate_cached_mutes();
        Ok(target_mute)
    }

    pub fn are_outputs_muted(&self) -> bool {
        if let Some(ref def_out) = self.snapshot.default_output_id {
            if self.cached_is_endpoint_muted(def_out) {
                return true;
            }
        }
        if self.is_windows_default_sonar(EndpointDirection::Output) {
            if let Some(ref sonar_out) = self
                .sonar_state
                .as_ref()
                .and_then(|s| s.active_output_device_id.as_ref())
            {
                if self.cached_is_endpoint_muted(sonar_out) {
                    return true;
                }
            }
        }
        false
    }

    pub fn are_inputs_muted(&self) -> bool {
        if let Some(ref def_in) = self.snapshot.default_input_id {
            if self.cached_is_endpoint_muted(def_in) {
                return true;
            }
        }
        if self.is_windows_default_sonar(EndpointDirection::Input) {
            if let Some(ref sonar_in) = self
                .sonar_state
                .as_ref()
                .and_then(|s| s.active_input_device_id.as_ref())
            {
                if self.cached_is_endpoint_muted(sonar_in) {
                    return true;
                }
            }
        }
        false
    }

    /// Returns `true` if a button's bound audio endpoint (or its active direction) is currently muted.
    pub fn is_device_muted(&self, device_id: &str, direction: EndpointDirection) -> bool {
        if self.cached_is_endpoint_muted(device_id) {
            return true;
        }
        let dir_muted = match direction {
            EndpointDirection::Output => self.are_outputs_muted(),
            EndpointDirection::Input => self.are_inputs_muted(),
        };
        dir_muted && self.is_device_active(device_id, direction)
    }

    /// Toggles Mute on a single specific audio endpoint (`device_id`) and returns the new mute state (`true` = muted).
    /// If the user is unmuting the currently active device and the default endpoint for its direction
    /// (e.g., SteelSeries Sonar virtual endpoint) was also muted, unmutes the default endpoint too.
    pub fn toggle_mute_device(
        &mut self,
        device_id: &str,
        direction: EndpointDirection,
    ) -> Result<bool, String> {
        ensure_com_initialized();
        let currently_muted = self.is_device_muted(device_id, direction);
        let target_mute = !currently_muted;

        {
            let mut cache = self.com_cache.borrow_mut();
            let entry = cache
                .entry(device_id.to_string())
                .or_insert_with(|| CachedEndpointHandles::open(&self.enumerator, device_id));
            entry.set_mute(target_mute)?;
        }

        if !target_mute && self.is_device_active(device_id, direction) {
            let data_flow = match direction {
                EndpointDirection::Output => eRender,
                EndpointDirection::Input => eCapture,
            };
            let _ = volume::set_default_endpoint_mute(&self.enumerator, data_flow, false);
            self.invalidate_cached_mutes();
        }
        Ok(target_mute)
    }

    /// Returns the current master volume scalar (`0.0..=1.0`) for `device_id`.
    pub fn get_device_volume(&self, device_id: &str) -> f32 {
        self.cached_endpoint_volume(device_id)
    }

    /// Adjusts the volume of `device_id` by `delta` (e.g., `±0.02` for 2% steps) and returns the new scalar (`0.0..=1.0`).
    /// If scrolling up (`delta > 0.0`) on a muted device, also unmutes that device so audio is audible.
    pub fn adjust_device_volume(
        &mut self,
        device_id: &str,
        direction: EndpointDirection,
        delta: f32,
    ) -> Result<f32, String> {
        ensure_com_initialized();
        let new_vol = {
            let mut cache = self.com_cache.borrow_mut();
            let entry = cache
                .entry(device_id.to_string())
                .or_insert_with(|| CachedEndpointHandles::open(&self.enumerator, device_id));
            entry.adjust_volume_scalar(delta)?
        };
        if delta > 0.0 && self.is_device_muted(device_id, direction) {
            let _ = self.toggle_mute_device(device_id, direction);
        }
        Ok(new_vol)
    }

    /// Reads the live audio peak meter value (`0.0..=1.0`) for `device_id`.
    /// Only queries COM peak telemetry for the currently active Output or Input device so inactive
    /// or sleeping USB audio endpoints are never polled on the UI thread.
    pub fn get_device_peak_level(&self, device_id: &str, direction: EndpointDirection) -> f32 {
        if !self.is_device_active(device_id, direction) || self.is_device_muted(device_id, direction)
        {
            return 0.0;
        }
        // Read the actual hardware/endpoint peak meter directly from `device_id` so the card's VU meter
        // only animates when audio is genuinely flowing through that specific device.
        let mut peak = self.cached_endpoint_peak(device_id);
        let is_virtual = self
            .find_endpoint(device_id)
            .map(|ep| is_sonar_virtual_name(&ep.name))
            .unwrap_or(false);
        if is_virtual {
            let def_id = match direction {
                EndpointDirection::Output => self.snapshot.default_output_id.as_deref(),
                EndpointDirection::Input => self.snapshot.default_input_id.as_deref(),
            };
            if let Some(id) = def_id {
                if id != device_id {
                    peak = peak.max(self.cached_endpoint_peak(id));
                }
            }
        }
        peak.clamp(0.0, 1.0)
    }

    /// Automatically heals any button in `buttons` whose saved `device_id` is no longer present
    /// in the active snapshot (e.g., after a USB DAC/headset dongle is re-plugged into another port
    /// or after a driver update) by matching its title against active endpoints in the same direction.
    /// Also records which physical microphones have their own dedicated buttons so Sonar-first mic
    /// switching avoids double-highlighting.
    pub fn heal_stale_button_ids(&self, buttons: &mut [crate::config::ButtonConfig]) -> bool {
        let mut any_healed = false;
        let mut phys_input_ids = Vec::new();
        for btn in buttons.iter_mut() {
            if self.find_endpoint(&btn.device_id).is_none() {
                let list = match btn.direction {
                    EndpointDirection::Output => &self.snapshot.outputs,
                    EndpointDirection::Input => &self.snapshot.inputs,
                };
                let lower_title = btn.title.trim().to_lowercase();
                if !lower_title.is_empty() {
                    if let Some(matched) = list.iter().find(|ep| {
                        let ep_lower = ep.name.to_lowercase();
                        let short_lower =
                            crate::config::shorten_device_title(&ep.name).to_lowercase();
                        short_lower == lower_title
                            || ep_lower.contains(&lower_title)
                            || (short_lower.len() >= 4 && lower_title.contains(&short_lower))
                    }) {
                        btn.device_id = matched.id.clone();
                        any_healed = true;
                    }
                }
            }

            if btn.direction == EndpointDirection::Input {
                let is_sonar_btn = self
                    .find_endpoint(&btn.device_id)
                    .map(|ep| is_sonar_virtual_name(&ep.name))
                    .unwrap_or_else(|| is_sonar_virtual_name(&btn.title));
                if !is_sonar_btn && !phys_input_ids.contains(&btn.device_id) {
                    phys_input_ids.push(btn.device_id.clone());
                }
            }
        }
        *self.configured_physical_input_ids.borrow_mut() = phys_input_ids;
        any_healed
    }

    /// Returns `true` if the given endpoint ID is currently the active Output or Input device.
    /// - In Sonar-first mode (when Windows Default is `SteelSeries Sonar - *`), physical buttons
    ///   highlight when Sonar is actively routing through them, and `SteelSeries Sonar - Microphone`
    ///   highlights when Sonar is routing through a non-button mic (or no physical button claims it).
    /// - Otherwise compares against the Windows Default endpoint directly.
    pub fn is_device_active(&self, device_id: &str, direction: EndpointDirection) -> bool {
        let is_virtual = self
            .find_endpoint(device_id)
            .map(|ep| is_sonar_virtual_name(&ep.name))
            .unwrap_or(false);

        match direction {
            EndpointDirection::Output => {
                if self.is_windows_default_sonar(EndpointDirection::Output) {
                    let sonar_out = self
                        .sonar_state
                        .as_ref()
                        .and_then(|s| s.active_output_device_id.as_deref());
                    if !is_virtual {
                        return sonar_out == Some(device_id);
                    }
                    return self.snapshot.default_output_id.as_deref() == Some(device_id)
                        && sonar_out.is_none();
                }
                self.snapshot.default_output_id.as_deref() == Some(device_id)
            }
            EndpointDirection::Input => {
                if self.is_windows_default_sonar(EndpointDirection::Input) {
                    let sonar_in = self
                        .sonar_state
                        .as_ref()
                        .and_then(|s| s.active_input_device_id.as_deref());
                    if !is_virtual {
                        return sonar_in == Some(device_id);
                    }
                    let claimed_by_phys_btn = sonar_in
                        .map(|id| {
                            self.last_selected_physical_input_id.as_deref() == Some(id)
                                || self
                                    .configured_physical_input_ids
                                    .borrow()
                                    .iter()
                                    .any(|c| c == id)
                        })
                        .unwrap_or(false);
                    return self.snapshot.default_input_id.as_deref() == Some(device_id)
                        && !claimed_by_phys_btn;
                }
                self.snapshot.default_input_id.as_deref() == Some(device_id)
            }
        }
    }

    /// Finds an endpoint by ID in the current snapshot.
    pub fn find_endpoint(&self, device_id: &str) -> Option<&AudioEndpoint> {
        self.snapshot
            .outputs
            .iter()
            .chain(self.snapshot.inputs.iter())
            .find(|ep| ep.id == device_id)
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.bg_sonar_stop.store(true, Ordering::Relaxed);
        unsafe {
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.client);
        }
    }
}

pub fn ensure_com_initialized() {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_err() {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn test_audio_engine_initialization_and_switching() {
        struct RestoreAudioGuard {
            orig_default_out: Option<String>,
            orig_default_out_comm: Option<String>,
            orig_default_in: Option<String>,
            orig_default_in_comm: Option<String>,
            orig_sonar: Option<SonarRedirectionState>,
        }

        impl Drop for RestoreAudioGuard {
            fn drop(&mut self) {
                ensure_com_initialized();
                if let Some(ref sonar_state) = self.orig_sonar {
                    let mut bridge = SonarBridge::new();
                    if let Some(ref out_id) = sonar_state.active_output_device_id {
                        let _ = bridge.redirect_output_device(out_id);
                    }
                    if let Some(ref in_id) = sonar_state.active_input_device_id {
                        let _ = bridge.redirect_input_device(in_id);
                    }
                }
                if let Some(ref id) = self.orig_default_out {
                    let _ = set_default_endpoint_for_role(id, eConsole);
                    let _ = set_default_endpoint_for_role(id, eMultimedia);
                }
                if let Some(ref id) = self.orig_default_out_comm {
                    let _ = set_default_endpoint_for_role(id, eCommunications);
                }
                if let Some(ref id) = self.orig_default_in {
                    let _ = set_default_endpoint_for_role(id, eConsole);
                    let _ = set_default_endpoint_for_role(id, eMultimedia);
                }
                if let Some(ref id) = self.orig_default_in_comm {
                    let _ = set_default_endpoint_for_role(id, eCommunications);
                }
            }
        }

        let mut engine = AudioEngine::new().expect("AudioEngine should initialize on Windows");
        engine.refresh();
        let snap = engine.snapshot().clone();

        let orig_default_out = snap.default_output_id.clone();
        let orig_default_out_comm = snap.default_output_comm_id.clone();
        let orig_default_in = snap.default_input_id.clone();
        let orig_default_in_comm = snap.default_input_comm_id.clone();
        let orig_sonar = engine.sonar_state().cloned();
        let sonar_out_running = orig_sonar
            .as_ref()
            .and_then(|s| s.active_output_device_id.as_ref())
            .is_some();
        let sonar_in_running = orig_sonar
            .as_ref()
            .and_then(|s| s.active_input_device_id.as_ref())
            .is_some();

        let guard = RestoreAudioGuard {
            orig_default_out: orig_default_out.clone(),
            orig_default_out_comm,
            orig_default_in: orig_default_in.clone(),
            orig_default_in_comm,
            orig_sonar,
        };

        // 1. Test Sonar-first output switching (or Windows Default fallback on non-Sonar PCs)
        let physical_outputs: Vec<_> = snap
            .outputs
            .iter()
            .filter(|ep| {
                let lower = ep.name.to_lowercase();
                !is_sonar_virtual_name(&ep.name)
                    && !lower.contains("steam")
                    && !lower.contains("cable")
                    && !lower.contains("xg27ucdmg")
                    && !lower.contains("nvidia high definition audio")
            })
            .cloned()
            .collect();

        if physical_outputs.len() >= 2 {
            let target = physical_outputs
                .iter()
                .find(|ep| !engine.is_device_active(&ep.id, EndpointDirection::Output))
                .unwrap();

            engine
                .switch_button_device(&target.id, &target.name, EndpointDirection::Output)
                .expect("Physical output switch_button_device should succeed");

            assert!(
                engine.is_device_active(&target.id, EndpointDirection::Output),
                "Target physical output '{}' (id={}) should be active after switch_button_device; default_out={:?}, default_comm={:?}, sonar_state={:?}",
                target.name,
                target.id,
                engine.snapshot.default_output_id,
                engine.snapshot.default_output_comm_id,
                engine.sonar_state
            );
            if sonar_out_running {
                assert!(
                    engine.is_windows_default_sonar(EndpointDirection::Output),
                    "Sonar-first mode must keep Windows Default Output on SteelSeries Sonar"
                );
                assert_eq!(
                    engine
                        .sonar_state()
                        .and_then(|s| s.active_output_device_id.as_deref()),
                    Some(target.id.as_str()),
                    "Sonar active_output_device_id must equal target physical output"
                );
            } else {
                assert_eq!(
                    engine.snapshot.default_output_id.as_deref(),
                    Some(target.id.as_str()),
                    "Fallback Windows eConsole default output must equal target physical output"
                );
            }
        }

        // 2. Test Sonar-first Input (Microphone) switching between dedicated physical mic button and `Sonar - Microphone`
        let physical_inputs: Vec<_> = snap
            .inputs
            .iter()
            .filter(|ep| {
                !is_sonar_virtual_name(&ep.name)
                    && !ep.name.to_lowercase().contains("steam")
                    && !ep.name.to_lowercase().contains("cable")
            })
            .cloned()
            .collect();
        let sonar_mic = snap
            .inputs
            .iter()
            .find(|ep| is_sonar_virtual_name(&ep.name))
            .cloned();

        if physical_inputs.len() >= 2 {
            let nova7_mic = physical_inputs
                .iter()
                .find(|ep| ep.name.to_lowercase().contains("nova 7"))
                .unwrap_or(&physical_inputs[0])
                .clone();

            if let Some(ref s_mic) = sonar_mic {
                if sonar_in_running {
                    *engine.configured_physical_input_ids.borrow_mut() = vec![nova7_mic.id.clone()];

                    engine
                        .switch_button_device(
                            &nova7_mic.id,
                            &nova7_mic.name,
                            EndpointDirection::Input,
                        )
                        .expect("Single-click physical mic switch should succeed");
                    assert!(
                        engine.is_device_active(&nova7_mic.id, EndpointDirection::Input),
                        "Physical mic '{}' must be active on the first click",
                        nova7_mic.name
                    );
                    assert!(
                        engine.is_windows_default_sonar(EndpointDirection::Input),
                        "Sonar-first mic bounce must leave Windows Default Input on SteelSeries Sonar - Microphone"
                    );
                    assert!(
                        !engine.is_device_active(&s_mic.id, EndpointDirection::Input),
                        "Sonar - Microphone must NOT double-highlight when dedicated physical mic '{}' is active",
                        nova7_mic.name
                    );

                    engine
                        .switch_button_device(&s_mic.id, &s_mic.name, EndpointDirection::Input)
                        .expect("Single-click Sonar - Microphone switch should succeed");
                    assert!(
                        engine.is_device_active(&s_mic.id, EndpointDirection::Input),
                        "Sonar - Microphone must be active after clicking it"
                    );
                    assert!(
                        !engine.is_device_active(&nova7_mic.id, EndpointDirection::Input),
                        "Dedicated physical mic '{}' must NOT double-highlight when Sonar - Microphone is active",
                        nova7_mic.name
                    );
                }
            } else {
                let current_in_id = orig_default_in.as_deref().unwrap_or("");
                let target_in = physical_inputs
                    .iter()
                    .find(|ep| ep.id != current_in_id)
                    .unwrap();

                engine
                    .switch_button_device(&target_in.id, &target_in.name, EndpointDirection::Input)
                    .expect("Fallback physical mic switch should succeed");
                assert!(engine.is_device_active(&target_in.id, EndpointDirection::Input));
                assert_eq!(
                    engine.snapshot.default_input_id.as_deref(),
                    Some(target_in.id.as_str())
                );
                assert_eq!(
                    engine.snapshot.default_input_comm_id.as_deref(),
                    Some(target_in.id.as_str())
                );
            }
        }

        // Explicitly restore exact original Windows defaults and Sonar redirections and verify
        drop(guard);
        engine.refresh();
        assert_eq!(
            engine.snapshot().default_output_id,
            orig_default_out,
            "Exact original Windows default output must be restored after test"
        );
        assert_eq!(
            engine.snapshot().default_input_id,
            orig_default_in,
            "Exact original Windows default input must be restored after test"
        );
    }

    #[test]
    fn test_com_cache_reuse_and_heal_stale_button_ids() {
        let mut engine = AudioEngine::new().expect("AudioEngine init failed");
        let Some(first_out) = engine.snapshot.outputs.first().cloned() else {
            return;
        };

        // Query peak and volume twice; verify COM handle cache populated and reused
        let _vol1 = engine.get_device_volume(&first_out.id);
        let _peak1 = engine.get_device_peak_level(&first_out.id, EndpointDirection::Output);
        let _vol2 = engine.get_device_volume(&first_out.id);
        let _peak2 = engine.get_device_peak_level(&first_out.id, EndpointDirection::Output);
        assert!(
            engine.com_cache.borrow().contains_key(&first_out.id),
            "COM handle cache must store activated endpoint handles for '{}'",
            first_out.name
        );

        // Simulate a stale USB GUID on a configured button whose title matches `first_out.name`
        let mut buttons = vec![crate::config::ButtonConfig {
            id: "test-btn".to_string(),
            title: first_out.name.clone(),
            device_id: "{0.0.0.00000000}.{deadbeef-0000-0000-0000-000000000000}".to_string(),
            direction: EndpointDirection::Output,
            color_hex: "#2563EB".to_string(),
            icon: crate::config::IconSource::Preset(crate::config::PresetIcon::Speakers),
            badge_enabled: false,
            badge_number: 1,
            show_label: true,
            auto_switch_on_connect: false,
        }];
        let healed = engine.heal_stale_button_ids(&mut buttons);
        assert!(healed, "Stale button device_id should be auto-healed by matching friendly name");
        assert_eq!(buttons[0].device_id, first_out.id);

        // Refresh retains active endpoints in COM cache without dropping live COM handles
        engine.refresh();
        assert!(engine.com_cache.borrow().contains_key(&first_out.id));

        // Benchmark 60 simulated UI frames of poll_updates + mute/active/peak queries
        let start = Instant::now();
        for _ in 0..60 {
            let _ = engine.poll_updates();
            let _ = engine.are_outputs_muted();
            let _ = engine.are_inputs_muted();
            for ep in engine.snapshot.outputs.iter().chain(engine.snapshot.inputs.iter()) {
                let _ = engine.is_device_active(&ep.id, ep.direction);
                let _ = engine.is_device_muted(&ep.id, ep.direction);
                let _ = engine.get_device_peak_level(&ep.id, ep.direction);
            }
        }
        let elapsed_60_frames = start.elapsed();
        println!(
            "60 simulated UI audio frames took {:?} ({:.3} ms/frame)",
            elapsed_60_frames,
            elapsed_60_frames.as_secs_f64() * 1000.0 / 60.0
        );
        assert!(
            elapsed_60_frames < Duration::from_millis(50),
            "60 UI frames of audio queries must complete in < 50ms, took {:?}",
            elapsed_60_frames
        );
    }

    #[test]
    fn test_unplugged_device_click_short_circuits_cleanly() {
        let mut engine = AudioEngine::new().expect("AudioEngine init failed");
        let orig_default_out = engine.snapshot().default_output_id.clone();
        let orig_sonar = engine.sonar_state().cloned();

        let result = engine.switch_button_device(
            "{0.0.0.00000000}.{deadbeef-1111-2222-3333-444455556666}",
            "Unplugged Test Speaker XYZ",
            EndpointDirection::Output,
        );
        assert!(
            result.is_err(),
            "Clicking a disconnected/unplugged device must return Err without touching Sonar or Windows defaults"
        );
        assert_eq!(engine.snapshot().default_output_id, orig_default_out);
        assert_eq!(engine.sonar_state().cloned(), orig_sonar);
    }
}
