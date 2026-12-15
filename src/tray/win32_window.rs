use std::ffi::c_void;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE,
    HWND_NOTOPMOST, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNA, WM_CLOSE, WM_NULL, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
}

#[link(name = "user32")]
extern "system" {
    fn CreateIconFromResourceEx(
        presbits: *const u8,
        dw_res_size: u32,
        f_icon: i32,
        dw_ver: u32,
        cx_desired: i32,
        cy_desired: i32,
        flags: u32,
    ) -> isize;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn ReleaseCapture() -> i32;
}

const WM_SETICON: u32 = 0x0080;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const HTCAPTION: usize = 2;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;

/// Extracts the raw Win32 `HWND` (as `isize`) from any `HasWindowHandle` provider.
pub fn extract_hwnd(window_handle_provider: &dyn HasWindowHandle) -> Option<isize> {
    let handle = window_handle_provider.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

/// Enables Windows 10/11 dark mode for native Win32 popup menus (such as the System Tray menu)
/// via `uxtheme.dll` undocumented ordinals 135 (`SetPreferredAppMode`) & 136 (`FlushMenuThemes`).
pub fn enable_win32_dark_menus(dark: bool) {
    unsafe {
        let hmod = LoadLibraryA(b"uxtheme.dll\0".as_ptr());
        if !hmod.is_null() {
            // Ordinal 135: SetPreferredAppMode(int mode) -> 2 = ForceDark, 1 = AllowDark, 3 = ForceLight
            let proc_135 = GetProcAddress(hmod, 135usize as *const u8);
            if !proc_135.is_null() {
                let set_preferred_app_mode: unsafe extern "system" fn(i32) -> i32 =
                    std::mem::transmute(proc_135);
                let _ = set_preferred_app_mode(if dark { 2 } else { 3 });
            }
            // Ordinal 136: FlushMenuThemes()
            let proc_136 = GetProcAddress(hmod, 136usize as *const u8);
            if !proc_136.is_null() {
                let flush_menu_themes: unsafe extern "system" fn() = std::mem::transmute(proc_136);
                flush_menu_themes();
            }
        }
    }
}

/// Configures the Win32 `HWND` Taskbar visibility (`WS_EX_APPWINDOW` vs `WS_EX_TOOLWINDOW`),
/// sets the Taskbar (`ICON_BIG`) and Title Bar (`ICON_SMALL`) icons, and enables Windows 11 DWM rounded corners.
///
/// When `hide_from_taskbar` is `true`, Lyre stays visible on your desktop while hiding its
/// Taskbar button so it lives cleanly in the system tray / status bar only.
pub fn apply_window_taskbar_style(hwnd_val: isize, hide_from_taskbar: bool) {
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new_style = if hide_from_taskbar {
            (ex_style | (WS_EX_TOOLWINDOW.0 as isize)) & !(WS_EX_APPWINDOW.0 as isize)
        } else {
            (ex_style | (WS_EX_APPWINDOW.0 as isize)) & !(WS_EX_TOOLWINDOW.0 as isize)
        };
        if new_style != ex_style {
            let was_visible = IsWindowVisible(hwnd).as_bool();
            if was_visible {
                // Windows Explorer requires a brief hide/show cycle to add or remove a Taskbar button
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
            if was_visible {
                let _ = ShowWindow(hwnd, SW_SHOWNA);
            }
        }

        // Enable Windows 11 hardware-composited rounded corners & elevation shadow
        let corner_pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const _ as *const c_void,
            std::mem::size_of_val(&corner_pref) as u32,
        );

        // Set Taskbar icon (ICON_BIG) and Title Bar icon (ICON_SMALL)
        apply_taskbar_and_titlebar_icons_win32(hwnd_val);
    }
}

pub fn apply_tool_window_style(hwnd_val: isize) {
    apply_window_taskbar_style(hwnd_val, false);
}

