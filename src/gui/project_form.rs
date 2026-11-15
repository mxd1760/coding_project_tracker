use eframe::egui;
use crate::models::project::{Project, ProjectStatus};

pub fn project_form(ui: &mut egui::Ui, project: &mut Project) {
    ui.heading("Project Details");
    
    ui.label("Name:");
    ui.text_edit_singleline(&mut project.name);
    
    ui.label("Description:");
    ui.text_edit_multiline(&mut project.description);
    
    ui.label("Repository URL:");
    ui.text_edit_singleline(&mut project.repository_url.as_mut().unwrap_or(&mut String::new()));
    
    ui.label("Local Directory:");
    ui.text_edit_singleline(&mut project.local_directory.as_mut().unwrap_or(&mut String::new()));
    
    egui::ComboBox::from_label("Status")
        .selected_text(format!("{:?}", project.status))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut project.status, ProjectStatus::Planned, "Planned");
            ui.selectable_value(&mut project.status, ProjectStatus::Active, "Active");
            ui.selectable_value(&mut project.status, ProjectStatus::Paused, "Paused");
            ui.selectable_value(&mut project.status, ProjectStatus::Complete, "Complete");
            ui.selectable_value(&mut project.status, ProjectStatus::Archived, "Archived");
        });
    
    ui.label("Next Action:");
    ui.text_edit_singleline(&mut project.next_action.as_mut().unwrap_or(&mut String::new()));
}