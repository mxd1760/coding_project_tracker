use eframe::egui;
use crate::models::project::Project;

pub fn project_list_view(ui: &mut egui::Ui, projects: &[Project], selected_project: &Option<usize>) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        for (i, project) in projects.iter().enumerate() {
            let selected = selected_project == &Some(i);
            if ui.selectable_label(selected, &project.name).clicked() {
                // Handle selection
            }
            
            ui.horizontal(|ui| {
                ui.label(format!("Status: {:?}", project.status));
                ui.label(format!("Updated: {}", project.updated_at.format("%Y-%m-%d")));
            });
            
            ui.separator();
        }
    });
}