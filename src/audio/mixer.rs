//! Real-time per-app Windows CoreAudio Session Mixer (`IAudioSessionManager2`) across all
//! active Render endpoints (captures apps routed through SteelSeries Sonar virtual channels
//! as well as direct physical outputs).

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};

use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2,
    IAudioSessionEnumerator, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

/// A single Windows application audio session displayed in Lyre's Mini Mixer.
/// Multi-process apps (e.g. Discord, Steam) are merged into one row with all their `pids`.
#[derive(Debug, Clone)]
pub struct AppAudioSession {
    pub pids: Vec<u32>,
    pub name: String,
    pub exe_path: Option<String>,
    pub volume: f32,
    pub muted: bool,
    pub peak: f32,
    pub is_active: bool,
}

/// Enumerates non-expired Windows audio sessions across all active Render endpoints,
/// grouped and deduplicated by application (so multi-process apps like Discord or Steam
/// appear once cleanly and control all of their audio subprocesses together).
pub fn enumerate_app_audio_sessions(enumerator: &IMMDeviceEnumerator) -> Vec<AppAudioSession> {
    let mut by_app: HashMap<String, AppAudioSession> = HashMap::new();

    unsafe {
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return Vec::new();
        };
        let count = collection.GetCount().unwrap_or(0);

        for dev_idx in 0..count {
            let Ok(device) = collection.Item(dev_idx) else {
                continue;
            };
            let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(session_enum): Result<IAudioSessionEnumerator, _> = mgr.GetSessionEnumerator()
            else {
                continue;
            };
            let sess_count = session_enum.GetCount().unwrap_or(0);

            for s_idx in 0..sess_count {
                let Ok(ctrl) = session_enum.GetSession(s_idx) else {
                    continue;
                };
                let state = ctrl.GetState().unwrap_or(AudioSessionStateExpired);
                if state == AudioSessionStateExpired {
                    continue;
                }
                let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                // IsSystemSoundsSession returns S_OK (0) for System Sounds and S_FALSE (1) for
                // normal apps. Both have HRESULT >= 0, so `.is_ok()` is true for EVERY session!
                let is_system_sounds = ctrl2.IsSystemSoundsSession() == S_OK;
                let pid = if is_system_sounds {
                    0
                } else {
                    ctrl2.GetProcessId().unwrap_or(0)
                };

                // Skip Lyre itself if it ever registers a loopback/silent session
                if pid == std::process::id() {
                    continue;
                }

                let Ok(vol_iface) = ctrl.cast::<ISimpleAudioVolume>() else {
                    continue;
                };
                let volume = vol_iface.GetMasterVolume().unwrap_or(1.0).clamp(0.0, 1.0);
                let muted = vol_iface.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                let peak = ctrl
                    .cast::<IAudioMeterInformation>()
                    .ok()
                    .and_then(|m| m.GetPeakValue().ok())
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                let is_active = state == AudioSessionStateActive || peak > 0.005;

                let (name, exe_path) = if is_system_sounds || pid == 0 {
                    ("System Sounds".to_string(), None)
                } else if let Some((pretty, path)) = resolve_process_name_and_path(pid) {
                    (pretty, Some(path))
                } else {
                    let fallback = ctrl
                        .GetDisplayName()
                        .ok()
                        .and_then(|pw| pw.to_string().ok())
                        .filter(|s| !s.trim().is_empty() && !s.starts_with('@'))
                        .unwrap_or_else(|| format!("App ({})", pid));
                    (fallback, None)
                };

                // Skip SteelSeries internal background audio host helpers to keep the mixer clean
                let lower = name.to_lowercase();
                if lower.contains("steelseriessonar") || lower.contains("audiodg") {
                    continue;
                }

                let group_key = if is_system_sounds || pid == 0 {
                    "__system_sounds__".to_string()
                } else {
                    lower
                };

                by_app
                    .entry(group_key)
                    .and_modify(|existing| {
                        if !existing.pids.contains(&pid) {
                            existing.pids.push(pid);
                        }
                        existing.is_active |= is_active;
                        if peak > existing.peak {
                            existing.peak = peak;
                        }
                        if existing.exe_path.is_none() {
                            existing.exe_path = exe_path.clone();
                        }
                        if is_active {
                            existing.volume = volume;
                            existing.muted = muted;
                        }
                    })
                    .or_insert(AppAudioSession {
                        pids: vec![pid],
                        name,
                        exe_path,
                        volume,
                        muted,
                        peak,
                        is_active,
                    });
            }
        }
    }

    let mut list: Vec<AppAudioSession> = by_app.into_values().collect();
    list.sort_by(|a, b| {
        let a_sys = a.pids.first().copied() == Some(0);
        let b_sys = b.pids.first().copied() == Some(0);
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a_sys.cmp(&b_sys)) // keep System Sounds near the bottom
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    list
}

