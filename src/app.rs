//! egui application: state, views, and the actions they produce.
//!
//! Views never touch the database directly. They push [`Action`]s, which are
//! applied by [`TrackerApp::handle`] after the frame's UI has been laid out.

use chrono::Local;
use eframe::egui::{self, Color32, RichText};
use project_tracker::db::Database;
use project_tracker::model::{
    Project, ProjectForm, ProjectQuery, ProjectStatus, SortOrder, TagKind, parse_tags,
    validate_repo_url,
};
use std::path::{Path, PathBuf};

enum View {
    /// Nothing selected.
    Empty,
    /// Showing the project with this id.
    Detail(i64),
    /// Creating (`id: None`) or editing a project.
    Edit {
        id: Option<i64>,
        form: Box<ProjectForm>,
        errors: Vec<String>,
    },
}

enum Action {
    Select(i64),
    New,
    Edit(i64),
    Save,
    CancelEdit,
    RequestArchive(i64),
    ConfirmArchive(i64),
    CancelArchive,
    FilterByTag(TagKind, String),
    ClearFilters,
    Refresh,
}

pub struct TrackerApp {
    db: Database,
    db_path: PathBuf,
    query: ProjectQuery,
    /// Projects matching `query`, in display order.
    projects: Vec<Project>,
    /// The project shown in the detail view (may be filtered out of `projects`).
    current: Option<Project>,
    technologies: Vec<String>,
    skills: Vec<String>,
    view: View,
    confirm_archive: Option<i64>,
    message: Option<(String, bool)>,
}

impl TrackerApp {
    pub fn new(db: Database, db_path: PathBuf) -> Self {
        let mut app = TrackerApp {
            db,
            db_path,
            query: ProjectQuery::default(),
            projects: Vec::new(),
            current: None,
            technologies: Vec::new(),
            skills: Vec::new(),
            view: View::Empty,
            confirm_archive: None,
            message: None,
        };
        app.reload();
        app
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), false));
    }

    fn error(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), true));
    }

    /// Re-run the list query and refresh tag lists and the current project.
    fn reload(&mut self) {
        match self.db.list_projects(&self.query) {
            Ok(projects) => self.projects = projects,
            Err(e) => self.error(format!("Could not load projects: {e}")),
        }
        match (
            self.db.list_tags(TagKind::Technology),
            self.db.list_tags(TagKind::Skill),
        ) {
            (Ok(t), Ok(s)) => {
                self.technologies = t;
                self.skills = s;
            }
            (Err(e), _) | (_, Err(e)) => self.error(format!("Could not load tags: {e}")),
        }
        if let View::Detail(id) = self.view {
            self.load_current(id);
        }
    }

    fn load_current(&mut self, id: i64) {
        match self.db.get_project(id) {
            Ok(Some(p)) => {
                self.current = Some(p);
                self.view = View::Detail(id);
            }
            Ok(None) => {
                self.current = None;
                self.view = View::Empty;
                self.error(format!("Project {id} no longer exists."));
            }
            Err(e) => self.error(format!("Could not load project: {e}")),
        }
    }

    fn handle(&mut self, action: Action) {
        match action {
            Action::Select(id) => self.load_current(id),
            Action::New => {
                self.view = View::Edit {
                    id: None,
                    form: Box::default(),
                    errors: vec![],
                };
            }
            Action::Edit(id) => match self.db.get_project(id) {
                Ok(Some(p)) => {
                    self.view = View::Edit {
                        id: Some(id),
                        form: Box::new(ProjectForm::from_project(&p)),
                        errors: vec![],
                    }
                }
                Ok(None) => self.error(format!("Project {id} no longer exists.")),
                Err(e) => self.error(format!("Could not load project: {e}")),
            },
            Action::Save => self.save(),
            Action::CancelEdit => {
                self.view = match &self.view {
                    View::Edit { id: Some(id), .. } => View::Detail(*id),
                    _ => View::Empty,
                };
            }
            Action::RequestArchive(id) => self.confirm_archive = Some(id),
            Action::CancelArchive => self.confirm_archive = None,
            Action::ConfirmArchive(id) => {
                self.confirm_archive = None;
                match self.db.archive_project(id) {
                    Ok(p) => {
                        self.info(format!("Archived \"{}\".", p.name));
                        self.view = View::Detail(id);
                        self.reload();
                    }
                    Err(e) => self.error(format!("Could not archive project: {e}")),
                }
            }
            Action::FilterByTag(kind, name) => {
                match kind {
                    TagKind::Technology => self.query.technology = Some(name),
                    TagKind::Skill => self.query.skill = Some(name),
                }
                self.reload();
            }
            Action::ClearFilters => {
                self.query = ProjectQuery {
                    sort: self.query.sort,
                    ..Default::default()
                };
                self.reload();
            }
            Action::Refresh => self.reload(),
        }
    }

    fn save(&mut self) {
        let View::Edit { id, form, errors } = &mut self.view else {
            return;
        };
        let data = match form.validate() {
            Ok(data) => data,
            Err(errs) => {
                *errors = errs;
                return;
            }
        };
        let result = match *id {
            Some(id) => self.db.update_project(id, &data),
            None => self.db.create_project(&data),
        };
        match result {
            Ok(p) => {
                self.info(format!("Saved \"{}\".", p.name));
                self.view = View::Detail(p.id);
                self.reload();
            }
            // Keep the form open so nothing typed is lost.
            Err(e) => *errors = vec![format!("Could not save: {e}")],
        }
    }

    fn is_editing(&self) -> bool {
        matches!(self.view, View::Edit { .. })
    }
}

