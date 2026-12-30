#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[path = "../gui/mod.rs"]
mod gui;

use eframe::egui;
use std::env;
use std::path::PathBuf;

fn main() -> eframe::Result {
    let initial_path = env::args_os().nth(1).map(PathBuf::from);
    let icon = gui::scout_window_icon();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Scout — 초고속 디스크 분석기 & 파일 검색")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([860.0, 540.0])
            .with_icon(icon),
        multisampling: 4,
        ..Default::default()
    };

    eframe::run_native(
        "Scout",
        options,
        Box::new(move |cc| Ok(Box::new(gui::ScoutGuiApp::new(cc, initial_path)))),
    )
}