/// Sets the master volume (`0.0..=1.0`) for all audio sessions belonging to `target_pids` across
/// all active Render endpoints.
pub fn set_app_session_volume(
    enumerator: &IMMDeviceEnumerator,
    target_pids: &[u32],
    volume: f32,
) -> Result<(), String> {
    let clamped = volume.clamp(0.0, 1.0);
    for_each_pid_session(enumerator, target_pids, |vol| unsafe {
        let _ = vol.SetMasterVolume(clamped, std::ptr::null());
    });
    Ok(())
}

/// Sets the mute state for all audio sessions belonging to `target_pids` across all active Render endpoints.
pub fn set_app_session_mute(
    enumerator: &IMMDeviceEnumerator,
    target_pids: &[u32],
    muted: bool,
) -> Result<(), String> {
    for_each_pid_session(enumerator, target_pids, |vol| unsafe {
        let _ = vol.SetMute(muted, std::ptr::null());
    });
    Ok(())
}

fn for_each_pid_session<F>(enumerator: &IMMDeviceEnumerator, target_pids: &[u32], mut f: F)
where
    F: FnMut(&ISimpleAudioVolume),
{
    unsafe {
        let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
            return;
        };
        let count = collection.GetCount().unwrap_or(0);
        for dev_idx in 0..count {
            let Ok(device) = collection.Item(dev_idx) else {
                continue;
            };
            let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(session_enum) = mgr.GetSessionEnumerator() else {
                continue;
            };
            let sess_count = session_enum.GetCount().unwrap_or(0);
            for s_idx in 0..sess_count {
                let Ok(ctrl) = session_enum.GetSession(s_idx) else {
                    continue;
                };
                let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let is_sys = ctrl2.IsSystemSoundsSession() == S_OK;
                let pid = if is_sys {
                    0
                } else {
                    ctrl2.GetProcessId().unwrap_or(0)
                };
                if target_pids.contains(&pid) {
                    if let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() {
                        f(&vol);
                    }
                }
            }
        }
    }
}

fn resolve_process_name_and_path(pid: u32) -> Option<(String, String)> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = std::path::Path::new(&path)
            .file_stem()?
            .to_string_lossy()
            .to_string();
        Some((beautify_process_name(&stem), path))
    }
}

/// Extracts the primary 32x32 RGBA icon embedded in a Windows `.exe` via `ExtractIconExW` + `GetDIBits`.
/// Returns `(rgba_bytes, width, height)` ready for `egui::ColorImage::from_rgba_unmultiplied`.
pub fn extract_exe_icon_rgba(exe_path: &str) -> Option<(Vec<u8>, usize, usize)> {
    unsafe {
        let wide_path = HSTRING::from(exe_path);
        let mut hicon = HICON::default();
        let count = ExtractIconExW(&wide_path, 0, Some(&mut hicon), None, 1);
        if count == 0 || hicon.0.is_null() {
            return None;
        }

        let result = hicon_to_rgba(hicon);
        let _ = DestroyIcon(hicon);
        result
    }
}

