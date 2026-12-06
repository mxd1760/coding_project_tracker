//! egui application: state, views, and the actions they produce.
//!
//! Views never touch the database directly. They push [`Action`]s, which are
//! applied by [`TrackerApp::handle`] after the frame's UI has been laid out.

use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Color32, RichText};
use project_tracker::db::Database;
use project_tracker::import::{self, Candidate, Plan};
use project_tracker::model::{
    Project, ProjectForm, ProjectQuery, ProjectStatus, SortOrder, TagKind, groups_with_ancestors,
    parse_tags, validate_repo_url,
};
use project_tracker::{github, scan};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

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
    /// Reviewing repositories found by a folder scan or on GitHub.
    Import(Box<ImportView>),
}

#[derive(Clone)]
enum ImportSource {
    Folder(PathBuf),
    GitHub,
}

struct ImportRow {
    candidate: Candidate,
    plan: Plan,
    selected: bool,
}

struct ImportView {
    source: ImportSource,
    /// Set while the background scan / gh call is running.
    pending: Option<Receiver<Result<Vec<Candidate>, String>>>,
    /// Live counters for a folder scan; setting `cancel` stops it.
    progress: Arc<scan::Progress>,
    rows: Vec<ImportRow>,
    error: Option<String>,
    show_forks: bool,
    show_tracked: bool,
}

impl ImportView {
    /// Start finding repositories on a background thread.
    fn start(source: ImportSource) -> Self {
        let (tx, rx) = mpsc::channel();
        let job = source.clone();
        let progress = Arc::new(scan::Progress::default());
        let job_progress = Arc::clone(&progress);
        std::thread::spawn(move || {
            let result = match &job {
                ImportSource::Folder(root) => scan::scan_with_progress(root, &job_progress),
                ImportSource::GitHub => github::fetch_repos(),
            };
            // The receiver is gone if the user cancelled; nothing to do then.
            let _ = tx.send(result);
        });
        ImportView {
            source,
            pending: Some(rx),
            progress,
            rows: Vec::new(),
            error: None,
            show_forks: true,
            show_tracked: true,
        }
    }

    fn is_github(&self) -> bool {
        matches!(self.source, ImportSource::GitHub)
    }

    fn is_visible(&self, row: &ImportRow) -> bool {
        (self.show_forks || !row.candidate.is_fork)
            && (self.show_tracked || !matches!(row.plan, Plan::UpToDate { .. }))
    }

    fn selected_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.selected && self.is_visible(r))
            .count()
    }
}

/// Walks the user through choosing a status for each project in `ids`.
struct StatusQueue {
    ids: Vec<i64>,
    pos: usize,
    /// Extra context per project, e.g. "Last git activity 2026-11-20 (2 weeks ago)".
    notes: HashMap<i64, String>,
    assigned: usize,
    /// The project currently being asked about.
    current: Option<Project>,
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
    FilterByGroup(String),
    ClearFilters,
    Refresh,
    ImportFolder,
    ImportGitHub,
    ConfirmImport,
    CancelImport,
    AssignStatuses,
    SetStatus(i64, ProjectStatus),
    SkipStatus,
    StopStatuses,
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
    /// Every group in use, plus ancestors, for the group filter.
    groups: Vec<String>,
    /// How many projects have status `Unset`.
    unset_count: usize,
    /// Show the project list as a folder tree.
    group_by_folder: bool,
    view: View,
    confirm_archive: Option<i64>,
    status_queue: Option<StatusQueue>,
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
            groups: Vec::new(),
            unset_count: 0,
            group_by_folder: true,
            view: View::Empty,
            confirm_archive: None,
            status_queue: None,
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

