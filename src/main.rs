#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod app;
pub mod audio;
pub mod config;
pub mod tray;
pub mod ui;

use eframe::egui::{self, ViewportBuilder};

use crate::app::LyreApp;
use crate::audio::AudioEngine;
use crate::config::load_or_init_config;
use crate::tray::jump_list::{
    set_process_app_user_model_id, try_forward_command_to_running_instance, JumpListCommand,
    JumpListIpcServer, LYRE_APP_USER_MODEL_ID,
};
use crate::tray::{load_embedded_egui_icon, TrayManager};

fn main() -> eframe::Result<()> {
    let _ = env_logger::try_init();

    // 0. Bind explicit AppUserModelID for Windows Taskbar Jump List, and handle instant
    //    single-instance forwarding when invoked via a Taskbar Jump List task click.
    set_process_app_user_model_id();
    let initial_jump_cmd = JumpListCommand::parse_from_args(std::env::args());
    if let Some(ref cmd) = initial_jump_cmd {
        if try_forward_command_to_running_instance(cmd) {
            return Ok(());
        }
    }
    let jump_ipc = JumpListIpcServer::start(initial_jump_cmd);

    // 1. Initialize Windows Core Audio COM engine & enumerate active Render/Capture endpoints
    let audio = AudioEngine::new().expect("Failed to initialize Windows Core Audio COM engine");

    // 2. Load configuration from %APPDATA%/Lyre/config.json (or auto-seed buttons on first run)
    let mut app_config = load_or_init_config(audio.snapshot());
    app_config.window.visible = true;

    // 3. Initialize Windows System Tray icon & native right-click context menu
    let tray_manager = TrayManager::new(app_config.window.always_on_top).ok();

    // 4. Configure eframe Viewport (shown on Windows Taskbar when visible, frameless in Minimalist Mode)
    let mut viewport = ViewportBuilder::default()
        .with_title("Lyre — Audio Switcher")
        .with_app_id(LYRE_APP_USER_MODEL_ID)
        .with_taskbar(!app_config.window.hide_from_taskbar)
        .with_resizable(!app_config.window.layout_locked)
        .with_decorations(!app_config.window.minimalist_mode)
        .with_inner_size([app_config.window.width, app_config.window.height])
        .with_min_inner_size([110.0, 68.0])
        .with_visible(true);

    if app_config.window.always_on_top {
        viewport = viewport.with_always_on_top();
    }

    if let Some(([px, py], _)) = crate::tray::win32_window::compute_restored_monitor_position(
        &app_config.window,
        &crate::tray::win32_window::enumerate_connected_monitors(),
        app_config.window.width.round() as i32,
        app_config.window.height.round() as i32,
        1.0,
    ) {
        viewport = viewport.with_position(egui::pos2(px as f32, py as f32));
    } else if let (Some(x), Some(y)) = (app_config.window.x, app_config.window.y) {
        viewport = viewport.with_position(egui::pos2(x, y));
    }

    if let Some(icon) = load_embedded_egui_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        vsync: true,
        multisampling: 0,
        hardware_acceleration: eframe::HardwareAcceleration::Preferred,
        ..Default::default()
    };

    eframe::run_native(
        "Lyre",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(LyreApp::new(
                cc,
                audio,
                app_config,
                tray_manager,
                jump_ipc,
            )))
        }),
    )
}