/// Encodes a resized `DynamicImage` into an in-memory PNG byte buffer (`<= 256x256`)
/// suitable for `CreateIconFromResourceEx` (which rejects raw PNG streams larger than 256x256).
fn encode_resized_png_for_hicon(rgba_img: &image::RgbaImage, side: u32) -> Option<Vec<u8>> {
    let resized =
        image::imageops::resize(rgba_img, side, side, image::imageops::FilterType::Lanczos3);
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(resized)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .ok()?;
    Some(cursor.into_inner())
}

/// Sets `ICON_BIG` (Taskbar / Alt+Tab icon) to `logo_bg.png` (transparent background) and
/// `ICON_SMALL` (Window Title Bar icon) to `logo.png` (with background) once per HWND.
pub fn apply_taskbar_and_titlebar_icons_win32(hwnd_val: isize) {
    use std::sync::OnceLock;
    if hwnd_val == 0 {
        return;
    }

    static ICONS: OnceLock<(isize, isize)> = OnceLock::new();
    let &(hicon_big, hicon_small) = ICONS.get_or_init(|| unsafe {
        let logo_bg_bytes = include_bytes!("../../logo_bg.png");
        let logo_with_bg_bytes = include_bytes!("../../logo.png");

        let big = image::load_from_memory(logo_bg_bytes)
            .ok()
            .map(|img| super::crop_transparent_logo_to_square(&img))
            .and_then(|sq| encode_resized_png_for_hicon(&sq, 128))
            .map(|png| {
                CreateIconFromResourceEx(
                    png.as_ptr(),
                    png.len() as u32,
                    1,
                    0x00030000,
                    128,
                    128,
                    0,
                )
            })
            .unwrap_or(0);

        let small = image::load_from_memory(logo_with_bg_bytes)
            .ok()
            .map(|img| img.to_rgba8())
            .and_then(|rgba| encode_resized_png_for_hicon(&rgba, 32))
            .map(|png| {
                CreateIconFromResourceEx(
                    png.as_ptr(),
                    png.len() as u32,
                    1,
                    0x00030000,
                    32,
                    32,
                    0,
                )
            })
            .unwrap_or(0);

        (big, small)
    });

    unsafe {
        if hicon_big != 0 {
            let _ = SendMessageW(hwnd_val as *mut c_void, WM_SETICON, ICON_BIG, hicon_big);
        }
        if hicon_small != 0 {
            let _ = SendMessageW(hwnd_val as *mut c_void, WM_SETICON, ICON_SMALL, hicon_small);
        }
    }
}

/// Sets the native Windows 10/11 window title bar & border to Dark Mode or Light Mode.
pub fn apply_dark_title_bar_win32(hwnd_val: isize, dark: bool) {
    enable_win32_dark_menus(dark);
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    let use_dark: BOOL = BOOL::from(dark);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &use_dark as *const _ as *const c_void,
            std::mem::size_of_val(&use_dark) as u32,
        );
    }
}