    /// Re-run the list query and refresh tag lists, groups and the current project.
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
        match self.db.list_groups() {
            Ok(g) => self.groups = groups_with_ancestors(&g),
            Err(e) => self.error(format!("Could not load groups: {e}")),
        }
        match self.db.list_projects(&unset_query()) {
            Ok(p) => self.unset_count = p.len(),
            Err(e) => self.error(format!("Could not count projects: {e}")),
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
            Action::FilterByGroup(group) => {
                self.query.group = Some(group);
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
            Action::ImportFolder => {
                if let Some(root) = rfd::FileDialog::new()
                    .set_title("Choose a folder to scan for git repositories")
                    .pick_folder()
                {
                    self.view = View::Import(Box::new(ImportView::start(ImportSource::Folder(
                        root,
                    ))));
                }
            }
            Action::ImportGitHub => {
                self.view = View::Import(Box::new(ImportView::start(ImportSource::GitHub)));
            }
            Action::CancelImport => {
                if let View::Import(iv) = &self.view {
                    iv.progress.cancel.store(true, Ordering::Relaxed);
                }
                self.view = View::Empty;
            }
            Action::ConfirmImport => self.confirm_import(),
            Action::AssignStatuses => {
                let query = ProjectQuery {
                    sort: SortOrder::Name,
                    ..unset_query()
                };
                match self.db.list_projects(&query) {
                    Ok(ps) => self.start_status_queue(ps.iter().map(|p| p.id).collect(), HashMap::new()),
                    Err(e) => self.error(format!("Could not load projects: {e}")),
                }
            }
            Action::SetStatus(id, status) => match self.db.set_status(id, status) {
                Ok(_) => {
                    if let Some(q) = &mut self.status_queue {
                        q.assigned += 1;
                        q.pos += 1;
                    }
                    self.reload();
                    self.advance_status_queue();
                }
                Err(e) => self.error(format!("Could not set status: {e}")),
            },
            Action::SkipStatus => {
                if let Some(q) = &mut self.status_queue {
                    q.pos += 1;
                }
                self.advance_status_queue();
            }
            Action::StopStatuses => self.finish_status_queue(),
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

    /// Receive the background scan's result, if it has arrived.
    fn poll_import(&mut self, ctx: &egui::Context) {
        let View::Import(iv) = &mut self.view else {
            return;
        };
        let Some(rx) = &iv.pending else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(TryRecvError::Disconnected) => Err("The import stopped unexpectedly.".to_string()),
        };
        iv.pending = None;
        match result {
            Err(e) => iv.error = Some(e),
            Ok(candidates) => {
                let all = ProjectQuery {
                    include_archived: true,
                    ..Default::default()
                };
                match self.db.list_projects(&all) {
                    Ok(existing) => iv.rows = build_rows(candidates, &existing, iv.is_github()),
                    Err(e) => iv.error = Some(format!("Could not load projects: {e}")),
                }
            }
        }
    }

    fn confirm_import(&mut self) {
        let View::Import(iv) = std::mem::replace(&mut self.view, View::Empty) else {
            return;
        };
        let github = iv.is_github();
        let mut created = Vec::new();
        let mut notes = HashMap::new();
        let mut updated = 0;
        let mut failures = Vec::new();
        for row in iv.rows.iter().filter(|r| r.selected && iv.is_visible(r)) {
            let c = &row.candidate;
            match &row.plan {
                Plan::New => match self.db.create_project(&c.to_new_project()) {
                    Ok(p) => {
                        created.push(p.id);
                        notes.insert(p.id, candidate_note(c, github));
                    }
                    Err(e) => failures.push(format!("{}: {e}", c.name)),
                },
                Plan::Update { id, merged, .. } => match self.db.update_project(*id, merged) {
                    Ok(_) => updated += 1,
                    Err(e) => failures.push(format!("{}: {e}", c.name)),
                },
                Plan::UpToDate { .. } => {}
            }
        }
        self.reload();
        let summary = format!(
            "Imported {} new project(s) and updated {}.",
            created.len(),
            updated
        );
        if failures.is_empty() {
            self.info(summary);
        } else {
            self.error(format!(
                "{summary} {} failed: {}",
                failures.len(),
                failures.join("; ")
            ));
        }
        self.start_status_queue(created, notes);
    }

    fn start_status_queue(&mut self, ids: Vec<i64>, notes: HashMap<i64, String>) {
        if ids.is_empty() {
            return;
        }
        self.status_queue = Some(StatusQueue {
            ids,
            pos: 0,
            notes,
            assigned: 0,
            current: None,
        });
        self.advance_status_queue();
    }

    /// Move to the next project in the queue that still has no status, or finish.
    fn advance_status_queue(&mut self) {
        let mut failure = None;
        if let Some(q) = &mut self.status_queue {
            while q.pos < q.ids.len() {
                match self.db.get_project(q.ids[q.pos]) {
                    Ok(Some(p)) if p.status == ProjectStatus::Unset => {
                        q.current = Some(p);
                        return;
                    }
                    Ok(_) => q.pos += 1,
                    Err(e) => {
                        failure = Some(format!("Could not load project: {e}"));
                        break;
                    }
                }
            }
        }
        self.finish_status_queue();
        if let Some(f) = failure {
            self.error(f);
        }
    }

    fn finish_status_queue(&mut self) {
        if let Some(q) = self.status_queue.take() {
            self.reload();
            self.info(format!(
                "Set the status of {} project(s). {} still Unset.",
                q.assigned, self.unset_count
            ));
        }
    }

    fn is_busy(&self) -> bool {
        matches!(self.view, View::Edit { .. } | View::Import(_))
    }
}

fn unset_query() -> ProjectQuery {
    ProjectQuery {
        status: Some(ProjectStatus::Unset),
        ..Default::default()
    }
}

/// Pair each candidate with what importing it would do, and pre-select:
/// folder scans: everything new or with new information;
/// GitHub: non-forks that match a tracked project or were pushed in the last year.
fn build_rows(candidates: Vec<Candidate>, existing: &[Project], github: bool) -> Vec<ImportRow> {
    let recent = Utc::now() - chrono::Duration::days(365);
    candidates
        .into_iter()
        .map(|c| {
            let plan = import::plan(&c, existing);
            let selected = match &plan {
                Plan::UpToDate { .. } => false,
                Plan::Update { .. } => !c.is_fork,
                Plan::New if github => !c.is_fork && c.last_activity.is_some_and(|t| t >= recent),
                Plan::New => true,
            };
            ImportRow {
                candidate: c,
                plan,
                selected,
            }
        })
        .collect()
}

fn candidate_note(c: &Candidate, github: bool) -> String {
    let mut parts = vec![match c.last_activity {
        Some(t) if github => format!("Last pushed to GitHub {}", when(t)),
        Some(t) => format!("Last git activity {}", when(t)),
        None => "No activity recorded".to_string(),
    }];
    if c.archived_upstream {
        parts.push("archived on GitHub".into());
    }
    if c.is_fork {
        parts.push("fork".into());
    }
    parts.join(" · ")
}

fn ago(t: DateTime<Utc>) -> String {
    let days = (Utc::now() - t).num_days();
    match days {
        i64::MIN..=0 => "today".into(),
        1 => "yesterday".into(),
        2..=59 => format!("{days} days ago"),
        60..=729 => format!("{} months ago", days / 30),
        _ => format!("{} years ago", days / 365),
    }
}

fn when(t: DateTime<Utc>) -> String {
    format!("{} ({})", t.with_timezone(&Local).format("%Y-%m-%d"), ago(t))
}

impl eframe::App for TrackerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut actions = Vec::new();
        let ctx = ui.ctx().clone();

