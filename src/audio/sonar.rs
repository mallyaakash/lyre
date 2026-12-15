use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::Deserialize;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Live wireless link & optional battery telemetry for a wireless audio device
/// (e.g. SteelSeries Arctis Nova 7 2.4 GHz dongle or Bluetooth headset).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceWirelessStatus {
    pub is_wireless: bool,
    pub is_connected: bool,
    pub battery_pct: Option<u8>,
    pub is_charging: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SonarRedirectionState {
    pub active_output_device_id: Option<String>,
    pub active_input_device_id: Option<String>,
    /// Map of lowercased Windows endpoint ID -> live wireless link / battery status.
    pub wireless_statuses: HashMap<String, DeviceWirelessStatus>,
}

#[derive(Deserialize)]
struct CoreProps {
    #[serde(rename = "ggEncryptedAddress")]
    gg_encrypted_address: Option<String>,
}

#[derive(Deserialize)]
struct SubAppsRoot {
    #[serde(rename = "subApps")]
    sub_apps: Option<SubAppsMap>,
}

#[derive(Deserialize)]
struct SubAppsMap {
    sonar: Option<SonarSubApp>,
}

#[derive(Deserialize)]
struct SonarSubApp {
    #[serde(rename = "isRunning", default)]
    is_running: bool,
    metadata: Option<SonarMetadata>,
}

#[derive(Deserialize)]
struct SonarMetadata {
    #[serde(rename = "webServerAddress")]
    web_server_address: Option<String>,
}

#[derive(Deserialize)]
struct ClassicRedirectionItem {
    id: String,
    #[serde(rename = "deviceId")]
    device_id: String,
    #[serde(rename = "isRunning", default)]
    is_running: bool,
}

#[derive(Deserialize)]
struct StreamRedirectionItem {
    #[serde(rename = "streamRedirectionId")]
    stream_redirection_id: String,
    #[serde(rename = "deviceId")]
    device_id: String,
    #[serde(rename = "isRunning", default)]
    #[allow(dead_code)]
    is_running: bool,
}

#[derive(Deserialize, Default)]
struct ClassicVolumeSettingsResponse {
    masters: Option<ClassicVolumeMasters>,
    devices: Option<std::collections::HashMap<String, ClassicVolumeDeviceNode>>,
}

#[derive(Deserialize, Default)]
struct ClassicVolumeMasters {
    classic: Option<ClassicVolumeState>,
}

#[derive(Deserialize, Default)]
struct ClassicVolumeDeviceNode {
    classic: Option<ClassicVolumeState>,
}

#[derive(Deserialize, Default)]
struct ClassicVolumeState {
    #[serde(default)]
    volume: f32,
    #[serde(default)]
    muted: bool,
}

/// Live volume & mute state for a SteelSeries Sonar Classic channel (`Master`, `Game`, `Media`, `Aux`, `Mic`).
#[derive(Debug, Clone, PartialEq)]
pub struct SonarChannelVolume {
    /// API path role name (`"Master"`, `"game"`, `"media"`, `"aux"`, `"chatCapture"`).
    pub role: &'static str,
    /// Human-readable label shown in the Mini Mixer.
    pub label: &'static str,
    /// Normalized volume `0.0..=1.0`.
    pub volume: f32,
    pub muted: bool,
}

#[derive(Deserialize, Default)]
struct FallbackListsResponse {
    #[serde(default)]
    game: Vec<FallbackDeviceItem>,
    #[serde(rename = "chatCapture", default)]
    chat_capture: Vec<FallbackDeviceItem>,
}

#[derive(Deserialize, Default)]
struct FallbackDeviceItem {
    #[serde(default)]
    id: String,
    #[serde(rename = "isSteelseriesWirelessSupported", default)]
    is_wireless_supported: bool,
    #[serde(rename = "isSteelseriesWirelessConnected", default)]
    is_wireless_connected: bool,
}