/// Applies or removes TopMost (`Always on Top`) status directly via Win32 `SetWindowPos`.
pub fn set_always_on_top_win32(hwnd_val: isize, always_on_top: bool) {
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    let insert_after = if always_on_top {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    unsafe {
        let _ = SetWindowPos(hwnd, insert_after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
    }
}

/// Returns `true` if the Win32 window is currently visible on screen.
pub fn is_window_visible_win32(hwnd_val: isize) -> bool {
    if hwnd_val == 0 {
        return true;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

/// Shows or hides the window immediately via Win32 `ShowWindow`, brings it to the foreground
/// when shown, and invalidates its client rect so `winit`/`eframe` immediately resumes `update()`.
pub fn set_window_visible_win32(hwnd_val: isize, visible: bool) {
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        if visible {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(hwnd, None, BOOL::from(false));
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        } else {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Posts a `WM_CLOSE` message to the window (used when quitting from the system tray while hidden).
pub fn post_close_win32(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Initiates an immediate native OS window drag via `ReleaseCapture()` + `WM_NCLBUTTONDOWN(HTCAPTION)`.
pub fn start_window_drag_win32(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        let _ = ReleaseCapture();
        let _ = PostMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION), LPARAM(0));
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// Snapshot of a window's physical virtual-desktop coordinates and the display monitor it resides on.
#[derive(Debug, Clone, PartialEq)]
pub struct Win32WindowPlacement {
    pub physical_x: i32,
    pub physical_y: i32,
    pub monitor_name: String,
    pub monitor_rect: [i32; 4],
    pub monitor_rel_x: f32,
    pub monitor_rel_y: f32,
}

/// Metadata for an active Windows display monitor (`HMONITOR`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedMonitor {
    pub name: String,
    pub monitor_rect: [i32; 4], // [left, top, right, bottom]
    pub work_rect: [i32; 4],    // [left, top, right, bottom]
}

fn parse_wide_device_name(sz_device: &[u16]) -> String {
    let end = sz_device
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(sz_device.len());
    String::from_utf16_lossy(&sz_device[..end])
}

fn query_monitor_details(hmon: HMONITOR) -> Option<ConnectedMonitor> {
    unsafe {
        let mut mi_ex = MONITORINFOEXW::default();
        mi_ex.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(hmon, &mut mi_ex as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return None;
        }
        let m = mi_ex.monitorInfo.rcMonitor;
        let w = mi_ex.monitorInfo.rcWork;
        Some(ConnectedMonitor {
            name: parse_wide_device_name(&mi_ex.szDevice),
            monitor_rect: [m.left, m.top, m.right, m.bottom],
            work_rect: [w.left, w.top, w.right, w.bottom],
        })
    }
}

unsafe extern "system" fn enum_monitors_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<ConnectedMonitor>);
    if let Some(info) = query_monitor_details(hmon) {
        list.push(info);
    }
    BOOL::from(true)
}

/// Enumerates all currently connected display monitors and their physical virtual-screen bounds.
pub fn enumerate_connected_monitors() -> Vec<ConnectedMonitor> {
    let mut monitors: Vec<ConnectedMonitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitors_proc),
            LPARAM(&mut monitors as *mut Vec<ConnectedMonitor> as isize),
        );
    }
    monitors
}

/// Queries the OS directly for `hwnd_val`'s current physical screen position (`GetWindowRect`)
/// and the display monitor (`MonitorFromWindow` + `MONITORINFOEXW`) it is currently on.
pub fn query_window_placement_win32(hwnd_val: isize) -> Option<Win32WindowPlacement> {
    if hwnd_val == 0 {
        return None;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut win_rect = RECT::default();
        if GetWindowRect(hwnd, &mut win_rect).is_err() {
            return None;
        }
        let win_w = win_rect.right - win_rect.left;
        let win_h = win_rect.bottom - win_rect.top;
        // Ignore uninitialized or minimized off-screen sentinel coordinates (-32000, -32000)
        if win_rect.left <= -30000 || win_rect.top <= -30000 || win_w < 50 || win_h < 40 {
            return None;
        }

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mon = query_monitor_details(hmon)?;
        let mon_w = (mon.monitor_rect[2] - mon.monitor_rect[0]).max(1) as f32;
        let mon_h = (mon.monitor_rect[3] - mon.monitor_rect[1]).max(1) as f32;
        let rel_x = ((win_rect.left - mon.monitor_rect[0]) as f32 / mon_w).clamp(0.0, 1.0);
        let rel_y = ((win_rect.top - mon.monitor_rect[1]) as f32 / mon_h).clamp(0.0, 1.0);

        Some(Win32WindowPlacement {
            physical_x: win_rect.left,
            physical_y: win_rect.top,
            monitor_name: mon.name,
            monitor_rect: mon.monitor_rect,
            monitor_rel_x: rel_x,
            monitor_rel_y: rel_y,
        })
    }
}

fn rect_contains_point(rect: &[i32; 4], x: i32, y: i32) -> bool {
    x >= rect[0] && x < rect[2] && y >= rect[1] && y < rect[3]
}

fn rect_distance_sq_to_point(rect: &[i32; 4], x: i32, y: i32) -> i64 {
    let dx = if x < rect[0] {
        (rect[0] - x) as i64
    } else if x >= rect[2] {
        (x - rect[2] + 1) as i64
    } else {
        0
    };
    let dy = if y < rect[1] {
        (rect[1] - y) as i64
    } else if y >= rect[3] {
        (y - rect[3] + 1) as i64
    } else {
        0
    };
    dx * dx + dy * dy
}