        self.poll_import(&ctx);

        egui::Panel::top("filters").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui, &mut actions);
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
            .default_size(300.0)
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
                    View::Import(iv) => import_view(ui, iv, &mut actions),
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

        self.status_window(&ctx, &mut actions);

        for action in actions {
            self.handle(action);
        }
    }
}

impl TrackerApp {
    fn toolbar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let before = self.query.clone();
        let busy = self.is_busy();
        const BUSY_HINT: &str = "Finish or cancel the current edit or import first";

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("➕ New project"))
                .on_disabled_hover_text(BUSY_HINT)
                .clicked()
            {
                actions.push(Action::New);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("📂 Import folder…"))
                .on_hover_text("Scan a folder and its subfolders for git repositories")
                .on_disabled_hover_text(BUSY_HINT)
                .clicked()
            {
                actions.push(Action::ImportFolder);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Import from GitHub"))
                .on_hover_text("List your GitHub repositories using the GitHub CLI (gh)")
                .on_disabled_hover_text(BUSY_HINT)
                .clicked()
            {
                actions.push(Action::ImportGitHub);
            }
            if self.unset_count > 0
                && self.status_queue.is_none()
                && ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(format!("Assign statuses ({})", self.unset_count)),
                    )
                    .on_hover_text("Go through projects without a status one by one")
                    .on_disabled_hover_text(BUSY_HINT)
                    .clicked()
            {
                actions.push(Action::AssignStatuses);
            }
        });

        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Search:");
            ui.add(
                egui::TextEdit::singleline(&mut self.query.text)
                    .hint_text("name or description")
                    .desired_width(160.0),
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

            filter_combo(ui, "Group:", "group_filter", &mut self.query.group, &self.groups);
            filter_combo(
                ui,
                "Technology:",
                "tech_filter",
                &mut self.query.technology,
                &self.technologies,
            );
            filter_combo(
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
        ui.horizontal(|ui| {
            ui.strong(format!("Projects ({})", self.projects.len()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.group_by_folder, "Folders")
                    .on_hover_text("Show projects in a tree by group");
            });
        });
        ui.separator();

        let selected = match &self.view {
            View::Detail(id) => Some(*id),
            View::Edit { id, .. } => *id,
            View::Empty | View::Import(_) => None,
        };
        let busy = self.is_busy();

        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.projects.is_empty() {
                    ui.weak("No projects match the current filters.");
                }
                ui.add_enabled_ui(!busy, |ui| {
                    if self.group_by_folder {
                        let tree = GroupTree::build(&self.projects);
                        show_tree(ui, &tree, "", selected, actions);
                    } else {
                        for p in &self.projects {
                            project_row(ui, p, selected, actions);
                        }
                    }
                });
            });
    }

    fn status_window(&self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(q) = &self.status_queue else {
            return;
        };
        let Some(p) = &q.current else {
            return;
        };
        egui::Window::new("Choose a status")
            .id(egui::Id::new("status_queue"))
            .collapsible(false)
            .resizable(false)
            .default_width(480.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.weak(format!("Project {} of {}", q.pos + 1, q.ids.len()));
                ui.heading(&p.name);
                egui::Grid::new("status_queue_info")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        if let Some(g) = &p.group {
                            ui.strong("Group");
                            ui.label(g);
                            ui.end_row();
                        }
                        if let Some(d) = &p.local_dir {
                            ui.strong("Folder");
                            ui.label(d);
                            ui.end_row();
                        }
                        if let Some(u) = &p.repo_url {
                            ui.strong("Repository");
                            ui.hyperlink_to(u, u);
                            ui.end_row();
                        }
                        if !p.technologies.is_empty() {
                            ui.strong("Technologies");
                            ui.label(p.technologies.join(", "));
                            ui.end_row();
                        }
                    });
                if let Some(note) = q.notes.get(&p.id) {
                    ui.label(note);
                }
                if !p.description.is_empty() {
                    ui.add_space(4.0);
                    ui.weak(&p.description);
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for (i, s) in ProjectStatus::ASSIGNABLE.into_iter().enumerate() {
                        let button = egui::Button::new(
                            RichText::new(format!("{} {}", i + 1, s.label())).color(Color32::WHITE),
                        )
                        .fill(status_color(s));
                        if ui.add(button).on_hover_text(s.description()).clicked() {
                            actions.push(Action::SetStatus(p.id, s));
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .button("Skip")
                        .on_hover_text("Leave this project Unset")
                        .clicked()
                    {
                        actions.push(Action::SkipStatus);
                    }
                    if ui
                        .button("Stop asking")
                        .on_hover_text(
                            "Leave the rest Unset. Use \"Assign statuses\" to continue later.",
                        )
                        .clicked()
                    {
                        actions.push(Action::StopStatuses);
                    }
                });
                ui.weak("Keys: 1–5 choose a status, S skips.");
            });

        // Keyboard shortcuts, unless the user is typing somewhere.
        if ctx.memory(|m| m.focused().is_none()) {
            const KEYS: [egui::Key; 5] = [
                egui::Key::Num1,
                egui::Key::Num2,
                egui::Key::Num3,
                egui::Key::Num4,
                egui::Key::Num5,
            ];
            ctx.input(|i| {
                if let Some((_, s)) = KEYS
                    .iter()
                    .zip(ProjectStatus::ASSIGNABLE)
                    .find(|(k, _)| i.key_pressed(**k))
                {
                    actions.push(Action::SetStatus(p.id, s));
                } else if i.key_pressed(egui::Key::S) {
                    actions.push(Action::SkipStatus);
                }
            });
        }
    }
}