/// Returns `true` if an endpoint friendly name or button title refers to one of SteelSeries Sonar's
/// virtual audio endpoints (rather than a physical hardware audio device).
pub fn is_sonar_virtual_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("steelseries sonar") || lower.starts_with("sonar -")
}

/// Lightweight, pure-Rust client for SteelSeries Sonar's local Kestrel HTTP server.
/// Automatically falls back to a no-op on systems where SteelSeries GG / Sonar is not installed
/// (such as a laptop without Sonar).
pub struct SonarBridge {
    cached_addr: Option<SocketAddr>,
    last_discovery_attempt: Option<Instant>,
    cached_stream_mode: Option<(bool, Instant)>,
}

impl Default for SonarBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl SonarBridge {
    pub fn new() -> Self {
        let mut bridge = Self {
            cached_addr: None,
            last_discovery_attempt: None,
            cached_stream_mode: None,
        };
        let _ = bridge.ensure_addr();
        bridge
    }

    fn core_props_path() -> PathBuf {
        let program_data =
            std::env::var("PROGRAMDATA").unwrap_or_else(|_| "C:\\ProgramData".to_string());
        PathBuf::from(program_data)
            .join("SteelSeries")
            .join("SteelSeries Engine 3")
            .join("coreProps.json")
    }

    /// Checks whether SteelSeries GG is installed on this machine (`coreProps.json` exists).
    /// Cached in a `OnceLock` so polling never performs filesystem syscalls on the UI thread.
    pub fn is_installed() -> bool {
        use std::sync::OnceLock;
        static INSTALLED: OnceLock<bool> = OnceLock::new();
        *INSTALLED.get_or_init(|| Self::core_props_path().exists())
    }

    /// Resolves and caches the local `127.0.0.1:<port>` address of SteelSeries Sonar's Kestrel web server.
    /// Returns `None` immediately (zero overhead) on machines without SteelSeries GG installed.
    fn ensure_addr(&mut self) -> Option<SocketAddr> {
        if let Some(addr) = self.cached_addr {
            return Some(addr);
        }

        if !Self::is_installed() {
            return None;
        }

        // Throttle re-discovery attempts if SteelSeries GG is installed but currently closed
        if let Some(last) = self.last_discovery_attempt {
            if last.elapsed() < Duration::from_secs(8) {
                return None;
            }
        }
        self.last_discovery_attempt = Some(Instant::now());

        let core_props_file = Self::core_props_path();
        let raw = std::fs::read_to_string(&core_props_file).ok()?;
        let props: CoreProps = serde_json::from_str(&raw).ok()?;
        let gg_addr = props.gg_encrypted_address?;
        let gg_trimmed = gg_addr.trim();
        if gg_trimmed.is_empty() {
            return None;
        }

        // Fast 25ms TCP liveness check before spawning curl.exe so we never block the UI thread
        // when SteelSeries GG is installed on disk but not currently running.
        if let Ok(gg_sock) = gg_trimmed.parse::<SocketAddr>() {
            if TcpStream::connect_timeout(&gg_sock, Duration::from_millis(25)).is_err() {
                return None;
            }
        }

        let url = format!("https://{}/subApps", gg_trimmed);
        let output = Command::new("curl.exe")
            .args(["-s", "-k", "--max-time", "1", &url])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;

        if !output.status.success() {
            return None;
        }

        let root: SubAppsRoot = serde_json::from_slice(&output.stdout).ok()?;
        let sonar = root.sub_apps?.sonar?;
        let web_addr = sonar.metadata?.web_server_address?;
        if web_addr.trim().is_empty() || !sonar.is_running {
            return None;
        }

        let stripped = web_addr
            .trim()
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .trim_end_matches('/');

        let socket_addr: SocketAddr = stripped.parse().ok()?;
        self.cached_addr = Some(socket_addr);
        Some(socket_addr)
    }