impl eframe::App for TrackerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut actions = Vec::new();
        let ctx = ui.ctx().clone();

        egui::Panel::top("filters").show(ui, |ui| {
            ui.add_space(4.0);
            self.filter_bar(ui, &mut actions);
            ui.add_space(4.0);
        });

        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| match &self.message {
                Some((msg, true)) => {
                    ui.colored_label(ui.visuals().error_fg_color, msg);
                }
                Some((msg, false)) => {
                    ui.label(msg);
                }
                None => {
                    ui.weak(format!("Database: {}", self.db_path.display()));
                }
            });
        });

        egui::Panel::left("project_list")
            .resizable(true)
            .default_size(280.0)
            .min_size(200.0)
            .show(ui, |ui| self.project_list(ui, &mut actions));

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| match &mut self.view {
                    View::Empty => empty_view(ui, self.projects.is_empty()),
                    View::Detail(_) => {
                        if let Some(p) = &self.current {
                            detail_view(ui, p, &mut actions);
                        }
                    }
                    View::Edit { id, form, errors } => edit_view(
                        ui,
                        id.is_some(),
                        form,
                        errors,
                        &self.technologies,
                        &self.skills,
                        &mut actions,
                    ),
                });
        });

        if let Some(id) = self.confirm_archive {
            let name = self
                .current
                .as_ref()
                .map(|p| p.name.as_str())
                .unwrap_or("this project");
            egui::Window::new("Archive project?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.label(format!(
                        "Archive \"{name}\"? It will be hidden from the default list. \
                         Nothing is deleted, and you can change its status back at any time."
                    ));
                    ui.horizontal(|ui| {
                        if ui.button("Archive").clicked() {
                            actions.push(Action::ConfirmArchive(id));
                        }
                        if ui.button("Cancel").clicked() {
                            actions.push(Action::CancelArchive);
                        }
                    });
                });
        }

        for action in actions {
            self.handle(action);
        }
    }
}

impl TrackerApp {
    fn filter_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let before = self.query.clone();
        let editing = self.is_editing();

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!editing, egui::Button::new("➕ New project"))
                .on_disabled_hover_text("Finish or cancel the current edit first")
                .clicked()
            {
                actions.push(Action::New);
            }
            ui.separator();

            ui.label("Search:");
            ui.add(
                egui::TextEdit::singleline(&mut self.query.text)
                    .hint_text("name or description")
                    .desired_width(180.0),
            );

            ui.label("Status:");
            egui::ComboBox::from_id_salt("status_filter")
                .selected_text(self.query.status.map_or("Any", |s| s.label()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.query.status, None, "Any");
                    for s in ProjectStatus::ALL {
                        ui.selectable_value(&mut self.query.status, Some(s), s.label())
                            .on_hover_text(s.description());
                    }
                });
            ui.add_enabled(
                self.query.status.is_none(),
                egui::Checkbox::new(&mut self.query.include_archived, "Show archived"),
            );

            tag_filter_combo(
                ui,
                "Technology:",
                "tech_filter",
                &mut self.query.technology,
                &self.technologies,
            );
            tag_filter_combo(
                ui,
                "Skill:",
                "skill_filter",
                &mut self.query.skill,
                &self.skills,
            );

            ui.label("Sort:");
            egui::ComboBox::from_id_salt("sort")
                .selected_text(self.query.sort.label())
                .show_ui(ui, |ui| {
                    for s in [SortOrder::LastModified, SortOrder::Name] {
                        ui.selectable_value(&mut self.query.sort, s, s.label());
                    }
                });

            if ui.button("Clear filters").clicked() {
                actions.push(Action::ClearFilters);
            }
        });

        if self.query != before {
            actions.push(Action::Refresh);
        }
    }

    fn project_list(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.add_space(4.0);
        ui.strong(format!("Projects ({})", self.projects.len()));
        ui.separator();

        let selected = match self.view {
            View::Detail(id) => Some(id),
            View::Edit { id, .. } => id,
            View::Empty => None,
        };
        let editing = self.is_editing();

        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.projects.is_empty() {
                    ui.weak("No projects match the current filters.");
                }
                ui.add_enabled_ui(!editing, |ui| {
                    for p in &self.projects {
                        ui.horizontal(|ui| {
                            status_badge(ui, p.status);
                            let resp = ui.selectable_label(selected == Some(p.id), &p.name);
                            if resp.clicked() {
                                actions.push(Action::Select(p.id));
                            }
                        });
                    }
                });
            });
    }
}

