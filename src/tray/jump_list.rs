//! Native Windows 10/11 Taskbar Jump List ("Tasks" + "Audio Devices" right-click menu on the
//! taskbar icon, just like Steam/Chrome) and instant single-instance Named Pipe IPC forwarding.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{Interface, GUID, HSTRING, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{ReadFile, PIPE_ACCESS_INBOUND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};
use windows::Win32::UI::Shell::{
    DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW,
    SetCurrentProcessExplicitAppUserModelID, ShellLink,
};

use crate::audio::EndpointDirection;
use crate::config::ButtonConfig;

pub const LYRE_APP_USER_MODEL_ID: &str = "com.lyre.audioswitcher";
const IPC_PIPE_NAME: &str = r"\\.\pipe\LyreTaskbarJumpListIpc";

// PKEY_Title = {F29F85E0-4FF9-1068-AB91-08002B27B3D9}, pid = 2
const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xF29F85E0_4FF9_1068_AB91_08002B27B3D9),
    pid: 2,
};

/// Actions invocable from the Windows Taskbar right-click Jump List.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpListCommand {
    SwitchButton(String),
    ToggleMuteOutputs,
    ToggleMuteInputs,
    OpenVisualizerStudio,
    ToggleMinimalist,
    ShowWindow,
}

impl JumpListCommand {
    /// Parses a Jump List CLI invocation from `std::env::args()`.
    pub fn parse_from_args<I, S>(args: I) -> Option<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut iter = args.into_iter().skip(1);
        while let Some(arg) = iter.next() {
            match arg.as_ref() {
                "--task-switch" => {
                    if let Some(id) = iter.next() {
                        let id_s = id.as_ref().trim();
                        if !id_s.is_empty() {
                            return Some(Self::SwitchButton(id_s.to_string()));
                        }
                    }
                }
                "--task-mute-outputs" => return Some(Self::ToggleMuteOutputs),
                "--task-mute-inputs" => return Some(Self::ToggleMuteInputs),
                "--task-visualizer" => return Some(Self::OpenVisualizerStudio),
                "--task-minimalist" => return Some(Self::ToggleMinimalist),
                "--task-show" => return Some(Self::ShowWindow),
                _ => {}
            }
        }
        None
    }

    pub fn encode_wire(&self) -> String {
        match self {
            Self::SwitchButton(id) => format!("switch:{}\n", id),
            Self::ToggleMuteOutputs => "mute_outputs\n".to_string(),
            Self::ToggleMuteInputs => "mute_inputs\n".to_string(),
            Self::OpenVisualizerStudio => "visualizer\n".to_string(),
            Self::ToggleMinimalist => "minimalist\n".to_string(),
            Self::ShowWindow => "show\n".to_string(),
        }
    }

    pub fn decode_wire(raw: &str) -> Option<Self> {
        let line = raw.trim();
        if let Some(id) = line.strip_prefix("switch:") {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                return Some(Self::SwitchButton(trimmed.to_string()));
            }
        }
        match line {
            "mute_outputs" => Some(Self::ToggleMuteOutputs),
            "mute_inputs" => Some(Self::ToggleMuteInputs),
            "visualizer" => Some(Self::OpenVisualizerStudio),
            "minimalist" => Some(Self::ToggleMinimalist),
            "show" => Some(Self::ShowWindow),
            _ => None,
        }
    }
}

/// Sets the process explicit AppUserModelID so Windows 10/11 binds the Jump List reliably
/// to both the running taskbar button and any pinned taskbar / Start Menu shortcut.
pub fn set_process_app_user_model_id() {
    unsafe {
        let wide = HSTRING::from(LYRE_APP_USER_MODEL_ID);
        let _ = SetCurrentProcessExplicitAppUserModelID(&wide);
    }
}

/// Attempts to forward a Jump List command instantaneously to an already-running Lyre instance
/// via the local Windows Named Pipe (`\\.\pipe\LyreTaskbarJumpListIpc`).
/// Returns `true` if delivered (caller should exit immediately without spawning a second window).
pub fn try_forward_command_to_running_instance(cmd: &JumpListCommand) -> bool {
    if let Ok(mut pipe) = std::fs::OpenOptions::new().write(true).open(IPC_PIPE_NAME) {
        let wire = cmd.encode_wire();
        if pipe.write_all(wire.as_bytes()).is_ok() {
            let _ = pipe.flush();
            return true;
        }
    }
    false
}