/// Pure multi-monitor placement solver: resolves the target monitor and physical `(x, y)` top-left
/// coordinate for `window`, clamping to the target monitor's work area (`rcWork`).
pub fn compute_restored_monitor_position(
    window: &crate::config::WindowState,
    monitors: &[ConnectedMonitor],
    win_w: i32,
    win_h: i32,
    fallback_ppp: f32,
) -> Option<([i32; 2], ConnectedMonitor)> {
    if monitors.is_empty() {
        return None;
    }

    let ppp = fallback_ppp.max(1.0);
    let raw_coords = match (window.physical_x, window.physical_y) {
        (Some(px), Some(py)) => Some((px, py)),
        _ => match (window.x, window.y) {
            (Some(lx), Some(ly)) => Some(((lx * ppp).round() as i32, (ly * ppp).round() as i32)),
            _ => None,
        },
    };

    if raw_coords.is_none() && window.monitor_name.is_none() && window.monitor_rect.is_none() {
        return None;
    }

    let eff_w = win_w.max(110);
    let eff_h = win_h.max(68);

    // 1. Select the target monitor:
    //    - Priority A: Both monitor_name and monitor_rect match
    //    - Priority B: monitor_rect matches (handles Windows DISPLAY# renumbering across reboots)
    //    - Priority C: monitor_name matches (handles resolution/layout changes on that screen)
    //    - Priority D: Monitor containing the saved window center (or nearest monitor)
    let target_mon = window
        .monitor_name
        .as_deref()
        .and_then(|name| {
            window.monitor_rect.and_then(|rect| {
                monitors
                    .iter()
                    .find(|m| m.name == name && m.monitor_rect == rect)
            })
        })
        .or_else(|| {
            window
                .monitor_rect
                .and_then(|rect| monitors.iter().find(|m| m.monitor_rect == rect))
        })
        .or_else(|| {
            window
                .monitor_name
                .as_deref()
                .and_then(|name| monitors.iter().find(|m| m.name == name))
        })
        .or_else(|| {
            let (px, py) = raw_coords?;
            let cx = px + eff_w / 2;
            let cy = py + eff_h / 2;
            monitors
                .iter()
                .find(|m| rect_contains_point(&m.monitor_rect, cx, cy))
                .or_else(|| {
                    monitors
                        .iter()
                        .find(|m| rect_contains_point(&m.monitor_rect, px, py))
                })
                .or_else(|| {
                    monitors
                        .iter()
                        .min_by_key(|m| rect_distance_sq_to_point(&m.monitor_rect, cx, cy))
                })
        })
        .cloned()
        .unwrap_or_else(|| monitors[0].clone());

    // 2. Compute unclamped physical target (x, y) on target_mon
    let same_monitor_geometry = window
        .monitor_rect
        .map(|r| r == target_mon.monitor_rect)
        .unwrap_or_else(|| {
            raw_coords
                .map(|(px, py)| {
                    rect_contains_point(&target_mon.monitor_rect, px + eff_w / 2, py + eff_h / 2)
                        || rect_contains_point(&target_mon.monitor_rect, px, py)
                })
                .unwrap_or(false)
        });

    let (unclamped_x, unclamped_y) = match (same_monitor_geometry, raw_coords) {
        (true, Some((px, py))) => (px, py),
        _ => {
            let mon_left = target_mon.monitor_rect[0];
            let mon_top = target_mon.monitor_rect[1];
            let mon_w = (target_mon.monitor_rect[2] - mon_left).max(1);
            let mon_h = (target_mon.monitor_rect[3] - mon_top).max(1);

            if let (Some(rel_x), Some(rel_y)) = (window.monitor_rel_x, window.monitor_rel_y) {
                (
                    mon_left + (rel_x.clamp(0.0, 1.0) * mon_w as f32).round() as i32,
                    mon_top + (rel_y.clamp(0.0, 1.0) * mon_h as f32).round() as i32,
                )
            } else if let (Some(old_rect), Some((px, py))) = (window.monitor_rect, raw_coords) {
                (mon_left + (px - old_rect[0]), mon_top + (py - old_rect[1]))
            } else if let Some((px, py)) = raw_coords {
                (px, py)
            } else {
                (
                    mon_left + (mon_w - eff_w) / 2,
                    mon_top + (mon_h - eff_h) / 2,
                )
            }
        }
    };

    // 3. Clamp to target_mon.work_rect so the window is always visible on the target monitor
    let work_left = target_mon.work_rect[0];
    let work_top = target_mon.work_rect[1];
    let work_right = target_mon.work_rect[2];
    let work_bottom = target_mon.work_rect[3];
    let max_x = (work_right - eff_w).max(work_left);
    let max_y = (work_bottom - eff_h).max(work_top);

    let clamped_x = unclamped_x.clamp(work_left, max_x);
    let clamped_y = unclamped_y.clamp(work_top, max_y);

    Some(([clamped_x, clamped_y], target_mon))
}

