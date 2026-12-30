//! Arcanaeum: reads your Skyrim saves to find which mods each one needs,
//! and manages the game's load order. Built on egui and Patina.
#![recursion_limit = "256"] // the preview's state as one `json!` (ADR-0025)

// A release build on Windows opens no console window beside the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod analysis;
mod app;
mod character;
mod clearance;
mod config;
mod control;
mod dialogue;
mod dropdown;
mod edits;
mod fitjob;
mod gameapply;
mod features;
mod game;
mod gpu;
mod groups;
mod hair;
#[cfg(target_os = "linux")]
mod launch;
mod meshedit;
mod loader;
mod lookedit;
mod mod_search;
mod npcstats;
mod paintedit;
mod places;
mod preview;
mod sculpt;
mod shot;
mod shrink;
mod table;
mod voice;
mod voicelist;

/// The app id, which Wayland matches to the installed launcher for the icon.
const APP_ID: &str = "com.github.divanvisagie.Arcanaeum";

/// The window icon, rendered from `packaging/linux/arcanaeum.svg` by `make
/// icons`. On Wayland, GNOME shows the installed launcher's icon instead.
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../assets/arcanaeum-icon-128.png");

fn window_icon() -> egui::IconData {
    let icon = image::load_from_memory(WINDOW_ICON_PNG)
        .expect("embedded window icon should decode")
        .to_rgba8();
    let (width, height) = icon.dimensions();
    egui::IconData { rgba: icon.into_raw(), width, height }
}

fn main() -> eframe::Result {
    tracing_subscriber::fmt::init();
    // `arcanaeum shot ...`: draw models or an outfit to a PNG without a window (see shot.rs).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "shot") {
        std::process::exit(shot::run(&args[1..]));
    }
    // `arcanaeum ctl ...`: ask the running window what it shows, or for a picture of it (control.rs, ADR-0025).
    if args.first().is_some_and(|a| a == "ctl") {
        std::process::exit(control::client(&args[1..]));
    }
    let config = config::Config::load();
    let options = eframe::NativeOptions {
        viewport: patina::frame::viewport(
            egui::ViewportBuilder::default()
                .with_title("Arcanaeum")
                .with_app_id(APP_ID)
                .with_icon(window_icon())
                .with_inner_size([1280.0, 768.0])
                .with_min_inner_size([720.0, 420.0]),
            !config.system_title_bar,
        ),
        // The model preview is drawn on the GPU (ADR-0015), so the window has to be wgpu's.
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "arcanaeum",
        options,
        Box::new(|cc| {
            if let Some(render_state) = &cc.wgpu_render_state {
                gpu::install(render_state);
            }
            let mut app = app::App::new(cc, config);
            app.start_control(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn window_icon_decodes_at_its_size() {
        let icon = super::window_icon();
        assert_eq!((icon.width, icon.height), (128, 128));
    }
}
