#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod crypto;
mod editor_ui;
mod loader_ui;
mod profiles;
mod settings;
mod sftp_ui;
mod ssh;
mod terminal_ui;
mod theme;
mod win_drag;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RCT — SSH & SFTP Client")
            .with_decorations(false)
            .with_inner_size([1380.0, 840.0])
            .with_min_inner_size([980.0, 620.0]),
        ..Default::default()
    };

    eframe::run_native(
        "RCT — SSH & SFTP Client",
        options,
        Box::new(|cc| Ok(Box::new(app::RctApp::new(cc)))),
    )
}