/// Restores `hwnd_val` directly to the saved monitor and physical position using Win32 `SetWindowPos`,
/// bypassing `winit` multi-monitor DPI coordinate drift.
pub fn restore_window_placement_win32(
    hwnd_val: isize,
    window: &crate::config::WindowState,
    pixels_per_point: f32,
) -> Option<[i32; 2]> {
    if hwnd_val == 0 {
        return None;
    }
    let monitors = enumerate_connected_monitors();
    if monitors.is_empty() {
        return None;
    }

    let hwnd = HWND(hwnd_val as *mut c_void);
    let (win_w, win_h) = unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() && (r.right - r.left) >= 50 {
            (r.right - r.left, r.bottom - r.top)
        } else {
            let ppp = pixels_per_point.max(1.0);
            (
                (window.width * ppp).round() as i32,
                (window.height * ppp).round() as i32,
            )
        }
    };

    let ([target_x, target_y], _) =
        compute_restored_monitor_position(window, &monitors, win_w, win_h, pixels_per_point)?;

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            target_x,
            target_y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }

    Some([target_x, target_y])
}

/// Screen edge a window can snap or auto-hide dock against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockEdge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Pure magnetic snap calculation against a monitor's work area (`[left, top, right, bottom]`).
/// Returns `Some(([snapped_x, snapped_y], detected_edge))` if either axis is within `snap_dist` px.
pub fn compute_magnetic_snap_position(
    win_rect: [i32; 4],
    work_rect: [i32; 4],
    snap_dist: i32,
) -> Option<([i32; 2], Option<DockEdge>)> {
    let win_w = (win_rect[2] - win_rect[0]).max(1);
    let win_h = (win_rect[3] - win_rect[1]).max(1);
    let mut x = win_rect[0];
    let mut y = win_rect[1];
    let mut snapped = false;
    let mut edge: Option<DockEdge> = None;

    let d_left = (win_rect[0] - work_rect[0]).abs();
    let d_right = (work_rect[2] - win_rect[2]).abs();
    let d_top = (win_rect[1] - work_rect[1]).abs();
    let d_bottom = (work_rect[3] - win_rect[3]).abs();

    if d_left <= snap_dist && d_left <= d_right {
        x = work_rect[0];
        snapped = true;
        edge = Some(DockEdge::Left);
    } else if d_right <= snap_dist {
        x = (work_rect[2] - win_w).max(work_rect[0]);
        snapped = true;
        edge = Some(DockEdge::Right);
    }

    if d_top <= snap_dist && d_top <= d_bottom {
        y = work_rect[1];
        snapped = true;
        edge = Some(DockEdge::Top);
    } else if d_bottom <= snap_dist {
        y = (work_rect[3] - win_h).max(work_rect[1]);
        snapped = true;
        edge = Some(DockEdge::Bottom);
    }

    if snapped {
        Some(([x, y], edge))
    } else {
        None
    }
}

/// Returns the current Win32 physical cursor coordinates `[x, y]`.
pub fn get_cursor_pos_win32() -> Option<[i32; 2]> {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            Some([pt.x, pt.y])
        } else {
            None
        }
    }
}