fn tag_filter_combo(
    ui: &mut egui::Ui,
    label: &str,
    id: &str,
    value: &mut Option<String>,
    options: &[String],
) {
    ui.label(label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(value.as_deref().unwrap_or("Any"))
        .show_ui(ui, |ui| {
            ui.selectable_value(value, None, "Any");
            for name in options {
                ui.selectable_value(value, Some(name.clone()), name);
            }
        });
}

fn status_color(status: ProjectStatus) -> Color32 {
    match status {
        ProjectStatus::Planned => Color32::from_rgb(70, 130, 200),
        ProjectStatus::Active => Color32::from_rgb(40, 150, 70),
        ProjectStatus::Paused => Color32::from_rgb(210, 140, 30),
        ProjectStatus::Complete => Color32::from_rgb(130, 90, 190),
        ProjectStatus::Archived => Color32::from_rgb(120, 120, 120),
    }
}

fn status_badge(ui: &mut egui::Ui, status: ProjectStatus) {
    ui.label(
        RichText::new(format!(" {:<8} ", status.label()))
            .monospace()
            .small()
            .color(Color32::WHITE)
            .background_color(status_color(status)),
    )
    .on_hover_text(status.description());
}

fn empty_view(ui: &mut egui::Ui, no_projects: bool) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        if no_projects {
            ui.heading("No projects to show");
            ui.label("Click \"New project\" to add one, or adjust the filters.");
        } else {
            ui.heading("Select a project");
            ui.label("Choose a project from the list to see its details.");
        }
    });
}

fn detail_view(ui: &mut egui::Ui, p: &Project, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.heading(&p.name);
        status_badge(ui, p.status);
    });
    ui.horizontal(|ui| {
        if ui.button("✏ Edit").clicked() {
            actions.push(Action::Edit(p.id));
        }
        if p.status != ProjectStatus::Archived && ui.button("Archive…").clicked() {
            actions.push(Action::RequestArchive(p.id));
        }
    });
    ui.separator();

    egui::Grid::new("details")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .striped(true)
        .show(ui, |ui| {
            ui.strong("Status");
            ui.label(format!("{} — {}", p.status.label(), p.status.description()));
            ui.end_row();

            ui.strong("Next action");
            match &p.next_action {
                Some(a) => ui.label(a),
                None => ui.weak("None recorded"),
            };
            ui.end_row();

            ui.strong("Technologies");
            tag_chips(ui, &p.technologies, TagKind::Technology, actions);
            ui.end_row();

            ui.strong("Skills");
            tag_chips(ui, &p.skills, TagKind::Skill, actions);
            ui.end_row();

            ui.strong("Repository");
            match &p.repo_url {
                Some(url) if validate_repo_url(url).is_ok() => {
                    ui.hyperlink_to(url, url);
                }
                Some(url) => {
                    ui.label(url).on_hover_text("Not a valid http(s) URL");
                }
                None => {
                    ui.weak("None");
                }
            }
            ui.end_row();

            ui.strong("Local directory");
            match &p.local_dir {
                Some(dir) => {
                    ui.horizontal(|ui| {
                        ui.label(dir);
                        if !Path::new(dir).is_dir() {
                            ui.colored_label(ui.visuals().warn_fg_color, "⚠ not found")
                                .on_hover_text("This directory does not exist on this computer.");
                        }
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(dir.clone());
                        }
                    });
                }
                None => {
                    ui.weak("None");
                }
            }
            ui.end_row();

            ui.strong("Created");
            ui.label(
                p.created_at
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string(),
            );
            ui.end_row();

            ui.strong("Last modified");
            ui.label(
                p.updated_at
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string(),
            );
            ui.end_row();
        });

    ui.add_space(8.0);
    ui.strong("Description");
    if p.description.is_empty() {
        ui.weak("No description.");
    } else {
        ui.label(&p.description);
    }
}

