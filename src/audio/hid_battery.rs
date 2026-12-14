//! Non-blocking Windows HID battery & connection telemetry reader for wireless
//! SteelSeries headsets (e.g. Arctis Nova 7 Gen 2 `VID=0x1038, PID=0x22A1`,
//! Arctis Nova 7 Gen 1 `PID=0x2202/0x2206/0x220A/0x223A`).
//!
//! Uses `SetupDiGetClassDevsW` + `HidD_GetAttributes` + `HidP_GetCaps` +
//! `CreateFileW(..., FILE_FLAG_OVERLAPPED)` with a strict 150ms `OVERLAPPED`
//! read timeout (`WaitForSingleObject` + `CancelIoEx`) so a sleeping or busy
//! USB dongle can never block the background poller thread.

use std::mem::{size_of, zeroed};
use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
    HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const STEELSERIES_VID: u16 = 0x1038;
const STEELSERIES_WIRELESS_USAGE_PAGE: u16 = 0xFFC0;
const HID_IO_TIMEOUT_MS: u32 = 150;

/// Supported SteelSeries wireless headset protocol variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteelSeriesHidProtocol {
    /// Arctis Nova 7 Gen 2 (`0x22A1`, `0x22A3`, `0x22A4`, `0x22A5`):
    /// Command `0xB0` -> `[0x00, 0xB0, conn_status, battery_0_to_100, charging_status, ...]`
    Nova7Gen2,
    /// Arctis Nova 7 Gen 1 (`0x2202`, `0x2206`, `0x220A`, `0x223A`):
    /// Command `0xB0` -> `[0x00, 0xB0, battery_0_to_4, charging_status, ...]`
    Nova7Gen1,
}

/// Live telemetry decoded from a SteelSeries wireless USB dongle HID report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidBatteryReading {
    pub is_connected: bool,
    pub battery_pct: Option<u8>,
    pub is_charging: bool,
}

/// Maps a SteelSeries USB Product ID (`PID`) to its wireless HID battery protocol, if supported.
pub fn protocol_for_steelseries_pid(pid: u16) -> Option<SteelSeriesHidProtocol> {
    match pid {
        // Arctis Nova 7 Gen 2 (PC, PlayStation, Xbox, Diablo/Special editions)
        0x22A1 | 0x22A3 | 0x22A4 | 0x22A5 => Some(SteelSeriesHidProtocol::Nova7Gen2),
        // Arctis Nova 7 Gen 1 (PC, PlayStation, Xbox, Diablo IV)
        0x2202 | 0x2206 | 0x220A | 0x223A => Some(SteelSeriesHidProtocol::Nova7Gen1),
        _ => None,
    }
}

/// Parses a raw 65-byte Windows HID `0xB0` input report (with leading Report ID `0x00` at index 0)
/// into a `HidBatteryReading`.
pub fn parse_nova7_status_report(
    protocol: SteelSeriesHidProtocol,
    report: &[u8],
) -> Option<HidBatteryReading> {
    if report.len() < 5 {
        return None;
    }

    // Windows HID ReadFile prepends the 1-byte Report ID (`0x00`), so command echo `0xB0` is at
    // index 1. Also tolerate buffers without the leading Report ID (`report[0] == 0xB0`).
    let offset = if report[0] == 0x00 && report[1] == 0xB0 {
        1
    } else if report[0] == 0xB0 {
        0
    } else {
        return None;
    };

    if report.len() < offset + 4 {
        return None;
    }

    match protocol {
        SteelSeriesHidProtocol::Nova7Gen2 => {
            // report[offset + 0] == 0xB0
            // report[offset + 1] == connection status (0x02 / 0x03 = connected; 0x00 / 0x01 = offline/asleep)
            // report[offset + 2] == battery percentage (0..=100)
            // report[offset + 3] == charging state (0 = discharging, 1 = charging, 3 = full)
            let conn_byte = report[offset + 1];
            let bat_byte = report[offset + 2];
            let chg_byte = report[offset + 3];

            let is_connected = conn_byte >= 0x02;
            if !is_connected {
                return Some(HidBatteryReading {
                    is_connected: false,
                    battery_pct: None,
                    is_charging: false,
                });
            }

            let battery_pct = if bat_byte <= 100 {
                Some(bat_byte)
            } else {
                Some(100)
            };
            let is_charging = chg_byte == 1;

            Some(HidBatteryReading {
                is_connected: true,
                battery_pct,
                is_charging,
            })
        }
        SteelSeriesHidProtocol::Nova7Gen1 => {
            // report[offset + 0] == 0xB0
            // report[offset + 1] == battery level (0..=4)
            // report[offset + 2] == charging/connection state (0 = offline/disconnected, 1 = charging, 3 = discharging/online)
            let bat_raw = report[offset + 1];
            let state_byte = report[offset + 2];

            if state_byte == 0 {
                return Some(HidBatteryReading {
                    is_connected: false,
                    battery_pct: None,
                    is_charging: false,
                });
            }

            let pct = match bat_raw {
                0 => 0,
                1 => 25,
                2 => 50,
                3 => 75,
                _ => 100,
            };
            let is_charging = state_byte == 1;

            Some(HidBatteryReading {
                is_connected: true,
                battery_pct: Some(pct),
                is_charging,
            })
        }
    }
}