/// Returns the current Win32 physical outer rectangle `[left, top, right, bottom]` of `hwnd_val`.
pub fn get_window_rect_win32(hwnd_val: isize) -> Option<[i32; 4]> {
    if hwnd_val == 0 {
        return None;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() && r.left > -30000 && r.top > -30000 {
            Some([r.left, r.top, r.right, r.bottom])
        } else {
            None
        }
    }
}

/// Moves `hwnd_val` directly to physical screen coordinates `(x, y)` without changing size or z-order.
pub fn set_window_pos_win32(hwnd_val: isize, x: i32, y: i32) {
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Snaps `hwnd_val` magnetically to the nearest monitor work-area edge/corner if within `snap_dist` px.
pub fn snap_window_to_monitor_edge_win32(
    hwnd_val: isize,
    snap_dist: i32,
) -> Option<([i32; 2], Option<DockEdge>)> {
    if hwnd_val == 0 {
        return None;
    }
    let win_rect = get_window_rect_win32(hwnd_val)?;
    let hwnd = HWND(hwnd_val as *mut c_void);
    let mon = unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        query_monitor_details(hmon)?
    };
    let ([sx, sy], edge) = compute_magnetic_snap_position(win_rect, mon.work_rect, snap_dist)?;
    if sx != win_rect[0] || sy != win_rect[1] {
        set_window_pos_win32(hwnd_val, sx, sy);
    }
    Some(([sx, sy], edge))
}

/// Determines the nearest monitor work-area edge for `hwnd_val` along with its current window and
/// work-area rects, used by Dock / Auto-Hide Mode.
pub fn detect_nearest_dock_edge_win32(hwnd_val: isize) -> Option<(DockEdge, [i32; 4], [i32; 4])> {
    if hwnd_val == 0 {
        return None;
    }
    let win_rect = get_window_rect_win32(hwnd_val)?;
    let hwnd = HWND(hwnd_val as *mut c_void);
    let mon = unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        query_monitor_details(hmon)?
    };
    let d_top = (win_rect[1] - mon.work_rect[1]).abs();
    let d_bottom = (mon.work_rect[3] - win_rect[3]).abs();
    let d_left = (win_rect[0] - mon.work_rect[0]).abs();
    let d_right = (mon.work_rect[2] - win_rect[2]).abs();

    let min_d = d_top.min(d_bottom).min(d_left).min(d_right);
    let edge = if min_d == d_top {
        DockEdge::Top
    } else if min_d == d_bottom {
        DockEdge::Bottom
    } else if min_d == d_left {
        DockEdge::Left
    } else {
        DockEdge::Right
    };
    Some((edge, win_rect, mon.work_rect))
}

/// Wakes up `winit`/`eframe` via `InvalidateRect` + `WM_NULL`.
pub fn wake_window_event_loop(hwnd_val: isize) {
    if hwnd_val == 0 {
        return;
    }
    let hwnd = HWND(hwnd_val as *mut c_void);
    unsafe {
        let _ = InvalidateRect(hwnd, None, BOOL::from(false));
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// Computes the ideal logical screen coordinates `[x, y]` for opening an external dialog
/// window of size `(dialog_w, dialog_h)` on the **exact same monitor** as `hwnd_val`,
/// centered near the main window and clamped within that monitor's work area (`rcWork`).
pub fn compute_same_monitor_dialog_pos(
    hwnd_val: isize,
    dialog_w: f32,
    dialog_h: f32,
    pixels_per_point: f32,
) -> Option<[f32; 2]> {
    if hwnd_val == 0 {
        return None;
    }
    let ppp = pixels_per_point.max(1.0);
    let hwnd = HWND(hwnd_val as *mut c_void);

    unsafe {
        let mut win_rect = RECT::default();
        if GetWindowRect(hwnd, &mut win_rect).is_err() {
            return None;
        }

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return None;
        }

        let work = mi.rcWork;
        let dlg_px_w = (dialog_w * ppp).round() as i32;
        let dlg_px_h = (dialog_h * ppp).round() as i32;

        let win_cx = (win_rect.left + win_rect.right) / 2;
        let win_cy = (win_rect.top + win_rect.bottom) / 2;

        let margin = 16;
        let min_x = work.left + margin;
        let max_x = (work.right - dlg_px_w - margin).max(min_x);
        let min_y = work.top + margin;
        let max_y = (work.bottom - dlg_px_h - margin).max(min_y);

        let target_x = (win_cx - dlg_px_w / 2).clamp(min_x, max_x);
        let target_y = (win_cy - dlg_px_h / 2).clamp(min_y, max_y);

        Some([target_x as f32 / ppp, target_y as f32 / ppp])
    }
}

/// Moves a child viewport window identified by its exact Win32 window title to exact virtual-desktop
/// physical coordinates `(physical_x, physical_y)`, completely immune to `winit` mixed-DPI scaling drift
/// on multi-monitor setups (especially secondary monitors with negative X coordinates).
pub fn position_window_by_title_win32(title: &str, physical_x: i32, physical_y: i32) -> bool {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, windows::core::PCWSTR::from_raw(wide.as_ptr())) {
            if !hwnd.0.is_null() {
                return SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    physical_x,
                    physical_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                )
                .is_ok();
            }
        }
    }
    false
}

