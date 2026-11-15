use eframe::egui;
use crate::models::project::Project;

pub fn project_detail_view(ui: &mut egui::Ui, project: &Project) {
    ui.heading(&project.name);
    
    ui.label(format!("Status: {:?}", project.status));
    ui.label(&project.description);
    
    if let Some(url) = &project.repository_url {
        ui.hyperlink(url);
    }
    
    if let Some(dir) = &project.local_directory {
        ui.label(format!("Local Directory: {}", dir));
    }
    
    if let Some(action) = &project.next_action {
        ui.label(format!("Next Action: {}", action));
    }
    
    ui.separator();
    
    if !project.technologies.is_empty() {
        ui.label("Technologies:");
        for tech in &project.technologies {
            ui.label(format!("- {}", tech));
        }
    }
    
    if !project.skills.is_empty() {
        ui.label("Skills:");
        for skill in &project.skills {
            ui.label(format!("- {}", skill));
        }
    }
}