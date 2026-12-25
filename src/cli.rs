//! The kernway program: `src/main.rs` runs it with the built-in modules; a
//! program built on the `kernway` library may add modules of its own with
//! [`crate::modules::extend`] first, then call [`main`].
//!
//! Modes:
//! * `kernway --version` – print the version and exit; `--help` – how it is started.
//! * `kernway --jdwp-dap` – headless: serve the built-in Java (JDWP) debug
//!   adapter as a standard DAP server over stdin/stdout, so any DAP client
//!   (VS Code, Neovim, another kernway) can use it.
//! * anything else – start the GUI. All other arguments (`[folder] [file[:line]…]`,
//!   `--bp FILE:LINE`, `--attach HOST:PORT`, `--debug NAME`) are parsed by
//!   [`crate::app::App::new`].

/// What `kernway --help` prints.
const HELP: &str = "\
kernway [folder] [file[:line]...]   open a folder and files, in a window
  --bp FILE:LINE                    set a breakpoint (repeatable)
  --attach HOST:PORT                debug a running Java program
  --debug NAME                      start a debug configuration
  --configurations[=NAME]           open Run/Debug Configurations
kernway mcp                         tools for AI agents (Model Context Protocol, stdio)
kernway --jdwp-dap                  Java debug adapter (DAP, stdio)
kernway history snapshot|size       Local History
kernway module keygen|sign|sign-builtin|verify
kernway --version | --help";

/// Run kernway with the command line it was given.
pub fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Print the version and exit without opening a window (CI smoke test, bug reports).
    // On Windows the release build has no console, but a redirected stdout (pipe,
    // file) still receives the line.
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("kernway {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // (An agent that asked for it had a window opened on the person's screen.)
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    // Module signatures: `kernway module keygen|sign|sign-builtin|verify` (src/module/sign.rs).
    if args.first().map(String::as_str) == Some("module") {
        std::process::exit(crate::module::sign::cli(&args[1..], &crate::modules::builtin_for_signing));
    }
    // Local History from the command line: `kernway history snapshot|size` (src/history.rs).
    if args.first().map(String::as_str) == Some("history") {
        std::process::exit(crate::history::cli(&args[1..]));
    }
    // Standard DAP server over stdio for the built-in Java adapter (usable by any DAP client).
    if args.first().map(String::as_str) == Some("--jdwp-dap") {
        crate::jdwp::adapter::serve_stdio();
        return Ok(());
    }
    // Model Context Protocol server over stdio: lets Claude Code and other
    // agents drive the running kernway window (see src/automation).
    if args.first().map(String::as_str) == Some("mcp") {
        // The bridge lists the modules' tools too, without a window to load them.
        crate::modules::register_builtin_tools();
        crate::automation::mcp::serve_stdio();
        return Ok(());
    }
    // Starting: an MCP call meanwhile waits for this window instead of opening a second.
    crate::automation::server::mark_starting();
    // A panic is written to `<config>/kernway/crash.log` (with its backtrace)
    // before the app goes: launched from the Dock, stderr is lost.
    crate::crash::install();
    // What the person does and how the UI copes (clicks, dialogs, stalls)
    // and every MCP call, by level: `<config>/kernway/logs/kernway-studio.log`.
    crate::applog::init();
    // Files opened with kernway from Finder: their handler must be there before
    // AppKit finishes launching (a file can be what launches kernway).
    // The Dock icon's New Window too.
    #[cfg(target_os = "macos")]
    {
        crate::macos_open::register();
        crate::macos_dock::register();
    }
    // Debug adapters (and the programs they ran) left by a kernway that was
    // force-quit or crashed: kill them in the background.
    std::thread::spawn(crate::dap::transport::orphans::reap);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(crate::brand::name())
            // Linux (Wayland): matches kernway.desktop, so the shell shows its icon.
            .with_app_id("kernway")
            .with_inner_size([1400.0, 900.0])
            // Opens filling the screen (an IDE wants the room); the size above
            // is the one it returns to when un-maximized.
            .with_maximized(true)
            .with_min_inner_size([640.0, 400.0])
            .with_icon(std::sync::Arc::new(crate::brand::icon())),
        // Only the fonts kernway ships (theme::install_fonts): the same look on every OS.
        system_font_fallback: false,
        #[cfg(windows)]
        wgpu_options: windows_frames(),
        ..Default::default()
    };
    eframe::run_native("kernway", options, Box::new(move |cc| {
        Ok(Box::new(crate::app::App::new(cc, args)))
    }))
}

