//! Keepsake desktop app entry point.

mod app;
mod format;
mod session;
mod ui;

use std::sync::Arc;

use eframe::egui;

use crate::app::KeepsakeApp;
use crate::ui::strings;

fn main() -> eframe::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let host = match keepsake_host::HostEnv::detect() {
        Ok(env) => env,
        Err(error) => {
            eprintln!("{}: {error}", strings::INIT_FAILED);
            std::process::exit(1);
        }
    };
    let host = Arc::new(keepsake_host::KeepsakeHost::new(host));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(strings::WINDOW_TITLE)
            .with_app_id("keepsake")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([820.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(strings::WINDOW_TITLE, options, Box::new(move |cc| Ok(Box::new(KeepsakeApp::new(cc, host)))))
}