/// Projects arranged by their '/'-separated group, like folders in a file explorer.
#[derive(Default)]
struct GroupTree<'a> {
    /// Keyed by lowercase segment so "Rust" and "rust" share a folder.
    folders: BTreeMap<String, (String, GroupTree<'a>)>,
    projects: Vec<&'a Project>,
}

impl<'a> GroupTree<'a> {
    fn build(projects: &'a [Project]) -> Self {
        let mut root = GroupTree::default();
        for p in projects {
            let mut node = &mut root;
            for seg in p.group.iter().flat_map(|g| g.split('/')) {
                node = &mut node
                    .folders
                    .entry(seg.to_lowercase())
                    .or_insert_with(|| (seg.to_string(), GroupTree::default()))
                    .1;
            }
            node.projects.push(p);
        }
        root
    }

    fn count(&self) -> usize {
        self.projects.len() + self.folders.values().map(|(_, t)| t.count()).sum::<usize>()
    }
}

fn show_tree(
    ui: &mut egui::Ui,
    tree: &GroupTree<'_>,
    path: &str,
    selected: Option<i64>,
    actions: &mut Vec<Action>,
) {
    for (name, sub) in tree.folders.values() {
        let full = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}/{name}")
        };
        egui::CollapsingHeader::new(format!("📁 {name} ({})", sub.count()))
            .id_salt(("group", full.to_lowercase()))
            .default_open(true)
            .show(ui, |ui| show_tree(ui, sub, &full, selected, actions));
    }
    for p in &tree.projects {
        project_row(ui, p, selected, actions);
    }
}