/// Scans connected Windows HID interfaces for a supported SteelSeries wireless headset dongle
/// (`VID=0x1038`, `UsagePage=0xFFC0`) and performs a single non-blocking `0xB0` status query.
///
/// Returns `None` if no supported dongle is connected or the dongle did not respond within 150ms.
pub fn query_steelseries_hid_battery() -> Option<HidBatteryReading> {
    unsafe { query_steelseries_hid_battery_win32() }
}

unsafe fn query_steelseries_hid_battery_win32() -> Option<HidBatteryReading> {
    let hid_guid = HidD_GetHidGuid();
    let dev_info = SetupDiGetClassDevsW(
        Some(&hid_guid),
        PCWSTR::null(),
        None,
        DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
    )
    .ok()?;

    struct DevInfoGuard(windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);
    impl Drop for DevInfoGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
    let _dev_info_guard = DevInfoGuard(dev_info);

    let mut index: u32 = 0;
    loop {
        let mut iface_data: SP_DEVICE_INTERFACE_DATA = zeroed();
        iface_data.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;

        if SetupDiEnumDeviceInterfaces(dev_info, None, &hid_guid, index, &mut iface_data).is_err() {
            break;
        }
        index += 1;

        let mut required_size: u32 = 0;
        let _ = SetupDiGetDeviceInterfaceDetailW(
            dev_info,
            &iface_data,
            None,
            0,
            Some(&mut required_size),
            None,
        );
        if required_size == 0 || required_size > 4096 {
            continue;
        }

        let mut detail_buf = vec![0u8; required_size as usize];
        let detail_ptr = detail_buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;

        if SetupDiGetDeviceInterfaceDetailW(
            dev_info,
            &iface_data,
            Some(detail_ptr),
            required_size,
            None,
            None,
        )
        .is_err()
        {
            continue;
        }

        let device_path = PCWSTR::from_raw((*detail_ptr).DevicePath.as_ptr());

        // First open with access=0 just to inspect VID/PID & UsagePage cleanly without disturbing
        // unrelated HID devices (mice, keyboards, etc.).
        let probe_handle = match CreateFileW(
            device_path,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        ) {
            Ok(h) if h != INVALID_HANDLE_VALUE => h,
            _ => continue,
        };

        let mut attrs: HIDD_ATTRIBUTES = zeroed();
        attrs.Size = size_of::<HIDD_ATTRIBUTES>() as u32;
        let attrs_ok = HidD_GetAttributes(probe_handle, &mut attrs).as_bool();

        let mut matched_protocol = None;
        let mut input_len: usize = 0;
        let mut output_len: usize = 0;

        if attrs_ok && attrs.VendorID == STEELSERIES_VID {
            if let Some(proto) = protocol_for_steelseries_pid(attrs.ProductID) {
                let mut preparsed = PHIDP_PREPARSED_DATA::default();
                if HidD_GetPreparsedData(probe_handle, &mut preparsed).as_bool() {
                    let mut caps: HIDP_CAPS = zeroed();
                    if HidP_GetCaps(preparsed, &mut caps) == HIDP_STATUS_SUCCESS
                        && caps.UsagePage == STEELSERIES_WIRELESS_USAGE_PAGE
                        && caps.OutputReportByteLength >= 64
                        && caps.InputReportByteLength >= 64
                    {
                        matched_protocol = Some(proto);
                        input_len = caps.InputReportByteLength as usize;
                        output_len = caps.OutputReportByteLength as usize;
                    }
                    let _ = HidD_FreePreparsedData(preparsed);
                }
            }
        }
        let _ = CloseHandle(probe_handle);

        let Some(protocol) = matched_protocol else {
            continue;
        };

        // Re-open the matched SteelSeries vendor HID interface with OVERLAPPED R/W
        let io_handle = match CreateFileW(
            device_path,
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        ) {
            Ok(h) if h != INVALID_HANDLE_VALUE => h,
            _ => continue,
        };

        struct HandleGuard(HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let _io_guard = HandleGuard(io_handle);

        let mut out_buf = vec![0u8; output_len];
        out_buf[0] = 0x00; // Report ID
        out_buf[1] = 0xB0; // Status query command

        if !overlapped_write(io_handle, &out_buf, HID_IO_TIMEOUT_MS) {
            continue;
        }

        // Read up to 3 incoming reports in case an unrelated unsolicited packet was already queued
        let mut in_buf = vec![0u8; input_len];
        for _ in 0..3 {
            in_buf.fill(0);
            if let Some(bytes_read) = overlapped_read(io_handle, &mut in_buf, HID_IO_TIMEOUT_MS) {
                if bytes_read >= 5 {
                    if let Some(reading) = parse_nova7_status_report(protocol, &in_buf[..bytes_read])
                    {
                        return Some(reading);
                    }
                }
            } else {
                break;
            }
        }
    }

    None
}

unsafe fn overlapped_write(handle: HANDLE, buf: &[u8], timeout_ms: u32) -> bool {
    let Ok(event) = CreateEventW(None, true, false, PCWSTR::null()) else {
        return false;
    };
    let mut ov: OVERLAPPED = zeroed();
    ov.hEvent = event;

    let mut written: u32 = 0;
    let res = WriteFile(handle, Some(buf), Some(&mut written), Some(&mut ov));
    let ok = if res.is_ok() {
        true
    } else if GetLastError() == ERROR_IO_PENDING {
        if WaitForSingleObject(event, timeout_ms) == WAIT_OBJECT_0 {
            GetOverlappedResult(handle, &ov, &mut written, false).is_ok()
        } else {
            let _ = CancelIoEx(handle, Some(&ov));
            let _ = WaitForSingleObject(event, 50);
            false
        }
    } else {
        false
    };

    let _ = CloseHandle(event);
    ok
}

unsafe fn overlapped_read(handle: HANDLE, buf: &mut [u8], timeout_ms: u32) -> Option<usize> {
    let Ok(event) = CreateEventW(None, true, false, PCWSTR::null()) else {
        return None;
    };
    let mut ov: OVERLAPPED = zeroed();
    ov.hEvent = event;

    let mut bytes_read: u32 = 0;
    let res = ReadFile(handle, Some(buf), Some(&mut bytes_read), Some(&mut ov));
    let result = if res.is_ok() {
        Some(bytes_read as usize)
    } else if GetLastError() == ERROR_IO_PENDING {
        if WaitForSingleObject(event, timeout_ms) == WAIT_OBJECT_0 {
            if GetOverlappedResult(handle, &ov, &mut bytes_read, false).is_ok() {
                Some(bytes_read as usize)
            } else {
                None
            }
        } else {
            let _ = CancelIoEx(handle, Some(&ov));
            let _ = WaitForSingleObject(event, 50);
            None
        }
    } else {
        None
    };

    let _ = CloseHandle(event);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nova7_gen2_connected_battery_report() {
        // Real packet captured from Arctis Nova 7 Gen 2 (VID=1038, PID=22A1)
        let mut pkt = [0u8; 65];
        pkt[0] = 0x00;
        pkt[1] = 0xB0;
        pkt[2] = 0x02; // connected
        pkt[3] = 0x38; // 56%
        pkt[4] = 0x00; // discharging
        pkt[5] = 0x64;
        pkt[6] = 0x64;

        let parsed = parse_nova7_status_report(SteelSeriesHidProtocol::Nova7Gen2, &pkt)
            .expect("should parse Nova 7 Gen 2 status report");
        assert_eq!(
            parsed,
            HidBatteryReading {
                is_connected: true,
                battery_pct: Some(56),
                is_charging: false,
            }
        );
    }

    #[test]
    fn parses_nova7_gen2_charging_and_asleep_reports() {
        let charging_pkt = [0x00, 0xB0, 0x02, 82, 0x01, 0x64, 0x64];
        assert_eq!(
            parse_nova7_status_report(SteelSeriesHidProtocol::Nova7Gen2, &charging_pkt),
            Some(HidBatteryReading {
                is_connected: true,
                battery_pct: Some(82),
                is_charging: true,
            })
        );

        let asleep_pkt = [0x00, 0xB0, 0x00, 0x00, 0x00, 0x64, 0x64];
        assert_eq!(
            parse_nova7_status_report(SteelSeriesHidProtocol::Nova7Gen2, &asleep_pkt),
            Some(HidBatteryReading {
                is_connected: false,
                battery_pct: None,
                is_charging: false,
            })
        );
    }

    #[test]
    fn parses_nova7_gen1_report() {
        let gen1_pkt = [0x00, 0xB0, 0x03, 0x03, 0x00];
        assert_eq!(
            parse_nova7_status_report(SteelSeriesHidProtocol::Nova7Gen1, &gen1_pkt),
            Some(HidBatteryReading {
                is_connected: true,
                battery_pct: Some(75),
                is_charging: false,
            })
        );
    }

    #[test]
    fn live_hid_battery_probe_is_fast_and_non_blocking() {
        let start = std::time::Instant::now();
        let reading = query_steelseries_hid_battery();
        let elapsed = start.elapsed();
        println!("Live SteelSeries HID battery probe: {:?} in {:?}", reading, elapsed);
        assert!(elapsed < std::time::Duration::from_millis(750));
    }
}