/// Windows: how kernway's frames reach the screen, so that dragging the
/// window's edge is as smooth as on macOS — no black band where the window
/// grew, no stutter.
///
/// * DirectX 12 first (Vulkan, then OpenGL, where it is missing): Windows'
///   own GPU interface, its swap chain resized cheaply.
/// * Its swap chain presented through DirectComposition (as Chromium and
///   Zed do), not from the window itself: while the window grows, Windows
///   shows the last frame stretched instead of an unpainted (black) area.
/// * One frame queued at most: each size drawn now, not two frames late.
///
/// `WGPU_BACKEND` (dx12, vulkan, gl) and `WGPU_DX12_PRESENTATION_SYSTEM`
/// (visual, hwnd) still choose, to compare on a given machine.
#[cfg(windows)]
fn windows_frames() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{self, wgpu};
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual.with_env();
    setup.native_adapter_selector = Some(std::sync::Arc::new(|adapters, surface| {
        adapters
            .iter()
            .filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)))
            .min_by_key(|a| {
                let info = a.get_info();
                adapter_rank(info.backend, info.device_type)
            })
            .cloned()
            .ok_or_else(|| "no GPU adapter can draw to the window".to_string())
    }));
    egui_wgpu::WgpuConfiguration {
        surface: egui_wgpu::SurfaceConfig { present_mode: wgpu::PresentMode::AutoVsync, desired_maximum_frame_latency: Some(1) },
        wgpu_setup: setup.into(),
        ..Default::default()
    }
}

/// The order adapters are tried in on Windows, lowest first: DirectX 12,
/// then Vulkan, then OpenGL; within one, a discrete GPU, an integrated one,
/// then the rest (a software one — WARP — last).
#[cfg_attr(not(windows), allow(dead_code))]
fn adapter_rank(backend: eframe::wgpu::Backend, device: eframe::wgpu::DeviceType) -> (u8, u8) {
    use eframe::wgpu::{Backend, DeviceType};
    let b = match backend {
        Backend::Dx12 => 0,
        Backend::Vulkan => 1,
        Backend::Gl => 2,
        _ => 3,
    };
    let d = match device {
        DeviceType::DiscreteGpu => 0,
        DeviceType::IntegratedGpu => 1,
        DeviceType::VirtualGpu => 2,
        DeviceType::Other => 3,
        DeviceType::Cpu => 4,
    };
    (b, d)
}

#[cfg(test)]
mod tests {
    use super::adapter_rank;
    use eframe::wgpu::{Backend, DeviceType};

    /// Purpose: on Windows DirectX 12 is chosen over Vulkan and OpenGL
    /// whatever GPU they run on (its DirectComposition swap chain is what
    /// makes resizing smooth); within one interface, a real GPU over a
    /// software one.
    #[test]
    fn directx_12_on_a_real_gpu_first() {
        let mut all = vec![
            (Backend::Gl, DeviceType::DiscreteGpu),
            (Backend::Vulkan, DeviceType::DiscreteGpu),
            (Backend::Dx12, DeviceType::Cpu),
            (Backend::Dx12, DeviceType::IntegratedGpu),
            (Backend::Dx12, DeviceType::DiscreteGpu),
        ];
        all.sort_by_key(|(b, d)| adapter_rank(*b, *d));
        assert_eq!(all[0], (Backend::Dx12, DeviceType::DiscreteGpu));
        assert_eq!(all[1], (Backend::Dx12, DeviceType::IntegratedGpu));
        assert_eq!(all[2], (Backend::Dx12, DeviceType::Cpu), "WARP: still DirectX 12, before Vulkan");
        assert_eq!(all[3].0, Backend::Vulkan);
        assert_eq!(all[4].0, Backend::Gl);
    }
}