fn project_row(ui: &mut egui::Ui, p: &Project, selected: Option<i64>, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        status_badge(ui, p.status);
        if ui.selectable_label(selected == Some(p.id), &p.name).clicked() {
            actions.push(Action::Select(p.id));
        }
    });
}

fn filter_combo(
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
        ProjectStatus::Unset => Color32::from_rgb(90, 100, 115),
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
            ui.label(
                "Click \"New project\" to add one, import your repositories with \
                 \"Import folder\" or \"Import from GitHub\", or adjust the filters.",
            );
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

            ui.strong("Group");
            match &p.group {
                Some(g) => {
                    if ui
                        .small_button(g)
                        .on_hover_text("Show only projects in this group")
                        .clicked()
                    {
                        actions.push(Action::FilterByGroup(g.clone()));
                    }
                }
                None => {
                    ui.weak("None");
                }
            }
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

            ui.strong("Group");
            ui.add(
                egui::TextEdit::singleline(&mut form.group)
                    .hint_text("e.g. Rust/Tinkering Projects")
                    .desired_width(400.0),
            );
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

fn import_view(ui: &mut egui::Ui, iv: &mut ImportView, actions: &mut Vec<Action>) {
    let github = iv.is_github();
    match &iv.source {
        ImportSource::Folder(root) => {
            ui.heading("Import from folder");
            ui.weak(root.display().to_string());
        }
        ImportSource::GitHub => {
            ui.heading("Import from GitHub");
            ui.weak("Repositories owned by the account the GitHub CLI (gh) is signed in to.");
        }
    }
    ui.separator();

    if iv.pending.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            if github {
                ui.label("Asking GitHub…");
            } else {
                ui.label(format!(
                    "Scanning for git repositories… {} folders checked, {} repositories found",
                    iv.progress.folders.load(Ordering::Relaxed),
                    iv.progress.repos.load(Ordering::Relaxed),
                ));
            }
        });
        if !github {
            ui.weak("The first scan of a large folder can take a few minutes on a slow drive.");
        }
        if ui.button("Cancel").clicked() {
            actions.push(Action::CancelImport);
        }
        return;
    }
    if let Some(e) = &iv.error {
        ui.colored_label(ui.visuals().error_fg_color, e);
        if ui.button("Back").clicked() {
            actions.push(Action::CancelImport);
        }
        return;
    }
    if iv.rows.is_empty() {
        ui.label("No git repositories were found.");
        if ui.button("Back").clicked() {
            actions.push(Action::CancelImport);
        }
        return;
    }

    let (mut new, mut update, mut tracked) = (0, 0, 0);
    for r in &iv.rows {
        match r.plan {
            Plan::New => new += 1,
            Plan::Update { .. } => update += 1,
            Plan::UpToDate { .. } => tracked += 1,
        }
    }
    ui.label(format!(
        "Found {} repositories: {new} new, {update} with information to add to projects you \
         already track, and {tracked} already up to date.",
        iv.rows.len()
    ));

    let selected = iv.selected_count();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                selected > 0,
                egui::Button::new(format!("Import {selected} selected")),
            )
            .clicked()
        {
            actions.push(Action::ConfirmImport);
        }
        if ui.button("Cancel").clicked() {
            actions.push(Action::CancelImport);
        }
        ui.separator();
        let mut set_all = None;
        if ui.button("Select all").clicked() {
            set_all = Some(true);
        }
        if ui.button("Select none").clicked() {
            set_all = Some(false);
        }
        if let Some(value) = set_all {
            for i in 0..iv.rows.len() {
                if iv.is_visible(&iv.rows[i]) && !matches!(iv.rows[i].plan, Plan::UpToDate { .. }) {
                    iv.rows[i].selected = value;
                }
            }
        }
        ui.separator();
        if github {
            ui.checkbox(&mut iv.show_forks, "Show forks");
        }
        ui.checkbox(&mut iv.show_tracked, "Show up-to-date");
    });
    ui.weak(
        "New projects start with status Unset, and you'll be asked to choose each one's status \
         afterwards (or skip). For projects you already track, only empty fields are filled in \
         and missing technologies added; nothing you've entered is overwritten.",
    );
    ui.add_space(4.0);

    let (show_forks, show_tracked) = (iv.show_forks, iv.show_tracked);
    egui::Grid::new("import_rows")
        .num_columns(5)
        .striped(true)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            ui.label("");
            ui.strong("Name");
            ui.strong(if github { "Repository" } else { "Group" });
            ui.strong("Last activity");
            ui.strong("Result");
            ui.end_row();

            for row in iv.rows.iter_mut() {
                if (!show_forks && row.candidate.is_fork)
                    || (!show_tracked && matches!(row.plan, Plan::UpToDate { .. }))
                {
                    continue;
                }
                let up_to_date = matches!(row.plan, Plan::UpToDate { .. });
                ui.add_enabled(!up_to_date, egui::Checkbox::without_text(&mut row.selected));

                let c = &row.candidate;
                ui.horizontal(|ui| {
                    ui.label(&c.name);
                    if c.is_fork {
                        ui.weak("fork");
                    }
                    if c.archived_upstream {
                        ui.weak("archived");
                    }
                });

                if github {
                    let url = c.repo_url.as_deref().unwrap_or("");
                    ui.label(url.trim_start_matches("https://github.com/"));
                } else {
                    ui.label(c.group.as_deref().unwrap_or("—"))
                        .on_hover_text(c.local_dir.as_deref().unwrap_or(""));
                }

                match c.last_activity {
                    Some(t) => ui.label(ago(t)).on_hover_text(when(t)),
                    None => ui.weak("—"),
                };

                match &row.plan {
                    Plan::New => {
                        ui.colored_label(Color32::from_rgb(40, 150, 70), "New project");
                    }
                    Plan::Update {
                        existing_name,
                        changes,
                        ..
                    } => {
                        ui.label(format!("Add {} to \"{existing_name}\"", changes.join(", ")));
                    }
                    Plan::UpToDate { existing_name, .. } => {
                        ui.weak(format!("Already tracked as \"{existing_name}\""));
                    }
                }
                ui.end_row();
            }
        });
}