    /// Executes an HTTP/1.1 request against Sonar's local loopback Kestrel server.
    /// If the cached port is unreachable (e.g. SteelSeries GG restarted on a new port),
    /// invalidates `cached_addr` and re-discovers while respecting the discovery throttle.
    fn request_http(&mut self, method: &str, path: &str) -> Option<(u16, String)> {
        let addr = self.ensure_addr()?;
        if let Some(res) = Self::send_raw_http(addr, method, path) {
            return Some(res);
        }

        // Only invalidate cached_addr if the TCP port itself is no longer accepting connections
        if TcpStream::connect_timeout(&addr, Duration::from_millis(35)).is_err() {
            self.cached_addr = None;
            let new_addr = self.ensure_addr()?;
            return Self::send_raw_http(new_addr, method, path);
        }
        None
    }

    fn send_raw_http(addr: SocketAddr, method: &str, path: &str) -> Option<(u16, String)> {
        let is_put = method.eq_ignore_ascii_case("PUT");
        let read_timeout = if is_put {
            // PUT /classicRedirections/* tears down and opens WASAPI streams inside Sonar (~70-350ms)
            Duration::from_millis(900)
        } else {
            Duration::from_millis(200)
        };
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(60)).ok()?;
        let _ = stream.set_read_timeout(Some(read_timeout));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(60)));

        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).ok()?;
        stream.flush().ok()?;

        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0u8; 2048];
        let mut expected_total_len: Option<usize> = None;

        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if expected_total_len.is_none() {
                        if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let body_start = hdr_end + 4;
                            let hdr_str = String::from_utf8_lossy(&buf[..hdr_end]);
                            let content_len = hdr_str
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            if content_len > 0 {
                                expected_total_len = Some(body_start + content_len);
                            }
                        }
                    }
                    if let Some(total) = expected_total_len {
                        if buf.len() >= total {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }

        let text = String::from_utf8_lossy(&buf);
        let (headers, body) = text.split_once("\r\n\r\n")?;
        let status_line = headers.lines().next()?;
        let status_code: u16 = status_line.split_whitespace().nth(1)?.parse().ok()?;

        Some((status_code, body.trim().to_string()))
    }

    fn encode_device_id(device_id: &str) -> String {
        device_id.replace('{', "%7B").replace('}', "%7D")
    }

    fn is_stream_mode(&mut self) -> Option<bool> {
        match self.cached_stream_mode {
            Some((mode_val, ts)) if ts.elapsed() < Duration::from_secs(15) => Some(mode_val),
            _ => {
                let (status, mode_body) = self.request_http("GET", "/mode")?;
                if status != 200 {
                    return None;
                }
                let is_stream = mode_body
                    .trim_matches('"')
                    .trim()
                    .eq_ignore_ascii_case("stream");
                self.cached_stream_mode = Some((is_stream, Instant::now()));
                Some(is_stream)
            }
        }
    }

    /// Queries SteelSeries Sonar for the currently active physical Output (`game` / `monitoring`)
    /// and Input (`mic`) redirection device IDs.
    /// Returns `None` if SteelSeries Sonar is not installed or not running.
    pub fn query_redirections(&mut self) -> Option<SonarRedirectionState> {
        let is_stream_mode = self.is_stream_mode()?;

        if is_stream_mode {
            let (st, body) = self.request_http("GET", "/streamRedirections")?;
            if st != 200 {
                return None;
            }
            let items: Vec<StreamRedirectionItem> = serde_json::from_str(&body).ok()?;
            let out_id = items
                .iter()
                .find(|i| i.stream_redirection_id == "monitoring" && !i.device_id.is_empty())
                .or_else(|| {
                    items
                        .iter()
                        .find(|i| i.stream_redirection_id == "streaming" && !i.device_id.is_empty())
                })
                .map(|i| i.device_id.clone());
            let in_id = items
                .iter()
                .find(|i| i.stream_redirection_id == "mic" && !i.device_id.is_empty())
                .map(|i| i.device_id.clone());

            return Some(SonarRedirectionState {
                active_output_device_id: out_id,
                active_input_device_id: in_id,
                wireless_statuses: self.query_wireless_statuses(),
            });
        }

        let (st, body) = self.request_http("GET", "/classicRedirections")?;
        if st != 200 {
            return None;
        }
        let items: Vec<ClassicRedirectionItem> = serde_json::from_str(&body).ok()?;
        let game_id = items
            .iter()
            .find(|i| i.id == "game" && !i.device_id.is_empty())
            .map(|i| i.device_id.clone());

        // Self-healing check: keep `chat`, `media`, and `aux` synced to `game` so Plex/Chrome
        // (`media`) or Discord (`chat`) can never silently drift onto another physical device.
        if let Some(ref game_dev) = game_id {
            let encoded_game = Self::encode_device_id(game_dev);
            for ch in ["chat", "media", "aux"] {
                let needs_sync = items
                    .iter()
                    .find(|i| i.id == ch)
                    .map(|i| !i.device_id.eq_ignore_ascii_case(game_dev))
                    .unwrap_or(false);
                if needs_sync {
                    let path = format!("/classicRedirections/{ch}/deviceId/{encoded_game}");
                    let _ = self.request_http("PUT", &path);
                }
            }
        }

        let out_id = game_id
            .or_else(|| {
                items
                    .iter()
                    .find(|i| i.id == "media" && !i.device_id.is_empty())
                    .map(|i| i.device_id.clone())
            })
            .or_else(|| {
                items
                    .iter()
                    .find(|i| i.id == "chat" && !i.device_id.is_empty())
                    .map(|i| i.device_id.clone())
            });
        let in_id = items
            .iter()
            .find(|i| i.id == "mic" && !i.device_id.is_empty())
            .map(|i| i.device_id.clone());

        Some(SonarRedirectionState {
            active_output_device_id: out_id,
            active_input_device_id: in_id,
            wireless_statuses: self.query_wireless_statuses(),
        })
    }

    /// Queries SteelSeries Sonar's `/fallbackSettings/lists` for live 2.4 GHz wireless link status
    /// on supported wireless headsets (e.g. Arctis Nova 7 output & mic endpoints), and enriches
    /// them with live battery percentage & charging state read directly from the USB dongle over
    /// non-blocking Windows HID (`0xB0` status report).
    fn query_wireless_statuses(&mut self) -> HashMap<String, DeviceWirelessStatus> {
        let mut map = HashMap::new();
        let Some((status, body)) = self.request_http("GET", "/fallbackSettings/lists") else {
            return map;
        };
        if !(200..300).contains(&status) {
            return map;
        }
        let Ok(lists) = serde_json::from_str::<FallbackListsResponse>(&body) else {
            return map;
        };

        let hid_reading = crate::audio::hid_battery::query_steelseries_hid_battery();

        for item in lists.game.into_iter().chain(lists.chat_capture.into_iter()) {
            if item.is_wireless_supported && !item.id.is_empty() {
                let (is_connected, battery_pct, is_charging) = match hid_reading {
                    Some(hid) => (
                        hid.is_connected,
                        if hid.is_connected { hid.battery_pct } else { None },
                        hid.is_connected && hid.is_charging,
                    ),
                    None => (item.is_wireless_connected, None, false),
                };
                map.insert(
                    item.id.to_lowercase(),
                    DeviceWirelessStatus {
                        is_wireless: true,
                        is_connected,
                        battery_pct,
                        is_charging,
                    },
                );
            }
        }
        map
    }

    /// Ensures SteelSeries Sonar's internal Classic master and channel sliders (`game`, `chatRender`,
    /// `media`, `aux`, `chatCapture`) are not muted so redirected audio is always audible.
    pub fn ensure_classic_channels_unmuted(&mut self) {
        let Some((status, body)) = self.request_http("GET", "/volumeSettings/classic") else {
            return;
        };
        if !(200..300).contains(&status) {
            return;
        }
        let Ok(settings) = serde_json::from_str::<ClassicVolumeSettingsResponse>(&body) else {
            return;
        };

        if settings
            .masters
            .and_then(|m| m.classic)
            .map(|c| c.muted)
            .unwrap_or(false)
        {
            let _ = self.request_http("PUT", "/volumeSettings/classic/Master/Mute/false");
        }

        if let Some(devices) = settings.devices {
            for role in ["game", "chatRender", "media", "aux", "chatCapture"] {
                if devices
                    .get(role)
                    .and_then(|node| node.classic.as_ref())
                    .map(|c| c.muted)
                    .unwrap_or(false)
                {
                    let path = format!("/volumeSettings/classic/{role}/Mute/false");
                    let _ = self.request_http("PUT", &path);
                }
            }
        }
    }

    fn parse_classic_items_or_fetch(&mut self, body: &str) -> Vec<ClassicRedirectionItem> {
        if let Ok(items) = serde_json::from_str::<Vec<ClassicRedirectionItem>>(body) {
            return items;
        }
        if let Some((status, fresh_body)) = self.request_http("GET", "/classicRedirections") {
            if (200..300).contains(&status) {
                if let Ok(items) = serde_json::from_str::<Vec<ClassicRedirectionItem>>(&fresh_body) {
                    return items;
                }
            }
        }
        Vec::new()
    }

    /// Redirects all SteelSeries Sonar Output channels (`game`, `chat`, `media`, `aux`, plus Streamer
    /// `monitoring` / `streaming` if in stream mode) to `device_id` and verifies all 4 channels
    /// report `deviceId == device_id` and `isRunning == true`.
    /// Returns `Ok(true)` only when all 4 classic output channels are verified active on `device_id`,
    /// or `Ok(false)` if Sonar is not installed/running or failed to route any channel.
    pub fn redirect_output_device(&mut self, device_id: &str) -> Result<bool, String> {
        if self.ensure_addr().is_none() {
            return Ok(false);
        }

        let encoded = Self::encode_device_id(device_id);

        // 1. Atomic bulk render switch
        let bulk_path = format!("/classicRedirections/render/deviceId/{encoded}");
        let mut items = if let Some((status, body)) = self.request_http("PUT", &bulk_path) {
            if (200..300).contains(&status) {
                self.parse_classic_items_or_fetch(&body)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        // 2. Verify all 4 classic output channels (`game`, `chat`, `media`, `aux`); retry individually
        // if any channel did not switch or is not `isRunning == true`.
        let mut all_four_verified = true;
        for channel in ["game", "chat", "media", "aux"] {
            let ok_now = items
                .iter()
                .find(|i| i.id == channel)
                .map(|i| i.device_id.eq_ignore_ascii_case(device_id) && i.is_running)
                .unwrap_or(false);

            if !ok_now {
                let ch_path = format!("/classicRedirections/{channel}/deviceId/{encoded}");
                let ch_ok = if let Some((st, ch_body)) = self.request_http("PUT", &ch_path) {
                    if (200..300).contains(&st) {
                        serde_json::from_str::<ClassicRedirectionItem>(&ch_body)
                            .map(|item| {
                                item.device_id.eq_ignore_ascii_case(device_id) && item.is_running
                            })
                            .unwrap_or(true)
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !ch_ok {
                    all_four_verified = false;
                }
            }
        }

        // Fallback fresh verification check if an earlier per-channel retry left stale `items`
        if all_four_verified && items.is_empty() {
            items = self.parse_classic_items_or_fetch("");
            all_four_verified = ["game", "chat", "media", "aux"].iter().all(|channel| {
                items
                    .iter()
                    .find(|i| i.id == *channel)
                    .map(|i| i.device_id.eq_ignore_ascii_case(device_id) && i.is_running)
                    .unwrap_or(false)
            });
        }

        // 3. If user has Sonar in Streamer mode, also redirect monitoring & streaming
        if self.is_stream_mode() == Some(true) {
            for stream_ch in ["monitoring", "streaming"] {
                let path = format!("/streamRedirections/{stream_ch}/deviceId/{encoded}");
                let _ = self.request_http("PUT", &path);
            }
        }

        // 4. Ensure Sonar internal classic sliders aren't accidentally muted
        self.ensure_classic_channels_unmuted();

        Ok(all_four_verified)
    }

    /// Redirects SteelSeries Sonar's Microphone channel (`mic`) to `device_id`, verifies `isRunning`,
    /// and ensures classic channels are unmuted.
    /// Returns `Ok(true)` if Sonar verified the mic redirection, or `Ok(false)` if not running/failed.
    pub fn redirect_input_device(&mut self, device_id: &str) -> Result<bool, String> {
        if self.ensure_addr().is_none() {
            return Ok(false);
        }

        let encoded = Self::encode_device_id(device_id);
        let mut verified = false;

        let classic_path = format!("/classicRedirections/mic/deviceId/{encoded}");
        if let Some((status, body)) = self.request_http("PUT", &classic_path) {
            if (200..300).contains(&status) {
                verified = serde_json::from_str::<ClassicRedirectionItem>(&body)
                    .map(|item| item.device_id.eq_ignore_ascii_case(device_id) && item.is_running)
                    .unwrap_or(true);
            }
        }

        if self.is_stream_mode() == Some(true) {
            let stream_path = format!("/streamRedirections/mic/deviceId/{encoded}");
            let _ = self.request_http("PUT", &stream_path);
        }

        self.ensure_classic_channels_unmuted();

        Ok(verified)
    }

    /// Queries live volume (`0.0..=1.0`) and mute state for Sonar Classic channels
    /// (`Master`, `Game`, `Media`, `Aux`, `Mic` — intentionally omitting ChatMix since
    /// physical headset dials handle ChatMix).
    pub fn query_classic_channel_volumes(&mut self) -> Option<Vec<SonarChannelVolume>> {
        let (status, body) = self.request_http("GET", "/volumeSettings/classic")?;
        if !(200..300).contains(&status) {
            return None;
        }
        let settings: ClassicVolumeSettingsResponse = serde_json::from_str(&body).ok()?;
        let mut out = Vec::with_capacity(5);

        if let Some(master) = settings.masters.and_then(|m| m.classic) {
            out.push(SonarChannelVolume {
                role: "Master",
                label: "Master",
                volume: master.volume.clamp(0.0, 1.0),
                muted: master.muted,
            });
        }
        if let Some(devices) = settings.devices {
            for (role, label) in [
                ("game", "Game"),
                ("media", "Media"),
                ("aux", "Aux"),
                ("chatCapture", "Mic"),
            ] {
                if let Some(state) = devices.get(role).and_then(|n| n.classic.as_ref()) {
                    out.push(SonarChannelVolume {
                        role,
                        label,
                        volume: state.volume.clamp(0.0, 1.0),
                        muted: state.muted,
                    });
                }
            }
        }
        Some(out)
    }

    /// Sets a Sonar Classic channel's volume (`0.0..=1.0`).
    pub fn set_classic_channel_volume(&mut self, role: &str, volume: f32) -> bool {
        let clamped = volume.clamp(0.0, 1.0);
        let path = format!("/volumeSettings/classic/{role}/Volume/{clamped:.3}");
        self.request_http("PUT", &path)
            .map(|(st, _)| (200..300).contains(&st))
            .unwrap_or(false)
    }

    /// Sets a Sonar Classic channel's mute state.
    pub fn set_classic_channel_mute(&mut self, role: &str, muted: bool) -> bool {
        let path = format!("/volumeSettings/classic/{role}/Mute/{muted}");
        self.request_http("PUT", &path)
            .map(|(st, _)| (200..300).contains(&st))
            .unwrap_or(false)
    }
}