/// Computes both the logical `[x, y]` hint and the exact physical pixel `[px_x, px_y]` spawn position
/// for Lyre's right-click context window near the cursor, kept within Lyre's horizontal bounds and
/// strictly clamped inside the current monitor's work area (`rcWork`).
pub fn compute_same_monitor_cursor_menu_physical_pos(
    hwnd_val: isize,
    menu_w: f32,
    menu_h: f32,
    pixels_per_point: f32,
) -> Option<([f32; 2], [i32; 2])> {
    let ppp = pixels_per_point.max(1.0);
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return None;
        }

        if hwnd_val != 0 {
            let hwnd = HWND(hwnd_val as *mut c_void);
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                let work = mi.rcWork;
                let px_w = (menu_w * ppp).round() as i32;
                let px_h = (menu_h * ppp).round() as i32;
                let margin = 10;
                let min_x = work.left + margin;
                let max_x = (work.right - px_w - margin).max(min_x);
                let min_y = work.top + margin;
                let max_y = (work.bottom - px_h - margin).max(min_y);

                let target_x = {
                    let mut win = RECT::default();
                    if GetWindowRect(hwnd, &mut win).is_ok() {
                        let win_w = win.right - win.left;
                        if win_w >= px_w {
                            let win_min_x = win.left.max(min_x);
                            let win_max_x = (win.right - px_w).min(max_x).max(win_min_x);
                            pt.x.clamp(win_min_x, win_max_x)
                        } else {
                            win.left.clamp(min_x, max_x)
                        }
                    } else {
                        pt.x.clamp(min_x, max_x)
                    }
                };
                let target_y = if pt.y + px_h <= work.bottom - margin {
                    pt.y.clamp(min_y, max_y)
                } else {
                    (pt.y - px_h).clamp(min_y, max_y)
                };
                return Some((
                    [target_x as f32 / ppp, target_y as f32 / ppp],
                    [target_x, target_y],
                ));
            }
        }

        Some(([pt.x as f32 / ppp, pt.y as f32 / ppp], [pt.x, pt.y]))
    }
}

