#![allow(dead_code)]

// This is a placeholder for now - we'll implement the full app later
// For now, let's just make sure our core modules compile

use crate::{database::connection::Database, gui::app::ProjectTrackerApp};
use eframe::NativeOptions;
mod database;
mod models;
mod gui;

fn main() -> Result<(), eframe::Error> {
    // println!("Project tracker components compiled successfully!");

    // // Test that our models work
    // let project =
    //     models::project::Project::new("Test Project".to_string(), "Test description".to_string());
    // println!("Created project: {}", project.name);

    let database = Database::new("project.db")
        .expect("Failed to initialize database");

    let options = NativeOptions::default();

    eframe::run_native(
        "Project Tracker",
        options,
        Box::new(|_cc| Box::new(ProjectTrackerApp::new(database))),
    )
}