unsafe fn hicon_to_rgba(hicon: HICON) -> Option<(Vec<u8>, usize, usize)> {
    let mut info: ICONINFO = zeroed();
    if GetIconInfo(hicon, &mut info).is_err() {
        return None;
    }

    let mut bmp: BITMAP = zeroed();
    let has_color = !info.hbmColor.0.is_null()
        && GetObjectW(
            info.hbmColor,
            size_of::<BITMAP>() as i32,
            Some(&mut bmp as *mut _ as *mut c_void),
        ) != 0;

    let out = if has_color && bmp.bmWidth > 0 && bmp.bmHeight > 0 {
        let w = bmp.bmWidth as usize;
        let h = bmp.bmHeight as usize;
        let hdc = GetDC(None);

        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = bmp.bmWidth;
        bi.bmiHeader.biHeight = -bmp.bmHeight; // top-down DIB
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;

        let mut pixels = vec![0u8; w * h * 4];
        let lines = GetDIBits(
            hdc,
            info.hbmColor,
            0,
            bmp.bmHeight as u32,
            Some(pixels.as_mut_ptr() as *mut c_void),
            &mut bi,
            DIB_RGB_COLORS,
        );

        let mut any_alpha = false;
        for px in pixels.chunks_exact_mut(4) {
            px.swap(0, 2); // BGRA -> RGBA
            if px[3] != 0 {
                any_alpha = true;
            }
        }

        // Legacy icons with 0 alpha channel rely on the monochrome AND mask bitmap
        if !any_alpha && !info.hbmMask.0.is_null() {
            let mut mask_pixels = vec![0u8; w * h * 4];
            let mask_lines = GetDIBits(
                hdc,
                info.hbmMask,
                0,
                bmp.bmHeight as u32,
                Some(mask_pixels.as_mut_ptr() as *mut c_void),
                &mut bi,
                DIB_RGB_COLORS,
            );
            if mask_lines > 0 {
                for (px, m) in pixels.chunks_exact_mut(4).zip(mask_pixels.chunks_exact(4)) {
                    px[3] = if m[0] == 0 { 255 } else { 0 };
                }
            }
        }

        let _ = ReleaseDC(None, hdc);
        if lines > 0 {
            Some((pixels, w, h))
        } else {
            None
        }
    } else {
        None
    };

    if !info.hbmColor.0.is_null() {
        let _ = DeleteObject(info.hbmColor);
    }
    if !info.hbmMask.0.is_null() {
        let _ = DeleteObject(info.hbmMask);
    }
    out
}

fn beautify_process_name(raw: &str) -> String {
    match raw.to_lowercase().as_str() {
        "chrome" => "Google Chrome".to_string(),
        "msedge" => "Microsoft Edge".to_string(),
        "firefox" => "Firefox".to_string(),
        "brave" => "Brave".to_string(),
        "discord" => "Discord".to_string(),
        "spotify" => "Spotify".to_string(),
        "plex" | "plexamp" => "Plex".to_string(),
        "vlc" => "VLC".to_string(),
        "steamwebhelper" | "steam" => "Steam".to_string(),
        "obs64" | "obs32" => "OBS Studio".to_string(),
        "whatsapp.root" | "whatsapp" => "WhatsApp".to_string(),
        "dota2" => "Dota 2".to_string(),
        "msedgewebview2" => "Edge WebView2".to_string(),
        "steelseriesggclient" => "SteelSeries GG".to_string(),
        _ => {
            let mut chars = raw.chars();
            match chars.next() {
                None => raw.to_string(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::S_FALSE;
    use windows::Win32::Media::Audio::MMDeviceEnumerator;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    #[test]
    fn system_sounds_hresult_check_distinguishes_s_ok_from_s_false() {
        assert!(S_OK == S_OK);
        assert!(S_FALSE != S_OK);
        // Confirm why `.is_ok()` was a bug: S_FALSE is a non-negative HRESULT.
        assert!(S_FALSE.is_ok());
    }

    #[test]
    fn enumerate_app_audio_sessions_returns_valid_entries() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .expect("MMDeviceEnumerator");
            let sessions = enumerate_app_audio_sessions(&enumerator);
            let mut seen_names = std::collections::HashSet::new();
            for s in &sessions {
                println!(
                    "  Session: pids={:?} name='{}' active={} vol={:.0}% muted={} icon={}",
                    s.pids,
                    s.name,
                    s.is_active,
                    s.volume * 100.0,
                    s.muted,
                    s.exe_path.is_some()
                );
                assert!(!s.name.is_empty());
                assert!(!s.pids.is_empty());
                assert!(
                    seen_names.insert(s.name.to_lowercase()),
                    "Duplicate app entry found: {}",
                    s.name
                );
            }
        }
    }
}
