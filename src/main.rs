#![allow(dead_code)]

// This is a placeholder for now - we'll implement the full app later
// For now, let's just make sure our core modules compile

mod database;
mod models;

fn main() {
    println!("Project tracker components compiled successfully!");

    // Test that our models work
    let project =
        models::project::Project::new("Test Project".to_string(), "Test description".to_string());
    println!("Created project: {}", project.name);
}
