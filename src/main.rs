#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use eframe::egui;
use project_tracker::db::Database;
use project_tracker::icon;
use std::path::PathBuf;

use crate::app::UiPersistence;

const APP_NAME: &str = "Project Tracker";

/// `PROJECT_TRACKER_DB` overrides the location (useful for trying things out
/// without touching real data). Otherwise use the platform data directory,
/// e.g. `%APPDATA%\ProjectTracker\data\projects.db` on Windows.
fn database_path() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("PROJECT_TRACKER_DB") {
        return Ok(PathBuf::from(p));
    }
    directories::ProjectDirs::from("", "", "ProjectTracker")
        .map(|dirs| dirs.data_dir().join("projects.db"))
        .ok_or_else(|| "Could not determine an application data directory.".to_string())
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([700.0, 400.0])
            .with_app_id("ProjectTracker")
            .with_icon(std::sync::Arc::new(egui::IconData {
                rgba: icon::render(),
                width: icon::SIZE,
                height: icon::SIZE,
            })),
        ..Default::default()
    };

    let opened = database_path().and_then(|path| {
        Database::open(&path)
            .map(|db| (db, path.clone()))
            .map_err(|e| format!("Could not open the database at {}:\n\n{e}", path.display()))
    });

    match opened {
        Ok((db, path)) => eframe::run_native(
            APP_NAME,
            options,
            Box::new(|cc| {
                let persist: UiPersistence = cc
                    .storage
                    .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
                    .unwrap_or_default();
                Ok(Box::new(app::TrackerApp::new(db, path, persist)))
            }),
        ),
        Err(message) => eframe::run_native(
            APP_NAME,
            options,
            Box::new(|_cc| Ok(Box::new(StartupError(message)))),
        ),
    }
}

/// Shown instead of the main window when the database can't be opened.
struct StartupError(String);

impl eframe::App for StartupError {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Project Tracker could not start");
            ui.add_space(8.0);
            ui.label(&self.0);
            ui.add_space(8.0);
            ui.label("No data has been changed. Close this window once the problem is resolved.");
        });
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        _ = (ctx, frame);
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {}

    fn on_exit(&mut self) {}

    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(30)
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // NOTE: a bright gray makes the shadows of the windows look weird.
        // We use a bit of transparency so that if the user switches on the
        // `transparent()` option they get immediate results.
        egui::Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32()

        // _visuals.window_fill() would also be a natural choice
    }

    fn persist_egui_memory(&self) -> bool {
        true
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, _raw_input: &mut egui::RawInput) {}
}
