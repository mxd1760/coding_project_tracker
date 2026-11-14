// Main entry point for the coding project tracker application
// Uses eframe for embedding a GUI in your desktop environment

mod models;
mod db;
use std::path::PathBuf;

use eframe::egui::{self, RichText};
pub use models::{Project, ProjectStatus, Tag, TagCategory};
pub use db::Database;

const DEFAULT_DB_PATH: &str = "coding_project_tracker.db";

fn main() -> eframe::Result<()> {
    let native_options = eframe::NativeOptions {
        // viewport: egui::ViewportBuilder::extents(1024.0, 768.0).build(),
        ..Default::default()
    };

    eframe::run_native(
        "Coding Project Tracker",
        native_options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}


struct App {
    db: Database,
    projects: Vec<Project>,
    show_add_dialog: bool,
    new_project_name: String,
    new_project_description: String,
    new_project_github_url: String,
    new_project_technologies: String,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let db_path = PathBuf::from(DEFAULT_DB_PATH);
        let db = Database::open(&db_path).unwrap_or_else(|e| panic!("Database error: {:?}", e));
        let projects = match db.search_projects("") {
            Ok(result) => result,
            Err(e) => {
                eprintln!("Failed to load projects: {:?}", e);
                vec![]
            }
        };
        Self {
            db,
            projects,
            show_add_dialog: false,
            new_project_name: String::new(),
            new_project_description: String::new(),
            new_project_github_url: String::new(),
            new_project_technologies: String::new(),
        }
    }

    
}

impl eframe::App for App{
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .show(ctx, |ui| {
                ui.heading("Coding Project Tracker");
                ui.separator();
                // Project list
                if self.projects.is_empty() {
                    ui.label(RichText::new("No projects yet"));
                } else {
                    for project in &self.projects {
                        ui.label(RichText::new(&project.name).strong());
                        if let Some(desc) = &project.description {
                            ui.label(RichText::new(desc));
                        }
                        ui.separator();
                    }
                }

                if ui.button("New Project").clicked() {
                    self.show_add_dialog = true;
                }
            });
    }
}


