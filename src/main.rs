#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod brand_icon;
mod crypto;
mod editor_ui;
mod i18n;
mod known_hosts;
mod loader_ui;
mod local_fs_ui;
mod media_engine;
mod media_meta;
mod media_ui;
mod mcp_config;
mod mcp_server;
mod mcp_ssh;
mod mcp_ui;
mod profiles;
mod settings;
mod sftp_ui;
mod snow_ui;
mod ssh;
mod temp_cache;
mod terminal_ui;
mod theme;
mod tray;
mod updater;
mod win_drag;

use eframe::egui;
use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--mcp") {
        if let Err(e) = mcp_server::run_stdio_mode() {
            eprintln!("rct_rust --mcp error: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let bench_fps = args.iter().any(|a| a == "--bench-fps");
    if !bench_fps && !tray::acquire_single_instance_or_wake() {
        return Ok(());
    }
    let bench_out = args
        .iter()
        .position(|a| a == "--bench-out")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    // Wipe any temporary media preview files left by a previous crash / forced exit.
    temp_cache::cleanup_stale_sessions();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("RCT — SSH & SFTP Client")
        .with_decorations(false)
        .with_inner_size([1380.0, 840.0])
        .with_min_inner_size([980.0, 620.0]);
    if let Some(icon) = brand_icon::window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "RCT — SSH & SFTP Client",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::RctApp::new_with_bench(
                cc,
                bench_fps,
                bench_out.clone(),
            )))
        }),
    )
}