/// Background Named Pipe server that receives Jump List commands from Windows Taskbar clicks
/// and wakes up the `egui` UI loop immediately.
pub struct JumpListIpcServer {
    queue: Arc<Mutex<VecDeque<JumpListCommand>>>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
    stop: Arc<AtomicBool>,
}

impl JumpListIpcServer {
    pub fn start(initial_command: Option<JumpListCommand>) -> Self {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(cmd) = initial_command {
            if let Ok(mut q) = queue.lock() {
                q.push_back(cmd);
            }
        }
        let egui_ctx: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));

        let q_bg = queue.clone();
        let ctx_bg = egui_ctx.clone();
        let stop_bg = stop.clone();

        let _ = std::thread::Builder::new()
            .name("lyre-jumplist-ipc".to_string())
            .spawn(move || {
                run_pipe_server_loop(q_bg, ctx_bg, stop_bg);
            });

        Self {
            queue,
            egui_ctx,
            stop,
        }
    }

    pub fn set_egui_context(&self, ctx: egui::Context) {
        if let Ok(mut g) = self.egui_ctx.lock() {
            *g = Some(ctx);
        }
    }

    pub fn poll_commands(&self) -> Vec<JumpListCommand> {
        if let Ok(mut q) = self.queue.lock() {
            q.drain(..).collect()
        } else {
            Vec::new()
        }
    }
}

impl Drop for JumpListIpcServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Unblock ConnectNamedPipe cleanly if waiting
        let _ = std::fs::OpenOptions::new().write(true).open(IPC_PIPE_NAME);
    }
}

fn run_pipe_server_loop(
    queue: Arc<Mutex<VecDeque<JumpListCommand>>>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
    stop: Arc<AtomicBool>,
) {
    let pipe_wide: Vec<u16> = IPC_PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();

    while !stop.load(Ordering::Relaxed) {
        unsafe {
            let handle = CreateNamedPipeW(
                PCWSTR::from_raw(pipe_wide.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                4,
                512,
                512,
                0,
                None,
            );
            if handle == INVALID_HANDLE_VALUE {
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }

            let connected = ConnectNamedPipe(handle, None).is_ok();
            if connected && !stop.load(Ordering::Relaxed) {
                let mut buf = [0u8; 512];
                let mut bytes_read: u32 = 0;
                if ReadFile(handle, Some(&mut buf), Some(&mut bytes_read), None).is_ok()
                    && bytes_read > 0
                {
                    let msg = String::from_utf8_lossy(&buf[..bytes_read as usize]);
                    if let Some(cmd) = JumpListCommand::decode_wire(&msg) {
                        if let Ok(mut q) = queue.lock() {
                            q.push_back(cmd);
                        }
                        if let Ok(g) = egui_ctx.lock() {
                            if let Some(ctx) = g.as_ref() {
                                ctx.request_repaint();
                            }
                        }
                    }
                }
            }

            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
        }
    }
}

/// Asynchronously updates the Windows 10/11 Taskbar Jump List with:
/// - **Audio Devices** custom category (quick-switch directly to your configured outputs & mics)
/// - **Tasks** standard category (`Toggle Mute Outputs`, `Toggle Mute Microphones`,
///   `Visualizer Studio`, `Toggle Minimalist Mode`, `Show Lyre`)
pub fn update_taskbar_jump_list_async(buttons: &[ButtonConfig]) {
    let items: Vec<(String, String, EndpointDirection)> = buttons
        .iter()
        .take(6)
        .map(|b| (b.id.clone(), b.title.clone(), b.direction))
        .collect();

    let _ = std::thread::Builder::new()
        .name("lyre-jumplist-sync".to_string())
        .spawn(move || {
            let _ = apply_taskbar_jump_list(&items);
        });
}

fn apply_taskbar_jump_list(buttons: &[(String, String, EndpointDirection)]) -> Result<(), String> {
    let exe_path = std::env::current_exe()
        .map_err(|e| format!("current_exe failed: {e}"))?
        .to_string_lossy()
        .to_string();

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = apply_taskbar_jump_list_com(&exe_path, buttons);
        CoUninitialize();
        res
    }
}

