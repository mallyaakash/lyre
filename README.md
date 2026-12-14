<div align="center">
  <img src="logo.png" alt="Lyre Logo" width="128" height="128" />

  # Lyre

  **A lightweight, ultra-fast Windows 10/11 desktop utility built in Rust for single-click audio & microphone switching, live wireless battery telemetry, and GPU-accelerated audio visualizers.**

</div>

---

**Lyre** switches default audio output (`eRender`) and microphone input (`eCapture`) devices across all Windows roles (`eConsole`, `eMultimedia`, `eCommunications`) in a single click — with native **SteelSeries Sonar** multi-channel routing, real-time **WASAPI Loopback FFT** visualizers, and a clean Matte Obsidian hardware aesthetic.

---

## Key Features

- **Single-Click Sonar-First Switching:**
  - Switches all Windows roles (`eConsole`, `eMultimedia`, `eCommunications`) via CoreAudio (`IPolicyConfig`), with verified **SteelSeries Sonar** routing across all 4 output channels (`game`, `chat`, `media`, `aux`) + `mic` and automatic fallback on non-Sonar PCs.
  - Built-in unplugged-device guard, stale endpoint ID self-healing, and per-app audio routing cleanup.
- **Live Wireless Headset Battery & Sleep Telemetry:**
  - Non-blocking Win32 HID battery reader for **SteelSeries Arctis Nova 7 (Gen 1 & Gen 2)** USB dongles (`0xB0` status reports) displaying live charge %, animated liquid charging shimmer inside the battery bar, and an amber vector **Zzz** icon when asleep.
- **5 GPU-Accelerated Real-Time Audio Visualizers + Visualizer Studio:**
  - Powered by a pure-Rust **1024-point / 32-band Radix-2 FFT** WASAPI Loopback engine and VSync-locked `egui::Mesh` shaders with **Hybrid Calm Standby** (zero blinking on pauses):
    1. **Studio VU** — Smooth GPU vertical gradient rising meter with illuminated crest line.
    2. **FFT Spectrum** — 32-band GPU gradient EQ with mirror reflection and Newtonian gravity peak-hold caps.
    3. **Orbital Halo** — Dual-layer 48-ray radial FFT halo with GPU aura fan and bass-accelerated momentum.
    4. **Liquid Aurora** — 3-layer 64-segment GPU triangle-strip silk waves driven by live Bass, Mids, and Treble.
    5. **Pulse & Scope** — Beat-spawned expanding shockwave rings paired with a trigger-stabilized 3-pass CRT phosphor oscilloscope.
  - Right-click → **Visualizer Style…** opens **Visualizer Studio**, showing all 5 visualizers running live side-by-side.
- **Hover + Scroll-Wheel Volume & Middle-Click Mute:**
  - Hover any button card and scroll to adjust volume in **2% increments** with an auto-fading HUD readout (`VOL XX%`).
  - **Middle-Click** any card to mute/unmute that specific device, or bulk-mute all outputs / microphones from the toolbar or context menu.
- **Desktop Layout, Snapping & Dock Modes:**
  - **Minimalist Frameless Mode** (`F2` or `Ctrl + ,`), **Compact Horizontal Strip** pill layout, **Magnetic Screen-Edge Snapping**, and **Dock / Auto-Hide on Edge** with smooth slide-out on hover.
  - **Hide from Taskbar (Tray Only)** keeps Lyre floating on your desktop while removing its Taskbar button for a clean taskbar.
- **Native Windows Taskbar Jump List Tasks:**
  - Right-click Lyre on the Windows Taskbar to quick-switch your configured **Audio Devices** or run global **Tasks** (`Toggle Mute Outputs`, `Toggle Mute Microphones`, `Visualizer Studio`, `Toggle Minimalist Mode`, `Show Lyre`) via instant single-instance Named Pipe IPC.
- **Audio Device Watchdog:**
  - Optional per-button **Auto-Switch on Connect** rules that automatically switch when a headset powers on or a DAC is plugged in, with automatic fallback on unplug.
- **Full Button Customization:**
  - 7 crisp built-in SVG presets plus custom transparent `.png`, `.webp`, `.svg`, `.ico`, and `.jpg` icons, custom accent colors, number badges, `Bitcount Prop Single` labels, drag-and-drop grid reordering, Dark/Light themes, and **Launch at Windows Startup**.

---

## Building from Source

### Prerequisites
- Windows 10 or Windows 11
- [Rust toolchain](https://rustup.rs/) (`stable-x86_64-pc-windows-msvc`)

### Build & Run
```powershell
cargo test -- --test-threads=1
cargo build --release
.\target\release\lyre.exe
```
