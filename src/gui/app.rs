use eframe::egui;
use crate::models::project::Project;
use crate::database::connection::Database;

// #[derive(Debug)]
pub struct ProjectTrackerApp {
    database: Database,
    projects: Vec<Project>,
    selected_project: Option<usize>,
    search_query: String,
    filter_status: Option<String>,
    filter_technology: Option<String>,
    filter_skill: Option<String>,
}

impl ProjectTrackerApp {
    pub fn new(database: Database) -> Self {
        let mut app = Self {
            database,
            projects: Vec::new(),
            selected_project: None,
            search_query: String::new(),
            filter_status: None,
            filter_technology: None,
            filter_skill: None,
        };
        
        app.refresh_projects();
        app
    }
    
    fn refresh_projects(&mut self) {
        // Implementation would fetch projects from database
        // This is a placeholder for now
        self.projects.clear();
    }
}

impl eframe::App for ProjectTrackerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Personal Project Tracker");
            
            // Search and filter controls
            ui.horizontal(|ui| {
                ui.label("Search:");
                ui.text_edit_singleline(&mut self.search_query);
                
                if ui.button("Clear").clicked() {
                    self.search_query.clear();
                }
            });
            
            // Status filter
            egui::ComboBox::from_label("Filter by Status")
                .selected_text(self.filter_status.as_ref().map_or("All".to_string(), |s| s.clone()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter_status, None, "All");
                    ui.selectable_value(&mut self.filter_status, Some("Planned".to_string()), "Planned");
                    ui.selectable_value(&mut self.filter_status, Some("Active".to_string()), "Active");
                    ui.selectable_value(&mut self.filter_status, Some("Paused".to_string()), "Paused");
                    ui.selectable_value(&mut self.filter_status, Some("Complete".to_string()), "Complete");
                    ui.selectable_value(&mut self.filter_status, Some("Archived".to_string()), "Archived");
                });
            
            // Project list
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (i, project) in self.projects.iter().enumerate() {
                    let selected = self.selected_project == Some(i);
                    if ui.selectable_label(selected, &project.name).clicked() {
                        self.selected_project = Some(i);
                    }
                }
            });
            
            // Project detail view
            if let Some(index) = self.selected_project {
                if index < self.projects.len() {
                    let project = &self.projects[index];
                    ui.separator();
                    ui.heading(&project.name);
                    ui.label(&project.description);
                }
            }
        });
    }
}