unsafe fn apply_taskbar_jump_list_com(
    exe_path: &str,
    buttons: &[(String, String, EndpointDirection)],
) -> Result<(), String> {
    let dest_list: ICustomDestinationList =
        CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance(DestinationList) failed: {e}"))?;

    let app_id = HSTRING::from(LYRE_APP_USER_MODEL_ID);
    let _ = dest_list.SetAppID(&app_id);

    let mut min_slots: u32 = 0;
    let _removed: IObjectArray = dest_list
        .BeginList(&mut min_slots)
        .map_err(|e| format!("BeginList failed: {e}"))?;

    // 1. Custom Category: "Audio Devices" (configured output & mic quick-switchers)
    if !buttons.is_empty() {
        let dev_collection: IObjectCollection =
            CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(EnumerableObjectCollection) failed: {e}"))?;

        for (id, title, dir) in buttons {
            let display_title = match dir {
                EndpointDirection::Output => format!("Switch to {}", title),
                EndpointDirection::Input => format!("Mic: {}", title),
            };
            let args = format!("--task-switch {}", id);
            if let Ok(link) = create_jump_list_link(exe_path, &args, &display_title) {
                let _ = dev_collection.AddObject(&link);
            }
        }

        let dev_array: IObjectArray = dev_collection
            .cast()
            .map_err(|e| format!("cast IObjectArray failed: {e}"))?;
        let cat_name = HSTRING::from("Audio Devices");
        let _ = dest_list.AppendCategory(&cat_name, &dev_array);
    }

    // 2. Standard "Tasks" section (studio controls, just like Steam / Chrome)
    let tasks_collection: IObjectCollection =
        CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance(EnumerableObjectCollection) failed: {e}"))?;

    let tasks = [
        ("--task-mute-outputs", "Toggle Mute Outputs"),
        ("--task-mute-inputs", "Toggle Mute Microphones"),
        ("--task-visualizer", "Visualizer Studio"),
        ("--task-minimalist", "Toggle Minimalist Mode"),
        ("--task-show", "Show Lyre"),
    ];

    for (args, title) in tasks {
        if let Ok(link) = create_jump_list_link(exe_path, args, title) {
            let _ = tasks_collection.AddObject(&link);
        }
    }

    let tasks_array: IObjectArray = tasks_collection
        .cast()
        .map_err(|e| format!("cast tasks IObjectArray failed: {e}"))?;
    let _ = dest_list.AddUserTasks(&tasks_array);

    dest_list
        .CommitList()
        .map_err(|e| format!("CommitList failed: {e}"))?;
    Ok(())
}

unsafe fn create_jump_list_link(
    exe_path: &str,
    arguments: &str,
    title: &str,
) -> Result<IShellLinkW, String> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
        .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;

    let exe_w = HSTRING::from(exe_path);
    let args_w = HSTRING::from(arguments);
    let desc_w = HSTRING::from(title);

    link.SetPath(&exe_w)
        .map_err(|e| format!("SetPath failed: {e}"))?;
    link.SetArguments(&args_w)
        .map_err(|e| format!("SetArguments failed: {e}"))?;
    link.SetDescription(&desc_w)
        .map_err(|e| format!("SetDescription failed: {e}"))?;
    let _ = link.SetIconLocation(&exe_w, 0);

    let prop_store: IPropertyStore = link
        .cast()
        .map_err(|e| format!("cast IPropertyStore failed: {e}"))?;
    let prop_val = PROPVARIANT::from(title);
    prop_store
        .SetValue(&PKEY_TITLE, &prop_val)
        .map_err(|e| format!("SetValue(PKEY_Title) failed: {e}"))?;
    prop_store
        .Commit()
        .map_err(|e| format!("IPropertyStore::Commit failed: {e}"))?;

    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_roundtrips_jump_list_commands() {
        let cmd = JumpListCommand::parse_from_args(["lyre.exe", "--task-switch", "btn-123"]);
        assert_eq!(cmd, Some(JumpListCommand::SwitchButton("btn-123".to_string())));

        let wire = cmd.unwrap().encode_wire();
        assert_eq!(
            JumpListCommand::decode_wire(&wire),
            Some(JumpListCommand::SwitchButton("btn-123".to_string()))
        );

        assert_eq!(
            JumpListCommand::parse_from_args(["lyre.exe", "--task-visualizer"]),
            Some(JumpListCommand::OpenVisualizerStudio)
        );
        assert_eq!(
            JumpListCommand::decode_wire(&JumpListCommand::ToggleMuteOutputs.encode_wire()),
            Some(JumpListCommand::ToggleMuteOutputs)
        );
    }
}