fn tag_chips(ui: &mut egui::Ui, tags: &[String], kind: TagKind, actions: &mut Vec<Action>) {
    if tags.is_empty() {
        ui.weak("None");
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for tag in tags {
            if ui
                .small_button(tag)
                .on_hover_text("Show only projects with this tag")
                .clicked()
            {
                actions.push(Action::FilterByTag(kind, tag.clone()));
            }
        }
    });
}

fn edit_view(
    ui: &mut egui::Ui,
    existing: bool,
    form: &mut ProjectForm,
    errors: &[String],
    known_technologies: &[String],
    known_skills: &[String],
    actions: &mut Vec<Action>,
) {
    ui.heading(if existing {
        "Edit project"
    } else {
        "New project"
    });
    ui.separator();

    egui::Grid::new("edit_form")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.strong("Name *");
            ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(400.0));
            ui.end_row();

            ui.strong("Status");
            let current = form.status.unwrap_or(ProjectStatus::Planned);
            egui::ComboBox::from_id_salt("edit_status")
                .selected_text(current.label())
                .show_ui(ui, |ui| {
                    for s in ProjectStatus::ALL {
                        ui.selectable_value(&mut form.status, Some(s), s.label())
                            .on_hover_text(s.description());
                    }
                });
            ui.end_row();

            ui.strong("Description");
            ui.add(
                egui::TextEdit::multiline(&mut form.description)
                    .desired_width(400.0)
                    .desired_rows(5),
            );
            ui.end_row();

            ui.strong("Technologies");
            tag_input(
                ui,
                &mut form.technologies,
                "e.g. Rust, SQLite, egui",
                known_technologies,
            );
            ui.end_row();

            ui.strong("Skills");
            tag_input(
                ui,
                &mut form.skills,
                "e.g. systems programming, UI design",
                known_skills,
            );
            ui.end_row();

            ui.strong("Next action");
            ui.add(
                egui::TextEdit::singleline(&mut form.next_action)
                    .hint_text("What should happen next?")
                    .desired_width(400.0),
            );
            ui.end_row();

            ui.strong("Repository URL");
            ui.vertical(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut form.repo_url)
                        .hint_text("https://github.com/…")
                        .desired_width(400.0),
                );
                if let Err(e) = validate_repo_url(&form.repo_url) {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                }
            });
            ui.end_row();

            ui.strong("Local directory");
            ui.vertical(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut form.local_dir)
                        .hint_text("C:\\path\\to\\project")
                        .desired_width(400.0),
                );
                let dir = form.local_dir.trim();
                if !dir.is_empty() && !Path::new(dir).is_dir() {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Directory not found on this computer (it will still be saved).",
                    );
                }
            });
            ui.end_row();
        });

    if !errors.is_empty() {
        ui.add_space(8.0);
        for e in errors {
            ui.colored_label(ui.visuals().error_fg_color, format!("• {e}"));
        }
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("💾 Save").clicked() {
            actions.push(Action::Save);
        }
        if ui.button("Cancel").clicked() {
            actions.push(Action::CancelEdit);
        }
    });
}

/// Comma-separated tag field, plus buttons for existing tags not yet used.
fn tag_input(ui: &mut egui::Ui, text: &mut String, hint: &str, known: &[String]) {
    ui.vertical(|ui| {
        ui.add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .desired_width(400.0),
        );
        let current: Vec<String> = parse_tags(text)
            .unwrap_or_default()
            .into_iter()
            .map(|t| t.to_lowercase())
            .collect();
        let unused: Vec<&String> = known
            .iter()
            .filter(|k| !current.contains(&k.to_lowercase()))
            .collect();
        if !unused.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.weak("Add:");
                for tag in unused {
                    if ui.small_button(tag.as_str()).clicked() {
                        let trimmed = text.trim_end().trim_end_matches(',').trim_end();
                        *text = if trimmed.is_empty() {
                            tag.clone()
                        } else {
                            format!("{trimmed}, {tag}")
                        };
                    }
                }
            });
        }
    });
}