pub fn compute_same_monitor_cursor_menu_pos(
    hwnd_val: isize,
    menu_w: f32,
    menu_h: f32,
    pixels_per_point: f32,
) -> Option<[f32; 2]> {
    compute_same_monitor_cursor_menu_physical_pos(hwnd_val, menu_w, menu_h, pixels_per_point)
        .map(|(logical, _)| logical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_win32_icon_creation_from_760x760_logos() {
        let logo_bg_bytes = include_bytes!("../../logo_bg.png");
        let logo_with_bg_bytes = include_bytes!("../../logo.png");

        let img_bg = image::load_from_memory(logo_bg_bytes).expect("load logo_bg.png");
        let sq_bg = crate::tray::crop_transparent_logo_to_square(&img_bg);
        let png_big = encode_resized_png_for_hicon(&sq_bg, 128).expect("encode 128x128 PNG");
        let hicon_big = unsafe {
            CreateIconFromResourceEx(
                png_big.as_ptr(),
                png_big.len() as u32,
                1,
                0x00030000,
                128,
                128,
                0,
            )
        };
        assert_ne!(
            hicon_big, 0,
            "CreateIconFromResourceEx must succeed for 128x128 downscaled logo_bg.png"
        );

        let img_small = image::load_from_memory(logo_with_bg_bytes)
            .expect("load logo.png")
            .to_rgba8();
        let png_small = encode_resized_png_for_hicon(&img_small, 32).expect("encode 32x32 PNG");
        let hicon_small = unsafe {
            CreateIconFromResourceEx(
                png_small.as_ptr(),
                png_small.len() as u32,
                1,
                0x00030000,
                32,
                32,
                0,
            )
        };
        assert_ne!(
            hicon_small, 0,
            "CreateIconFromResourceEx must succeed for 32x32 downscaled logo.png"
        );
    }

    #[test]
    fn test_multi_monitor_placement_restoration_and_clamping() {
        let monitors = vec![
            ConnectedMonitor {
                name: "\\\\.\\DISPLAY1".to_string(),
                monitor_rect: [0, 0, 2560, 1440],
                work_rect: [0, 0, 2560, 1392],
            },
            ConnectedMonitor {
                name: "\\\\.\\DISPLAY2".to_string(),
                monitor_rect: [-1920, 0, 0, 1080],
                work_rect: [-1920, 0, 0, 1032],
            },
        ];

        // 1. Exact restoration on secondary negative-X monitor (DISPLAY2)
        let mut ws = crate::config::WindowState::default();
        ws.physical_x = Some(-1500);
        ws.physical_y = Some(120);
        ws.monitor_name = Some("\\\\.\\DISPLAY2".to_string());
        ws.monitor_rect = Some([-1920, 0, 0, 1080]);
        ws.monitor_rel_x = Some((-1500 - (-1920)) as f32 / 1920.0);
        ws.monitor_rel_y = Some(120.0 / 1080.0);

        let (pos, mon) = compute_restored_monitor_position(&ws, &monitors, 400, 230, 1.0)
            .expect("should resolve DISPLAY2");
        assert_eq!(mon.name, "\\\\.\\DISPLAY2");
        assert_eq!(pos, [-1500, 120]);

        // 2. If DISPLAY2 was unplugged and only DISPLAY1 remains, window maps proportionally onto DISPLAY1
        let single_monitor = vec![monitors[0].clone()];
        let (pos_fallback, mon_fallback) =
            compute_restored_monitor_position(&ws, &single_monitor, 400, 230, 1.0)
                .expect("should fallback to DISPLAY1");
        assert_eq!(mon_fallback.name, "\\\\.\\DISPLAY1");
        assert!(
            pos_fallback[0] >= 0 && pos_fallback[0] <= 2560 - 400,
            "X must be clamped inside DISPLAY1 work area: {:?}",
            pos_fallback
        );
        assert!(
            pos_fallback[1] >= 0 && pos_fallback[1] <= 1392 - 230,
            "Y must be clamped inside DISPLAY1 work area: {:?}",
            pos_fallback
        );
    }

    #[test]
    fn test_magnetic_snap_and_dock_edge_detection() {
        let work = [0, 0, 1920, 1040];
        // Near top-left corner (within 18px) snaps to (0, 0) with Top edge
        let (pos, edge) = compute_magnetic_snap_position([12, 10, 412, 210], work, 18)
            .expect("should snap near top-left");
        assert_eq!(pos, [0, 0]);
        assert_eq!(edge, Some(DockEdge::Top));

        // Near bottom-right corner snaps cleanly flush to right & bottom
        let (pos_br, edge_br) =
            compute_magnetic_snap_position([1508, 830, 1908, 1030], work, 18)
                .expect("should snap near bottom-right");
        assert_eq!(pos_br, [1520, 840]);
        assert_eq!(edge_br, Some(DockEdge::Bottom));

        // Center of screen should not snap
        assert!(compute_magnetic_snap_position([500, 400, 900, 600], work, 18).is_none());
    }
}
