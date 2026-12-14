#![allow(non_snake_case)]

use core::ffi::c_void;
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::Media::Audio::{eCommunications, eConsole, eMultimedia, EDataFlow, ERole};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteTreeW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows_core::interface;

/// Undocumented Windows COM class `CPolicyConfigClient` inside `AudioSes.dll`.
pub const CLSID_POLICY_CONFIG_CLIENT: GUID =
    GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Primary `IPolicyConfig` interface used on Windows 7, 8, 10, and 11.
/// `SetDefaultEndpoint` resides at vtable slot 13 (after 3 `IUnknown` slots + 10 preceding methods).
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
pub unsafe trait IPolicyConfig: IUnknown {
    pub unsafe fn GetMixFormat(&self, device_id: PCWSTR, format: *mut *mut c_void) -> HRESULT;
    pub unsafe fn GetDeviceFormat(
        &self,
        device_id: PCWSTR,
        default: i32,
        format: *mut *mut c_void,
    ) -> HRESULT;
    pub unsafe fn ResetDeviceFormat(&self, device_id: PCWSTR) -> HRESULT;
    pub unsafe fn SetDeviceFormat(
        &self,
        device_id: PCWSTR,
        endpoint_format: *const c_void,
        mix_format: *const c_void,
    ) -> HRESULT;
    pub unsafe fn GetProcessingPeriod(
        &self,
        device_id: PCWSTR,
        default: i32,
        default_period: *mut i64,
        min_period: *mut i64,
    ) -> HRESULT;
    pub unsafe fn SetProcessingPeriod(&self, device_id: PCWSTR, period: *const i64) -> HRESULT;
    pub unsafe fn GetShareMode(&self, device_id: PCWSTR, mode: *mut c_void) -> HRESULT;
    pub unsafe fn SetShareMode(&self, device_id: PCWSTR, mode: *const c_void) -> HRESULT;
    pub unsafe fn GetPropertyValue(
        &self,
        device_id: PCWSTR,
        fx_store: i32,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    pub unsafe fn SetPropertyValue(
        &self,
        device_id: PCWSTR,
        fx_store: i32,
        key: *const c_void,
        value: *const c_void,
    ) -> HRESULT;
    pub unsafe fn SetDefaultEndpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
    pub unsafe fn SetEndpointVisibility(&self, device_id: PCWSTR, visible: i32) -> HRESULT;
}

/// Fallback `IPolicyConfigVista` interface for older or alternative COM registration paths.
#[interface("568b9108-44bf-40b4-9006-86afe5b5a620")]
pub unsafe trait IPolicyConfigVista: IUnknown {
    pub unsafe fn GetMixFormat(&self, device_id: PCWSTR, format: *mut *mut c_void) -> HRESULT;
    pub unsafe fn GetDeviceFormat(
        &self,
        device_id: PCWSTR,
        default: i32,
        format: *mut *mut c_void,
    ) -> HRESULT;
    pub unsafe fn SetDeviceFormat(
        &self,
        device_id: PCWSTR,
        endpoint_format: *const c_void,
        mix_format: *const c_void,
    ) -> HRESULT;
    pub unsafe fn GetProcessingPeriod(
        &self,
        device_id: PCWSTR,
        default: i32,
        default_period: *mut i64,
        min_period: *mut i64,
    ) -> HRESULT;
    pub unsafe fn SetProcessingPeriod(&self, device_id: PCWSTR, period: *const i64) -> HRESULT;
    pub unsafe fn GetShareMode(&self, device_id: PCWSTR, mode: *mut c_void) -> HRESULT;
    pub unsafe fn SetShareMode(&self, device_id: PCWSTR, mode: *const c_void) -> HRESULT;
    pub unsafe fn GetPropertyValue(
        &self,
        device_id: PCWSTR,
        fx_store: i32,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    pub unsafe fn SetPropertyValue(
        &self,
        device_id: PCWSTR,
        fx_store: i32,
        key: *const c_void,
        value: *const c_void,
    ) -> HRESULT;
    pub unsafe fn SetDefaultEndpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
    pub unsafe fn SetEndpointVisibility(&self, device_id: PCWSTR, visible: i32) -> HRESULT;
}

/// Undocumented Windows WinRT activation factory `Windows.Media.Internal.AudioPolicyConfig`
/// (`AudioSes.dll`) supporting per-application endpoint routing and clearing.
macro_rules! define_audio_policy_config_factory {
    ($name:ident, $iid:literal) => {
        #[interface($iid)]
        pub unsafe trait $name: IUnknown {
            pub unsafe fn Unused_GetIids(&self) -> HRESULT;
            pub unsafe fn Unused_GetRuntimeClassName(&self) -> HRESULT;
            pub unsafe fn Unused_GetTrustLevel(&self) -> HRESULT;
            pub unsafe fn Unused_add_CtxVolumeChange(&self) -> HRESULT;
            pub unsafe fn Unused_remove_CtxVolumeChanged(&self) -> HRESULT;
            pub unsafe fn Unused_add_RingerVibrateStateChanged(&self) -> HRESULT;
            pub unsafe fn Unused_remove_RingerVibrateStateChange(&self) -> HRESULT;
            pub unsafe fn Unused_SetVolumeGroupGainForId(&self) -> HRESULT;
            pub unsafe fn Unused_GetVolumeGroupGainForId(&self) -> HRESULT;
            pub unsafe fn Unused_GetActiveVolumeGroupForEndpointId(&self) -> HRESULT;
            pub unsafe fn Unused_GetVolumeGroupsForEndpoint(&self) -> HRESULT;
            pub unsafe fn Unused_GetCurrentVolumeContext(&self) -> HRESULT;
            pub unsafe fn Unused_SetVolumeGroupMuteForId(&self) -> HRESULT;
            pub unsafe fn Unused_GetVolumeGroupMuteForId(&self) -> HRESULT;
            pub unsafe fn Unused_SetRingerVibrateState(&self) -> HRESULT;
            pub unsafe fn Unused_GetRingerVibrateState(&self) -> HRESULT;
            pub unsafe fn Unused_SetPreferredChatApplication(&self) -> HRESULT;
            pub unsafe fn Unused_ResetPreferredChatApplication(&self) -> HRESULT;
            pub unsafe fn Unused_GetPreferredChatApplication(&self) -> HRESULT;
            pub unsafe fn Unused_GetCurrentChatApplications(&self) -> HRESULT;
            pub unsafe fn Unused_add_ChatContextChanged(&self) -> HRESULT;
            pub unsafe fn Unused_remove_ChatContextChanged(&self) -> HRESULT;
            pub unsafe fn SetPersistedDefaultAudioEndpoint(
                &self,
                process_id: u32,
                flow: EDataFlow,
                role: ERole,
                device_id: *mut c_void,
            ) -> HRESULT;
            pub unsafe fn GetPersistedDefaultAudioEndpoint(
                &self,
                process_id: u32,
                flow: EDataFlow,
                role: ERole,
                device_id: *mut *mut c_void,
            ) -> HRESULT;
            pub unsafe fn ClearAllPersistedApplicationDefaultEndpoints(&self) -> HRESULT;
        }
    };
}

// Primary IID for Windows 11 21H2+ (`IAudioPolicyConfigVariantFor21H2Win11`).
define_audio_policy_config_factory!(
    IAudioPolicyConfigFactoryVariant,
    "ab3d4648-e242-459f-b02f-541c70306324"
);

// Fallback IID for Windows 10 / earlier builds (`IAudioPolicyConfigVariantForDownlevel`).
define_audio_policy_config_factory!(
    IAudioPolicyConfigFactoryDownlevel,
    "2a59116d-6c4f-45e0-a74f-707e3fef9258"
);

struct AudioPolicyConfigClass;

impl windows_core::RuntimeName for AudioPolicyConfigClass {
    const NAME: &'static str = "Windows.Media.Internal.AudioPolicyConfig";
}

/// Clears all in-memory and persisted per-application audio endpoint overrides inside Windows
/// `Audiosrv` via `Windows.Media.Internal.AudioPolicyConfig::ClearAllPersistedApplicationDefaultEndpoints`.
/// Returns `true` if the WinRT activation factory call succeeded.
pub fn clear_all_persisted_application_default_endpoints() -> bool {
    if let Ok(factory) =
        windows_core::imp::factory::<AudioPolicyConfigClass, IAudioPolicyConfigFactoryVariant>()
    {
        if unsafe { factory.ClearAllPersistedApplicationDefaultEndpoints() }.is_ok() {
            return true;
        }
    }

    if let Ok(factory) =
        windows_core::imp::factory::<AudioPolicyConfigClass, IAudioPolicyConfigFactoryDownlevel>()
    {
        if unsafe { factory.ClearAllPersistedApplicationDefaultEndpoints() }.is_ok() {
            return true;
        }
    }

    false
}

/// Sets the specified Windows Audio Endpoint ID as the system default for a single `ERole`.
pub fn set_default_endpoint_for_role(device_id: &str, role: ERole) -> Result<(), String> {
    if device_id.trim().is_empty() {
        return Err("Cannot switch to an empty endpoint ID".to_string());
    }

    let wide_id: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    let pcwstr = PCWSTR::from_raw(wide_id.as_ptr());

    unsafe {
        if let Ok(policy) =
            CoCreateInstance::<_, IPolicyConfig>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
        {
            let hr = policy.SetDefaultEndpoint(pcwstr, role);
            if hr.is_err() {
                return Err(format!(
                    "IPolicyConfig::SetDefaultEndpoint failed for role {:?}: {:?}",
                    role, hr
                ));
            }
            return Ok(());
        }

        let policy_vista = CoCreateInstance::<_, IPolicyConfigVista>(
            &CLSID_POLICY_CONFIG_CLIENT,
            None,
            CLSCTX_ALL,
        )
        .map_err(|e| format!("Failed to instantiate CPolicyConfigClient: {}", e))?;

        let hr = policy_vista.SetDefaultEndpoint(pcwstr, role);
        if hr.is_err() {
            return Err(format!(
                "IPolicyConfigVista::SetDefaultEndpoint failed for role {:?}: {:?}",
                role, hr
            ));
        }
        Ok(())
    }
}

/// Sets the specified Windows Audio Endpoint ID as the system default across all three roles:
/// `eConsole`, `eMultimedia`, and `eCommunications`.
pub fn set_default_endpoint_all_roles(device_id: &str) -> Result<(), String> {
    if device_id.trim().is_empty() {
        return Err("Cannot switch to an empty endpoint ID".to_string());
    }

    let wide_id: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    let pcwstr = PCWSTR::from_raw(wide_id.as_ptr());
    let roles = [eConsole, eMultimedia, eCommunications];

    unsafe {
        if let Ok(policy) =
            CoCreateInstance::<_, IPolicyConfig>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
        {
            for role in roles {
                let hr = policy.SetDefaultEndpoint(pcwstr, role);
                if hr.is_err() {
                    return Err(format!(
                        "IPolicyConfig::SetDefaultEndpoint failed for role {:?}: {:?}",
                        role, hr
                    ));
                }
            }
            return Ok(());
        }

        // Fallback to IPolicyConfigVista if IPolicyConfig QueryInterface wasn't available
        let policy_vista = CoCreateInstance::<_, IPolicyConfigVista>(
            &CLSID_POLICY_CONFIG_CLIENT,
            None,
            CLSCTX_ALL,
        )
        .map_err(|e| format!("Failed to instantiate CPolicyConfigClient: {}", e))?;

        for role in roles {
            let hr = policy_vista.SetDefaultEndpoint(pcwstr, role);
            if hr.is_err() {
                return Err(format!(
                    "IPolicyConfigVista::SetDefaultEndpoint failed for role {:?}: {:?}",
                    role, hr
                ));
            }
        }
        Ok(())
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Checks whether any `REG_SZ` / `REG_EXPAND_SZ` string value inside `subkey` satisfies `predicate`.
fn subkey_matches_value<F>(subkey: HKEY, mut predicate: F) -> bool
where
    F: FnMut(&str) -> bool,
{
    let mut index = 0u32;
    let mut name_buf = [0u16; 256];
    let mut data_buf = [0u8; 2048];

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut value_type = REG_VALUE_TYPE::default();
        let mut data_len = data_buf.len() as u32;

        let status = unsafe {
            RegEnumValueW(
                subkey,
                index,
                PWSTR::from_raw(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                Some(&mut value_type.0),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };

        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_SUCCESS && (value_type == REG_SZ || value_type == REG_EXPAND_SZ) {
            let u16_count = (data_len as usize) / 2;
            let u16_slice: Vec<u16> = data_buf[..u16_count * 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&ch| ch != 0)
                .collect();
            let val_lower = String::from_utf16_lossy(&u16_slice).to_lowercase();
            if predicate(&val_lower) {
                return true;
            }
        }
        index += 1;
    }

    false
}

/// Checks whether any registry string value inside `subkey` contains any ID from `target_ids`
/// (case-insensitively), such as Windows per-app `000_000` / `001_000` / `00000000` overrides.
fn subkey_references_any_endpoint(subkey: HKEY, target_ids_lower: &[String]) -> bool {
    subkey_matches_value(subkey, |val_lower| {
        target_ids_lower
            .iter()
            .any(|id_lower| val_lower.contains(id_lower))
    })
}

/// Returns `true` if `subkey` contains any Windows MMDEVAPI endpoint binding (`mmdevapi` or `{0.0.`)
/// that does NOT point to one of the currently active `SteelSeries Sonar - *` endpoints.
fn subkey_has_non_sonar_endpoint(subkey: HKEY, active_sonar_ids_lower: &[String]) -> bool {
    subkey_matches_value(subkey, |val_lower| {
        (val_lower.contains("mmdevapi") || val_lower.contains("{0.0."))
            && !active_sonar_ids_lower
                .iter()
                .any(|sonar_id| val_lower.contains(sonar_id))
    })
}

/// Scans `HKCU\Software\Microsoft\Multimedia\Audio\DefaultEndpoint` and deletes every child subkey
/// matching `predicate`.
fn delete_matching_default_endpoint_subkeys<F>(mut predicate: F) -> usize
where
    F: FnMut(HKEY) -> bool,
{
    let subkey_path: Vec<u16> = "Software\\Microsoft\\Multimedia\\Audio\\DefaultEndpoint\0"
        .encode_utf16()
        .collect();
    let mut root_raw = HKEY::default();
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(subkey_path.as_ptr()),
            0,
            KEY_READ | KEY_WRITE,
            &mut root_raw,
        )
    };
    if open_res != ERROR_SUCCESS {
        return 0;
    }
    let root_key = RegKeyGuard(root_raw);

    let mut subkeys_to_delete: Vec<Vec<u16>> = Vec::new();
    let mut index = 0u32;
    let mut key_name_buf = [0u16; 256];

    loop {
        let mut name_len = key_name_buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                root_key.0,
                index,
                PWSTR::from_raw(key_name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_SUCCESS && name_len > 0 {
            let mut wide_name = key_name_buf[..name_len as usize].to_vec();
            wide_name.push(0);
            let mut child_raw = HKEY::default();
            let child_open = unsafe {
                RegOpenKeyExW(
                    root_key.0,
                    PCWSTR::from_raw(wide_name.as_ptr()),
                    0,
                    KEY_READ,
                    &mut child_raw,
                )
            };
            if child_open == ERROR_SUCCESS {
                let child_key = RegKeyGuard(child_raw);
                if predicate(child_key.0) {
                    subkeys_to_delete.push(wide_name);
                }
            }
        }
        index += 1;
    }

    let mut deleted = 0usize;
    for subkey_wide in subkeys_to_delete {
        let del_res = unsafe { RegDeleteTreeW(root_key.0, PCWSTR::from_raw(subkey_wide.as_ptr())) };
        if del_res == ERROR_SUCCESS {
            deleted += 1;
        }
    }
    deleted
}

/// Clears Windows per-app audio endpoint overrides in `Audiosrv` (via
/// `ClearAllPersistedApplicationDefaultEndpoints`) and under
/// `HKCU\Software\Microsoft\Multimedia\Audio\DefaultEndpoint` that pin applications
/// (such as Spotify or Chrome) to `SteelSeries Sonar - *` virtual endpoints.
/// Once removed, triggering `SetDefaultEndpoint` causes those apps to follow the Windows Default Output.
pub fn clear_per_app_sonar_endpoint_overrides(sonar_endpoint_ids: &[String]) -> usize {
    let _ = clear_all_persisted_application_default_endpoints();

    let target_ids_lower: Vec<String> = sonar_endpoint_ids
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if target_ids_lower.is_empty() {
        return 0;
    }

    delete_matching_default_endpoint_subkeys(|child_key| {
        subkey_references_any_endpoint(child_key, &target_ids_lower)
    })
}

/// Removes any `HKCU\Software\Microsoft\Multimedia\Audio\DefaultEndpoint` subkey that pins an
/// application to a physical or stale non-Sonar audio endpoint, while preserving valid active
/// `SteelSeries Sonar - *` channel assignments (`Media`, `Gaming`, `Chat`, `Aux`).
pub fn clear_non_sonar_per_app_endpoint_overrides(active_sonar_endpoint_ids: &[String]) -> usize {
    let active_sonar_ids_lower: Vec<String> = active_sonar_endpoint_ids
        .iter()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if active_sonar_ids_lower.is_empty() {
        return 0;
    }

    delete_matching_default_endpoint_subkeys(|child_key| {
        subkey_has_non_sonar_endpoint(child_key, &active_sonar_ids_lower)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::Interface;

    #[test]
    fn test_policy_config_guids_and_vtable_size() {
        assert_eq!(
            CLSID_POLICY_CONFIG_CLIENT,
            GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9)
        );
        assert_eq!(
            IPolicyConfig::IID,
            GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8)
        );
        assert_eq!(
            IPolicyConfigVista::IID,
            GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620)
        );

        // Verify IPolicyConfig_Vtbl has 3 (IUnknown) + 12 methods = 15 pointers
        let ptr_size = std::mem::size_of::<usize>();
        assert_eq!(std::mem::size_of::<IPolicyConfig_Vtbl>(), 15 * ptr_size);
        // Verify IPolicyConfigVista_Vtbl has 3 (IUnknown) + 11 methods = 14 pointers
        assert_eq!(
            std::mem::size_of::<IPolicyConfigVista_Vtbl>(),
            14 * ptr_size
        );
        // Verify IAudioPolicyConfigFactoryVariant / Downlevel IIDs and 28-slot vtable
        assert_eq!(
            IAudioPolicyConfigFactoryVariant::IID,
            GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324)
        );
        assert_eq!(
            IAudioPolicyConfigFactoryDownlevel::IID,
            GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258)
        );
        assert_eq!(
            std::mem::size_of::<IAudioPolicyConfigFactoryVariant_Vtbl>(),
            28 * ptr_size
        );
        assert_eq!(
            std::mem::size_of::<IAudioPolicyConfigFactoryDownlevel_Vtbl>(),
            28 * ptr_size
        );
    }

    #[test]
    fn test_clear_all_persisted_application_default_endpoints_succeeds() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        assert!(
            clear_all_persisted_application_default_endpoints(),
            "Windows.Media.Internal.AudioPolicyConfig::ClearAllPersistedApplicationDefaultEndpoints should succeed on Windows 10/11"
        );
    }
}
