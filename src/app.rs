//! egui application: state, views, and the actions they produce.
//!
//! Views never touch the database directly. They push [`Action`]s, which are
//! applied by [`TrackerApp::handle`] after the frame's UI has been laid out.

use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Color32, RichText};
use project_tracker::db::Database;
use project_tracker::dupes::{self, DuplicateGroup};
use project_tracker::import::{self, Candidate, Plan};
use project_tracker::model::{
    DUPLICATE_LABEL, MAX_NAME_LEN, Ownership, Project, ProjectForm, ProjectQuery, ProjectStatus,
    Purpose, SortOrder, SuggestMode, TagKind, apply_suggestion, groups_with_ancestors,
    normalize_group, parse_tags, suggestions, validate_repo_url,
};
use project_tracker::selection::Selection;
use project_tracker::watch::{self, InboxResult, WatchedFolder};
use project_tracker::{github, launch, scan};
use serde::{Deserialize, Serialize};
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
    /// Several projects selected: bulk changes and a side-by-side comparison.
    Bulk,
    /// Groups of projects that look like copies of each other.
    Duplicates(Box<DupesView>),
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPersistence {
    sort: SortOrder,
    layout: ListLayout,
}

/// What a rename dialog renames, with its current name.
#[derive(Clone)]
enum RenameTarget {
    Group(String),
    Tag(TagKind, String),
}

struct RenameDialog {
    target: RenameTarget,
    text: String,
    error: Option<String>,
    /// Put the cursor in the text field on the first frame.
    focus: bool,
}

/// Section headings for projects without any technology / label.
const NO_TECH: &str = "No technology";
const NO_LABEL: &str = "No label";

struct DupesView {
    groups: Vec<DuplicateGroup>,
    /// Every project, by id, as of when the groups were found.
    projects: HashMap<i64, Project>,
}

/// How the project list is laid out.
#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ListLayout {
    /// A tree by folder group.
    Folders,
    /// One section per label (a project shows under each of its labels).
    Labels,
    /// No grouping; split into sections when sorted by status or technology.
    #[default]
    Flat,
}

impl ListLayout {
    const ALL: [ListLayout; 3] = [ListLayout::Folders, ListLayout::Labels, ListLayout::Flat];

    fn label(self) -> &'static str {
        match self {
            ListLayout::Folders => "Folders",
            ListLayout::Labels => "Labels",
            ListLayout::Flat => "Flat",
        }
    }
}

/// Text typed into the bulk-edit panel.
#[derive(Default)]
struct BulkForm {
    group: String,
    label: String,
    technology: String,
}

#[derive(Clone)]
enum ImportSource {
    Folder(PathBuf),
    GitHub,
    /// New projects found in the watched folders.
    Inbox,
}

/// A background check of the watched folders.
struct InboxJob {
    rx: Receiver<InboxResult>,
    progress: Arc<scan::Progress>,
    /// The folders being checked.
    paths: Vec<String>,
    /// Started by the user ("Check now"), so report even when nothing is new.
    manual: bool,
}

struct ImportRow {
    candidate: Candidate,
    plan: Plan,
    selected: bool,
}

/// What the background import job sends back: the candidates, plus an
/// optional note for the user (e.g. why ownership couldn't be checked).
type ImportResult = Result<(Vec<Candidate>, Option<String>), String>;

struct ImportView {
    source: ImportSource,
    /// Set while the background scan / gh call is running.
    pending: Option<Receiver<ImportResult>>,
    note: Option<String>,
    /// Live counters for a folder scan; setting `cancel` stops it.
    progress: Arc<scan::Progress>,
    rows: Vec<ImportRow>,
    error: Option<String>,
    /// Show forks and other people's repositories.
    show_others: bool,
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
                ImportSource::Folder(root) => {
                    scan::scan_with_progress(root, &job_progress).map(|mut found| {
                        let note = github::flag_ownership(&mut found);
                        (found, note)
                    })
                }
                ImportSource::GitHub => github::fetch_repos().map(|repos| (repos, None)),
                // Built from the inbox; never started as a job.
                ImportSource::Inbox => Ok((Vec::new(), None)),
            };
            // The receiver is gone if the user cancelled; nothing to do then.
            let _ = tx.send(result);
        });
        ImportView {
            source,
            pending: Some(rx),
            note: None,
            progress,
            rows: Vec::new(),
            error: None,
            show_others: true,
            show_tracked: true,
        }
    }

    /// The inbox, shown as an import: every candidate is new.
    fn inbox(candidates: Vec<Candidate>, existing: &[Project]) -> Self {
        ImportView {
            source: ImportSource::Inbox,
            pending: None,
            note: None,
            progress: Arc::new(scan::Progress::default()),
            rows: build_rows(candidates, existing, false),
            error: None,
            show_others: true,
            show_tracked: true,
        }
    }

    fn is_inbox(&self) -> bool {
        matches!(self.source, ImportSource::Inbox)
    }

    fn is_github(&self) -> bool {
        matches!(self.source, ImportSource::GitHub)
    }

    fn is_visible(&self, row: &ImportRow) -> bool {
        (self.show_others || !row.candidate.is_others())
            && (self.show_tracked || !matches!(row.plan, Plan::UpToDate { .. }))
    }

    fn selected_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.selected && self.is_visible(r))
            .count()
    }
}

/// What a [`StatusQueue`] asks about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueMode {
    /// A status for each Unset project (after an import, or "Assign statuses").
    Status,
    /// Showcase or Workshop for each Undecided project ("Appraise").
    Purpose,
}

/// Walks the user through choosing a status, or a purpose, for each project
/// in `ids`.
struct StatusQueue {
    mode: QueueMode,
    ids: Vec<i64>,
    pos: usize,
    /// Extra context per project, e.g. "Last git activity 2026-11-20 (2 weeks ago)".
    notes: HashMap<i64, String>,
    assigned: usize,
    /// The project currently being asked about.
    current: Option<Project>,
}

enum Action {
    /// Show one project (from anywhere but a list click).
    Select(i64),
    /// A click on a list row; `index` is its position in this frame's list order.
    Click {
        id: i64,
        index: usize,
        ctrl: bool,
        shift: bool,
    },
    /// Select exactly these (e.g. a duplicate group).
    SelectIds(Vec<i64>),
    SelectAll,
    ClearSelection,
    /// Arrow keys: move the selection up (-1) or down (+1) the list.
    MoveSelection(i32),
    New,
    Edit(i64),
    Save,
    CancelEdit,
    BulkStatus(Vec<i64>, ProjectStatus),
    /// `None` takes the projects out of their group.
    BulkGroup(Vec<i64>, Option<String>),
    BulkFavorite(Vec<i64>, bool),
    BulkPurpose(Vec<i64>, Purpose),
    BulkOwnership(Vec<i64>, Ownership),
    /// Add (`true`) or remove tags of one kind.
    BulkTag(Vec<i64>, TagKind, Vec<String>, bool),
    FindDuplicates,
    /// Open the rename dialog.
    StartRename(RenameTarget),
    ConfirmRename,
    CancelRename,
    RequestMerge(i64),
    /// Merge the selection into this project; `true` then deletes the others.
    ConfirmMerge(i64, bool),
    CancelMerge,
    /// Ask before deleting these projects.
    RequestDelete(Vec<i64>),
    ConfirmDelete,
    CancelDelete,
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
    SetFavorite(i64, bool),
    /// Start the appraisal dialog on the undecided projects in the list.
    Appraise,
    /// Answer the appraisal dialog for one project and move on.
    SetPurpose(i64, Purpose),
    SkipStatus,
    StopStatuses,
    Launch(i64, LaunchKind),
    /// Show the new projects found in the watched folders.
    OpenInbox,
    /// Keep the selected inbox rows out of the inbox from now on.
    DismissInbox,
    OpenWatched,
    CloseWatched,
    /// Pick a folder to watch.
    AddWatched,
    WatchFolder(PathBuf),
    RemoveWatched(String),
    /// Change a watched folder: path, scan at startup, group prefix.
    SetWatched(String, bool, Option<String>),
    /// Check every watched folder now.
    CheckWatched,
    CancelCheck,
    ClearDismissed,
}

#[derive(Clone, Copy)]
enum LaunchKind {
    Run,
    Folder,
    Editor,
    Terminal,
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
    labels: Vec<String>,
    /// Every group in use, plus ancestors, for the group filter.
    groups: Vec<String>,
    /// How many projects have each status, ignoring filters.
    status_counts: HashMap<ProjectStatus, usize>,
    /// How many projects have each purpose, ignoring filters.
    purpose_counts: HashMap<Purpose, usize>,
    /// How many projects are yours and how many you contribute to.
    ownership_counts: HashMap<Ownership, usize>,
    layout: ListLayout,
    view: View,
    /// Highlighted projects. One selected shows its details; more open the
    /// bulk view. May include projects the filters currently hide.
    selection: Selection,
    /// Project ids in the order the list last drew them (a project can
    /// appear more than once, e.g. as a favorite and in its folder).
    list_order: Vec<i64>,
    /// Scroll the list to this project on the next frame.
    scroll_to: Option<i64>,
    /// The selected projects, loaded, for the bulk view.
    selected_projects: Vec<Project>,
    bulk: BulkForm,
    /// Count "game" and "game2" as copies when finding duplicates.
    dupes_numbered: bool,
    /// The bulk view was opened from the duplicates list.
    from_dupes: bool,
    /// The project to keep when merging the selection.
    confirm_merge: Option<i64>,
    /// Projects waiting for the user to confirm their deletion (id, name).
    confirm_delete: Option<Vec<(i64, String)>>,
    rename: Option<RenameDialog>,
    status_queue: Option<StatusQueue>,
    message: Option<(String, bool)>,
    /// Untracked projects found in the watched folders, waiting for the user.
    inbox: Vec<Candidate>,
    inbox_job: Option<InboxJob>,
    watched: Vec<WatchedFolder>,
    dismissed_count: usize,
    /// The Watched folders window is open, with the group prefix typed for
    /// each folder in `watched`.
    watched_window: Option<Vec<String>>,
}

impl TrackerApp {
    pub fn new(db: Database, db_path: PathBuf, persist: UiPersistence) -> Self {
        let query = ProjectQuery {
            sort: persist.sort,
            ..Default::default()
        };
        let mut app = TrackerApp {
            db,
            db_path,
            query,
            projects: Vec::new(),
            current: None,
            technologies: Vec::new(),
            skills: Vec::new(),
            labels: Vec::new(),
            groups: Vec::new(),
            status_counts: HashMap::new(),
            purpose_counts: HashMap::new(),
            ownership_counts: HashMap::new(),
            layout: persist.layout,
            view: View::Empty,
            selection: Selection::default(),
            list_order: Vec::new(),
            scroll_to: None,
            selected_projects: Vec::new(),
            bulk: BulkForm::default(),
            dupes_numbered: true,
            from_dupes: false,
            confirm_merge: None,
            confirm_delete: None,
            rename: None,
            status_queue: None,
            message: None,
            inbox: Vec::new(),
            inbox_job: None,
            watched: Vec::new(),
            dismissed_count: 0,
            watched_window: None,
        };
        app.reload();
        app.reload_watched();
        app.start_inbox_check(false);
        app
    }

    fn reload_watched(&mut self) {
        match self.db.list_watched() {
            Ok(w) => self.watched = w,
            Err(e) => self.error(format!("Could not load watched folders: {e}")),
        }
        self.dismissed_count = self.db.dismissed_keys().map(|d| d.len()).unwrap_or(0);
        if let Some(texts) = &mut self.watched_window {
            *texts = self
                .watched
                .iter()
                .map(|w| w.group_prefix.clone().unwrap_or_default())
                .collect();
        }
    }

    /// Check the watched folders on a background thread: only the
    /// Scan-at-startup ones, or (`manual`) all of them.
    fn start_inbox_check(&mut self, manual: bool) {
        if self.inbox_job.is_some() {
            return;
        }
        let folders: Vec<WatchedFolder> = self
            .watched
            .iter()
            .filter(|w| manual || w.scan_at_startup)
            .cloned()
            .collect();
        if folders.is_empty() {
            if manual {
                self.info("No folders are watched yet. Add one with \"Add folder…\".");
            }
            return;
        }
        let existing = match self.db.list_projects(&ProjectQuery::all()) {
            Ok(ps) => ps,
            Err(e) => return self.error(format!("Could not load projects: {e}")),
        };
        let dismissed = self.db.dismissed_keys().unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let progress = Arc::new(scan::Progress::default());
        let job_progress = Arc::clone(&progress);
        let paths = folders.iter().map(|f| f.path.clone()).collect();
        std::thread::spawn(move || {
            let _ = tx.send(watch::run(&folders, &existing, &dismissed, &job_progress));
        });
        self.inbox_job = Some(InboxJob {
            rx,
            progress,
            paths,
            manual,
        });
    }

    /// Receive the watched-folder check's result, if it has arrived.
    fn poll_inbox(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.inbox_job else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(200));
                return;
            }
            Err(TryRecvError::Disconnected) => {
                Err("Checking the watched folders stopped unexpectedly.".to_string())
            }
        };
        let Some(job) = self.inbox_job.take() else {
            return;
        };
        let cancelled = job.progress.cancel.load(Ordering::Relaxed);
        match result {
            Ok((found, note)) => {
                if let Err(e) = self.db.mark_scanned(&job.paths) {
                    self.error(format!("Could not record the check: {e}"));
                }
                self.inbox = found;
                // Something may have been imported while the check ran.
                self.refresh_inbox();
                self.reload_watched();
                let n = self.inbox.len();
                if job.manual || n > 0 || note.is_some() {
                    let mut msg = match n {
                        0 => "No new projects in the watched folders.".to_string(),
                        _ => format!("{n} new project(s) in the watched folders: see 📥 Inbox."),
                    };
                    if let Some(note) = note {
                        msg.push(' ');
                        msg.push_str(&note);
                    }
                    self.info(msg);
                }
            }
            Err(_) if cancelled => self.info("Stopped checking the watched folders."),
            Err(e) => self.error(e),
        }
    }

    /// Drop inbox entries that have since been imported or dismissed.
    fn refresh_inbox(&mut self) {
        if self.inbox.is_empty() {
            return;
        }
        let (Ok(existing), Ok(dismissed)) = (
            self.db.list_projects(&ProjectQuery::all()),
            self.db.dismissed_keys(),
        ) else {
            return;
        };
        self.inbox = watch::new_candidates(std::mem::take(&mut self.inbox), &existing, &dismissed);
    }

    fn is_watched(&self, path: &Path) -> bool {
        let key = import::dir_key(&path.display().to_string());
        self.watched.iter().any(|w| import::dir_key(&w.path) == key)
    }

    fn watch_folder(&mut self, path: &Path) {
        let path = path.display().to_string();
        let prefix = watch::default_prefix(&path, &self.watched);
        match self.db.add_watched(&path, false, prefix.as_deref()) {
            Ok(()) => {
                self.info(format!(
                    "Watching {path}. \"Check now\" in Watched folders looks for new projects; \
                     turn on \"Scan at startup\" to check it every time the app starts."
                ));
                self.reload_watched();
            }
            Err(e) => self.error(format!("Could not watch the folder: {e}")),
        }
    }

    fn unset_count(&self) -> usize {
        self.status_counts
            .get(&ProjectStatus::Unset)
            .copied()
            .unwrap_or(0)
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
            self.db.list_tags(TagKind::Label),
        ) {
            (Ok(t), Ok(s), Ok(l)) => {
                self.technologies = t;
                self.skills = s;
                self.labels = l;
            }
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                self.error(format!("Could not load tags: {e}"))
            }
        }
        match self.db.list_groups() {
            Ok(g) => self.groups = groups_with_ancestors(&g),
            Err(e) => self.error(format!("Could not load groups: {e}")),
        }
        match self.db.purpose_counts() {
            Ok(c) => self.purpose_counts = c,
            Err(e) => self.error(format!("Could not count projects: {e}")),
        }
        match self.db.ownership_counts() {
            Ok(c) => self.ownership_counts = c,
            Err(e) => self.error(format!("Could not count projects: {e}")),
        }
        match self.db.status_counts() {
            Ok(c) => self.status_counts = c,
            Err(e) => self.error(format!("Could not count projects: {e}")),
        }
        match self.view {
            View::Detail(id) => self.load_current(id),
            View::Bulk => self.load_selected(),
            _ => {}
        }
    }

    fn load_current(&mut self, id: i64) {
        match self.db.get_project(id) {
            Ok(Some(p)) => {
                self.current = Some(p);
                self.view = View::Detail(id);
                if self.selection.single() != Some(id) {
                    self.selection.set_one(id, &self.list_order);
                }
            }
            Ok(None) => {
                self.current = None;
                self.view = View::Empty;
                self.selection.clear();
                self.error(format!("Project {id} no longer exists."));
            }
            Err(e) => self.error(format!("Could not load project: {e}")),
        }
    }

    /// Load the selected projects for the bulk view, dropping any that no
    /// longer exist.
    fn load_selected(&mut self) {
        let mut loaded = Vec::new();
        for &id in self.selection.ids() {
            match self.db.get_project(id) {
                Ok(Some(p)) => loaded.push(p),
                Ok(None) => {}
                Err(e) => {
                    self.message = Some((format!("Could not load project: {e}"), true));
                    return;
                }
            }
        }
        // Same order as the list.
        let pos = |id: i64| self.list_order.iter().position(|x| *x == id);
        loaded.sort_by_key(|p| (pos(p.id).unwrap_or(usize::MAX), p.name.to_lowercase()));
        self.selection
            .retain(|id| loaded.iter().any(|p| p.id == *id));
        self.selected_projects = loaded;
        if self.selection.len() < 2 {
            self.apply_selection();
        }
    }

    /// Show what's selected: nothing, one project's details, or the bulk view.
    fn apply_selection(&mut self) {
        match self.selection.single() {
            Some(id) => self.load_current(id),
            None if self.selection.is_empty() => {
                if matches!(self.view, View::Detail(_) | View::Bulk) {
                    self.view = View::Empty;
                }
                self.current = None;
            }
            None => {
                self.view = View::Bulk;
                self.confirm_merge = None;
                self.load_selected();
            }
        }
    }

    /// Select one project, remembering where it is in the list for Shift-click.
    fn select_one(&mut self, id: i64) {
        self.selection.set_one(id, &self.list_order);
        self.apply_selection();
    }

    fn click(&mut self, id: i64, index: usize, ctrl: bool, shift: bool) {
        self.from_dupes = false;
        self.selection
            .click(id, index, ctrl, shift, &self.list_order);
        self.apply_selection();
    }

    /// Arrow keys: move to the next or previous project in the list.
    fn move_selection(&mut self, delta: i32) {
        if let Some(id) = self.selection.step(delta, &self.list_order) {
            self.scroll_to = Some(id);
            self.from_dupes = false;
            self.apply_selection();
        }
    }

    fn find_duplicates(&mut self) {
        match self.db.list_projects(&ProjectQuery::all()) {
            Ok(all) => {
                let groups = dupes::find_duplicates(&all, self.dupes_numbered);
                let projects = all.into_iter().map(|p| (p.id, p)).collect();
                self.selection.clear();
                self.current = None;
                self.from_dupes = false;
                self.view = View::Duplicates(Box::new(DupesView { groups, projects }));
            }
            Err(e) => self.error(format!("Could not load projects: {e}")),
        }
    }

    fn merge(&mut self, keeper_id: i64, delete_others: bool) {
        self.confirm_merge = None;
        let Some(keeper) = self.selected_projects.iter().find(|p| p.id == keeper_id) else {
            return;
        };
        let others: Vec<&Project> = self
            .selected_projects
            .iter()
            .filter(|p| p.id != keeper_id)
            .collect();
        let data = dupes::merge_into(keeper, &others);
        let other_ids: Vec<i64> = others.iter().map(|p| p.id).collect();
        let any_favorite = others.iter().any(|p| p.favorite) && !keeper.favorite;
        match self.db.merge_projects(keeper_id, &data, &other_ids) {
            Ok(p) => {
                if any_favorite {
                    let _ = self.db.set_favorite(keeper_id, true);
                }
                if delete_others {
                    match self.db.delete_projects(&other_ids) {
                        Ok(n) => self.info(format!(
                            "Merged into \"{}\" and deleted the other {n} project(s). \
                             Their folders on disk were not touched.",
                            p.name
                        )),
                        Err(e) => self.error(format!(
                            "Merged into \"{}\", but could not delete the others (they're \
                             Archived and labeled \"{DUPLICATE_LABEL}\"): {e}",
                            p.name
                        )),
                    }
                } else {
                    self.info(format!(
                        "Merged {} project(s) into \"{}\". They're now Archived with the label \
                         \"{DUPLICATE_LABEL}\"; nothing was deleted.",
                        other_ids.len(),
                        p.name
                    ));
                }
                if self.from_dupes {
                    let msg = self.message.take();
                    self.reload();
                    self.find_duplicates();
                    self.message = msg;
                } else {
                    self.select_one(keeper_id);
                    self.reload();
                }
            }
            Err(e) => self.error(format!("Could not merge: {e}")),
        }
    }

    /// Open the delete confirmation for these projects.
    fn request_delete(&mut self, ids: Vec<i64>) {
        let mut targets = Vec::new();
        for id in ids {
            match self.db.get_project(id) {
                Ok(Some(p)) => targets.push((p.id, p.name)),
                Ok(None) => {}
                Err(e) => return self.error(format!("Could not load project: {e}")),
            }
        }
        if !targets.is_empty() {
            self.confirm_delete = Some(targets);
        }
    }

    fn delete(&mut self) {
        let Some(targets) = self.confirm_delete.take() else {
            return;
        };
        let ids: Vec<i64> = targets.iter().map(|(id, _)| *id).collect();
        match self.db.delete_projects(&ids) {
            Ok(n) => {
                let what = match targets.as_slice() {
                    [(_, name)] => format!("\"{name}\""),
                    _ => format!("{n} projects"),
                };
                self.info(format!(
                    "Deleted {what} from the tracker. Folders on disk were not touched."
                ));
                self.selection.retain(|id| !ids.contains(id));
                let msg = self.message.take();
                if matches!(self.view, View::Duplicates(_)) || self.from_dupes {
                    self.reload();
                    self.find_duplicates();
                } else {
                    self.apply_selection();
                    self.reload();
                }
                self.message = msg;
            }
            Err(e) => self.error(format!("Could not delete: {e}")),
        }
    }

    /// A note for bulk changes whose result the status filter will hide.
    fn hidden_note(&self, status: ProjectStatus) -> &'static str {
        if self.query.shows(status) {
            ""
        } else {
            " (hidden by the status filter; click its chip above the list to show them)"
        }
    }

    fn handle(&mut self, action: Action) {
        match action {
            Action::Select(id) => self.select_one(id),
            Action::Click {
                id,
                index,
                ctrl,
                shift,
            } => self.click(id, index, ctrl, shift),
            Action::SelectIds(ids) => {
                self.from_dupes = matches!(self.view, View::Duplicates(_));
                self.selection.set(ids);
                self.apply_selection();
            }
            Action::SelectAll => {
                self.selection.select_all(&self.list_order);
                self.apply_selection();
            }
            Action::ClearSelection => {
                self.selection.clear();
                self.from_dupes = false;
                self.apply_selection();
            }
            Action::MoveSelection(delta) => self.move_selection(delta),
            Action::BulkStatus(ids, status) => match self.db.set_status_many(&ids, status) {
                Ok(n) => {
                    let note = if n > 0 { self.hidden_note(status) } else { "" };
                    self.info(format!("Set {n} project(s) to {}{note}.", status.label()));
                    self.reload();
                    // Set from the appraisal dialog: show the new status there.
                    if self.status_queue.is_some() {
                        self.advance_status_queue();
                    }
                }
                Err(e) => self.error(format!("Could not set status: {e}")),
            },
            Action::BulkGroup(ids, group) => {
                let group = group.as_deref().and_then(normalize_group);
                match self.db.set_group_many(&ids, group.as_deref()) {
                    Ok(n) => {
                        self.info(match &group {
                            Some(g) => format!("Moved {n} project(s) to group \"{g}\"."),
                            None => format!("Took {n} project(s) out of their group."),
                        });
                        self.bulk.group.clear();
                        self.reload();
                    }
                    Err(e) => self.error(format!("Could not change group: {e}")),
                }
            }
            Action::BulkFavorite(ids, favorite) => {
                match self.db.set_favorite_many(&ids, favorite) {
                    Ok(n) => {
                        self.info(if favorite {
                            format!("Added {n} project(s) to favorites.")
                        } else {
                            format!("Removed {n} project(s) from favorites.")
                        });
                        self.reload();
                    }
                    Err(e) => self.error(format!("Could not change favorites: {e}")),
                }
            }
            Action::BulkPurpose(ids, purpose) => match self.db.set_purpose_many(&ids, purpose) {
                Ok(n) => {
                    let note = if n > 0 && !self.query.shows_purpose(purpose) {
                        " (hidden by the purpose filter)"
                    } else {
                        ""
                    };
                    self.info(format!("Set {n} project(s) to {}{note}.", purpose.label()));
                    self.reload();
                }
                Err(e) => self.error(format!("Could not set purpose: {e}")),
            },
            Action::BulkOwnership(ids, ownership) => {
                match self.db.set_ownership_many(&ids, ownership) {
                    Ok(n) => {
                        let note = if n > 0 && !self.query.shows_ownership(ownership) {
                            " (hidden by the Mine / Contributing filter)"
                        } else {
                            ""
                        };
                        self.info(format!(
                            "Marked {n} project(s) as {}{note}.",
                            ownership.label().to_lowercase()
                        ));
                        self.reload();
                    }
                    Err(e) => self.error(format!("Could not change ownership: {e}")),
                }
            }
            Action::Appraise => {
                // The undecided projects in the list, in list order, so the
                // filters (a group, a label) choose what to appraise.
                let mut ids: Vec<i64> = Vec::new();
                for &id in &self.list_order {
                    if !ids.contains(&id)
                        && self
                            .projects
                            .iter()
                            .any(|p| p.id == id && p.purpose == Purpose::Undecided)
                    {
                        ids.push(id);
                    }
                }
                self.start_queue(QueueMode::Purpose, ids, HashMap::new());
            }
            Action::SetPurpose(id, purpose) => match self.db.set_purpose_many(&[id], purpose) {
                Ok(_) => {
                    if let Some(q) = &mut self.status_queue {
                        q.assigned += 1;
                        q.pos += 1;
                    }
                    self.reload();
                    self.advance_status_queue();
                }
                Err(e) => self.error(format!("Could not set purpose: {e}")),
            },
            Action::BulkTag(ids, kind, names, add) => {
                let mut changed = 0;
                for name in &names {
                    let result = if add {
                        self.db.add_tag(&ids, kind, name)
                    } else {
                        self.db.remove_tag(&ids, kind, name)
                    };
                    match result {
                        Ok(n) => changed += n,
                        Err(e) => {
                            self.error(format!("Could not change tags: {e}"));
                            self.reload();
                            return;
                        }
                    }
                }
                let what = format!(
                    "{} \"{}\"",
                    kind.label().to_lowercase(),
                    names.join("\", \"")
                );
                self.info(if add {
                    format!("Added {what} ({changed} change(s)).")
                } else {
                    format!("Removed {what} ({changed} change(s)).")
                });
                match kind {
                    TagKind::Label => self.bulk.label.clear(),
                    TagKind::Technology => self.bulk.technology.clear(),
                    TagKind::Skill => {}
                }
                self.reload();
            }
            Action::FindDuplicates => self.find_duplicates(),
            Action::StartRename(target) => {
                let text = match &target {
                    RenameTarget::Group(g) => g.clone(),
                    RenameTarget::Tag(_, t) => t.clone(),
                };
                self.rename = Some(RenameDialog {
                    target,
                    text,
                    error: None,
                    focus: true,
                });
            }
            Action::ConfirmRename => self.rename(),
            Action::CancelRename => self.rename = None,
            Action::RequestMerge(id) => self.confirm_merge = Some(id),
            Action::CancelMerge => self.confirm_merge = None,
            Action::ConfirmMerge(id, delete) => self.merge(id, delete),
            Action::RequestDelete(ids) => self.request_delete(ids),
            Action::CancelDelete => self.confirm_delete = None,
            Action::ConfirmDelete => self.delete(),
            Action::New => {
                self.selection.clear();
                self.view = View::Edit {
                    id: None,
                    form: Box::default(),
                    errors: vec![],
                };
            }
            Action::Edit(id) => match self.db.get_project(id) {
                Ok(Some(p)) => {
                    if self.selection.single() != Some(id) {
                        self.selection.set_one(id, &self.list_order);
                    }
                    self.view = View::Edit {
                        id: Some(id),
                        form: Box::new(ProjectForm::from_project(&p)),
                        errors: vec![],
                    }
                }
                Ok(None) => self.error(format!("Project {id} no longer exists.")),
                Err(e) => self.error(format!("Could not load project: {e}")),
            },
            Action::Save => self.save_form(),
            Action::CancelEdit => match &self.view {
                View::Edit { id: Some(id), .. } => {
                    let id = *id;
                    self.load_current(id);
                }
                _ => self.view = View::Empty,
            },
            Action::FilterByTag(kind, name) => {
                *self.query.tag_filter_mut(kind) = Some(name);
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
                // Labels and favorites can list a project more than once; a
                // cleared view shows each exactly once.
                self.layout = ListLayout::Flat;
                self.reload();
            }
            Action::Refresh => self.reload(),
            Action::ImportFolder => {
                if let Some(root) = rfd::FileDialog::new()
                    .set_title("Choose a folder to scan for git repositories")
                    .pick_folder()
                {
                    self.selection.clear();
                    self.view =
                        View::Import(Box::new(ImportView::start(ImportSource::Folder(root))));
                }
            }
            Action::ImportGitHub => {
                self.selection.clear();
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
                    Ok(ps) => self.start_queue(
                        QueueMode::Status,
                        ps.iter().map(|p| p.id).collect(),
                        HashMap::new(),
                    ),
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
            Action::SetFavorite(id, favorite) => match self.db.set_favorite(id, favorite) {
                Ok(p) => {
                    self.info(if favorite {
                        format!("Added \"{}\" to favorites.", p.name)
                    } else {
                        format!("Removed \"{}\" from favorites.", p.name)
                    });
                    self.reload();
                }
                Err(e) => self.error(format!("Could not change favorite: {e}")),
            },
            Action::SkipStatus => {
                if let Some(q) = &mut self.status_queue {
                    q.pos += 1;
                }
                self.advance_status_queue();
            }
            Action::StopStatuses => self.finish_status_queue(),
            Action::Launch(id, kind) => match self.launch(id, kind) {
                Ok(msg) => self.info(msg),
                Err(e) => self.error(e),
            },
            Action::OpenInbox => match self.db.list_projects(&ProjectQuery::all()) {
                Ok(existing) => {
                    self.refresh_inbox();
                    self.selection.clear();
                    self.view =
                        View::Import(Box::new(ImportView::inbox(self.inbox.clone(), &existing)));
                }
                Err(e) => self.error(format!("Could not load projects: {e}")),
            },
            Action::DismissInbox => {
                let View::Import(iv) = &mut self.view else {
                    return;
                };
                let keys: Vec<String> = iv
                    .rows
                    .iter()
                    .filter(|r| r.selected && iv.is_visible(r))
                    .filter_map(|r| r.candidate.local_dir.as_deref().map(import::dir_key))
                    .collect();
                if let Err(e) = self.db.dismiss_paths(&keys) {
                    return self.error(format!("Could not dismiss: {e}"));
                }
                let gone = |c: &Candidate| {
                    c.local_dir
                        .as_deref()
                        .is_some_and(|d| keys.contains(&import::dir_key(d)))
                };
                iv.rows.retain(|r| !gone(&r.candidate));
                let empty = iv.rows.is_empty();
                self.inbox.retain(|c| !gone(c));
                if empty {
                    self.view = View::Empty;
                }
                self.dismissed_count += keys.len();
                self.info(format!(
                    "Dismissed {} project(s). They won't come back to the inbox (Watched \
                     folders → Clear brings them back).",
                    keys.len()
                ));
            }
            Action::OpenWatched => {
                self.watched_window = Some(Vec::new());
                self.reload_watched();
            }
            Action::CloseWatched => self.watched_window = None,
            Action::AddWatched => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Choose a folder to watch for new projects")
                    .pick_folder()
                {
                    if self.is_watched(&path) {
                        self.info(format!("{} is already watched.", path.display()));
                    } else {
                        self.watch_folder(&path);
                    }
                }
            }
            Action::WatchFolder(path) => self.watch_folder(&path),
            Action::RemoveWatched(path) => match self.db.remove_watched(&path) {
                Ok(()) => {
                    self.info(format!("Stopped watching {path}."));
                    self.reload_watched();
                }
                Err(e) => self.error(format!("Could not remove the folder: {e}")),
            },
            Action::SetWatched(path, startup, prefix) => {
                match self.db.add_watched(&path, startup, prefix.as_deref()) {
                    Ok(()) => self.reload_watched(),
                    Err(e) => self.error(format!("Could not change the folder: {e}")),
                }
            }
            Action::CheckWatched => self.start_inbox_check(true),
            Action::CancelCheck => {
                if let Some(job) = &self.inbox_job {
                    job.progress.cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::ClearDismissed => match self.db.clear_dismissed() {
                Ok(n) => {
                    self.info(format!(
                        "Cleared {n} dismissal(s). \"Check now\" finds them again."
                    ));
                    self.reload_watched();
                }
                Err(e) => self.error(format!("Could not clear dismissals: {e}")),
            },
        }
    }

    fn launch(&mut self, id: i64, kind: LaunchKind) -> Result<String, String> {
        let p = self
            .db
            .get_project(id)
            .map_err(|e| format!("Could not load project: {e}"))?
            .ok_or_else(|| format!("Project {id} no longer exists."))?;
        let dir = launch::project_dir(&p)?;
        match kind {
            LaunchKind::Folder => {
                launch::open_folder(&dir)?;
                Ok(format!("Opened the folder of \"{}\".", p.name))
            }
            LaunchKind::Editor => {
                let (editor, _) = launch::effective_editor(&p);
                launch::open_with(&editor, &dir)?;
                Ok(format!("Opened \"{}\" in {}.", p.name, editor.name()))
            }
            LaunchKind::Terminal => {
                launch::open_terminal(&dir)?;
                Ok(format!("Opened a terminal in \"{}\".", p.name))
            }
            LaunchKind::Run => {
                let command = launch::effective_command(&p).ok_or_else(|| {
                    format!(
                        "\"{}\" has no run command. Add one with Edit (e.g. `cargo run`).",
                        p.name
                    )
                })?;
                let this_app = launch::is_this_app(&dir);
                launch::run(&dir, &command, this_app)?;
                let mut msg = format!("Started `{command}` for \"{}\".", p.name);
                if this_app {
                    msg.push_str(&format!(
                        " This is the tracker itself, so it builds into {} to avoid \
                         clashing with this running copy.",
                        launch::self_target_dir(&dir).display()
                    ));
                }
                Ok(msg)
            }
        }
    }

    fn save_form(&mut self) {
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
            Ok((candidates, note)) => {
                iv.note = note;
                match self.db.list_projects(&ProjectQuery::all()) {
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
        let mut contributing = Vec::new();
        for row in iv.rows.iter().filter(|r| r.selected && iv.is_visible(r)) {
            let c = &row.candidate;
            match &row.plan {
                Plan::New => match self.db.create_project(&c.to_new_project()) {
                    Ok(p) => {
                        created.push(p.id);
                        if c.is_others() {
                            contributing.push(p.id);
                        }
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
        if let Err(e) = self
            .db
            .set_ownership_many(&contributing, Ownership::Contributing)
        {
            failures.push(format!(
                "marking forks and others' repos as Contributing: {e}"
            ));
        }
        self.reload();
        self.refresh_inbox();
        let mut summary = format!(
            "Imported {} new project(s) and updated {}.",
            created.len(),
            updated
        );
        if !contributing.is_empty() {
            summary.push_str(&format!(
                " {} fork(s) or other people's repos went under Contributing.",
                contributing.len()
            ));
        }
        if failures.is_empty() {
            self.info(summary);
        } else {
            self.error(format!(
                "{summary} {} failed: {}",
                failures.len(),
                failures.join("; ")
            ));
        }
        self.start_queue(QueueMode::Status, created, notes);
    }

    fn start_queue(&mut self, mode: QueueMode, ids: Vec<i64>, notes: HashMap<i64, String>) {
        if ids.is_empty() {
            if mode == QueueMode::Purpose {
                self.info("Every project in the list already has a purpose.");
            }
            return;
        }
        self.status_queue = Some(StatusQueue {
            mode,
            ids,
            pos: 0,
            notes,
            assigned: 0,
            current: None,
        });
        self.advance_status_queue();
    }

    /// Move to the next project in the queue that still needs an answer (no
    /// status, or no purpose), or finish. Also reloads the current project
    /// after a change that didn't answer it (a status set while appraising).
    fn advance_status_queue(&mut self) {
        let mut failure = None;
        if let Some(q) = &mut self.status_queue {
            while q.pos < q.ids.len() {
                match self.db.get_project(q.ids[q.pos]) {
                    Ok(Some(p))
                        if match q.mode {
                            QueueMode::Status => p.status == ProjectStatus::Unset,
                            QueueMode::Purpose => p.purpose == Purpose::Undecided,
                        } =>
                    {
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
            match q.mode {
                QueueMode::Status => self.info(format!(
                    "Set the status of {} project(s). {} still Unset.",
                    q.assigned,
                    self.unset_count()
                )),
                QueueMode::Purpose => {
                    let left = self
                        .purpose_counts
                        .get(&Purpose::Undecided)
                        .copied()
                        .unwrap_or(0);
                    self.info(format!(
                        "Appraised {} project(s). {left} still Undecided.",
                        q.assigned
                    ))
                }
            }
        }
    }

    fn is_busy(&self) -> bool {
        matches!(self.view, View::Edit { .. } | View::Import(_))
    }
}

fn unset_query() -> ProjectQuery {
    ProjectQuery::only(ProjectStatus::Unset)
}

/// Pair each candidate with what importing it would do, and pre-select:
/// anything that adds information to a tracked project; new repos that are
/// the user's own work (not forks or other people's) — on GitHub, only those
/// pushed in the last year. "Select all mine" in the UI selects the rest.
fn build_rows(candidates: Vec<Candidate>, existing: &[Project], github: bool) -> Vec<ImportRow> {
    let recent = Utc::now() - chrono::Duration::days(365);
    candidates
        .into_iter()
        .map(|c| {
            let plan = import::plan(&c, existing);
            let selected = match &plan {
                Plan::UpToDate { .. } => false,
                Plan::Update { .. } => true,
                Plan::New if c.is_others() => false,
                Plan::New if github => c.last_activity.is_some_and(|t| t >= recent),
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
    if c.foreign
        && let Some(owner) = c.github_owner()
    {
        parts.push(format!("{owner}'s repository"));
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
    format!(
        "{} ({})",
        t.with_timezone(&Local).format("%Y-%m-%d"),
        ago(t)
    )
}

impl eframe::App for TrackerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut actions = Vec::new();
        let ctx = ui.ctx().clone();

        self.poll_import(&ctx);
        self.poll_inbox(&ctx);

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
            .default_size(320.0)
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
                        [&self.groups, &self.technologies, &self.skills, &self.labels],
                        &mut actions,
                    ),
                    View::Import(iv) => {
                        let watched = match &iv.source {
                            ImportSource::Folder(root) => {
                                let key = import::dir_key(&root.display().to_string());
                                self.watched.iter().any(|w| import::dir_key(&w.path) == key)
                            }
                            _ => true,
                        };
                        import_view(ui, iv, watched, &mut actions)
                    }
                    View::Bulk => bulk_view(
                        ui,
                        &self.selected_projects,
                        &mut self.bulk,
                        &self.groups,
                        &self.labels,
                        &self.technologies,
                        self.from_dupes,
                        &mut actions,
                    ),
                    View::Duplicates(dv) => {
                        dupes_view(ui, dv, &mut self.dupes_numbered, &mut actions)
                    }
                });
        });

        self.merge_window(&ctx, &mut actions);
        self.delete_window(&ctx, &mut actions);
        self.rename_window(&ctx, &mut actions);
        self.watched_window(&ctx, &mut actions);
        self.status_window(&ctx, &mut actions);
        self.keyboard(&ctx, &mut actions);

        for action in actions {
            self.handle(action);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let persist = UiPersistence {
            sort: self.query.sort,
            layout: self.layout,
        };
        eframe::set_value(storage, eframe::APP_KEY, &persist);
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
            if !self.inbox.is_empty()
                && ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(
                            RichText::new(format!("📥 Inbox ({})", self.inbox.len())).strong(),
                        ),
                    )
                    .on_hover_text(
                        "New projects found in your watched folders that you don't track yet. \
                         Import them or dismiss them.",
                    )
                    .on_disabled_hover_text(BUSY_HINT)
                    .clicked()
            {
                actions.push(Action::OpenInbox);
            }
            if ui
                .button("👁 Watched folders…")
                .on_hover_text(
                    "Folders checked for new projects, so they show up in the Inbox without \
                     a manual import",
                )
                .clicked()
            {
                actions.push(Action::OpenWatched);
            }
            if self.inbox_job.is_some() {
                ui.spinner();
                ui.weak("Checking watched folders…");
            }
            let unset = self.unset_count();
            if unset > 0
                && self.status_queue.is_none()
                && ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(format!("Assign statuses ({unset})")),
                    )
                    .on_hover_text("Go through projects without a status one by one")
                    .on_disabled_hover_text(BUSY_HINT)
                    .clicked()
            {
                actions.push(Action::AssignStatuses);
            }
            let undecided = self
                .projects
                .iter()
                .filter(|p| p.purpose == Purpose::Undecided)
                .count();
            if undecided > 0
                && self.status_queue.is_none()
                && ui
                    .add_enabled(!busy, egui::Button::new(format!("Appraise ({undecided})")))
                    .on_hover_text(
                        "Go through the Undecided projects in the list one by one and mark \
                         each Showcase (S) or Workshop (W). Filter the list first (a group, a \
                         label) to appraise just those. Tip: decide whole folders at once by \
                         right-clicking them.",
                    )
                    .on_disabled_hover_text(BUSY_HINT)
                    .clicked()
            {
                actions.push(Action::Appraise);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Find duplicates"))
                .on_hover_text(
                    "List projects that look like copies of each other (similar names, \
                     the same repository or folder) so you can compare and merge them",
                )
                .on_disabled_hover_text(BUSY_HINT)
                .clicked()
            {
                actions.push(Action::FindDuplicates);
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
            ui.checkbox(&mut self.query.favorites_only, "★ Favorites only");

            filter_combo(
                ui,
                "Group:",
                "group_filter",
                &mut self.query.group,
                &self.groups,
            );
            filter_combo(
                ui,
                "Label:",
                "label_filter",
                &mut self.query.label,
                &self.labels,
            );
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
                    for s in SortOrder::ALL {
                        ui.selectable_value(&mut self.query.sort, s, s.label());
                    }
                });

            if ui
                .button("Clear filters")
                .on_hover_text("Reset every filter, including which statuses are shown")
                .clicked()
            {
                actions.push(Action::ClearFilters);
            }
        });

        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Show:");
            for s in ProjectStatus::by_rank() {
                let shown = self.query.shows(s);
                let count = self.status_counts.get(&s).copied().unwrap_or(0);
                let text = RichText::new(format!("{} {count}", s.label()));
                let button = if shown {
                    egui::Button::new(text.color(Color32::WHITE)).fill(status_color(s))
                } else {
                    egui::Button::new(text.weak().strikethrough())
                };
                let resp = ui.add(button).on_hover_text(format!(
                    "{}\n\nClick to {} {} projects. Right-click to show only them.",
                    s.description(),
                    if shown { "hide" } else { "show" },
                    s.label(),
                ));
                if resp.clicked() {
                    self.query.set_shown(s, !shown);
                }
                if resp.secondary_clicked() {
                    self.query.hidden_statuses = ProjectQuery::only(s).hidden_statuses;
                }
            }
            ui.separator();
            if ui
                .small_button("All")
                .on_hover_text("Show every status")
                .clicked()
            {
                self.query.hidden_statuses.clear();
            }
            if ui
                .small_button("Default")
                .on_hover_text("Hide Archived and Abandoned projects")
                .clicked()
            {
                self.query.hidden_statuses = ProjectStatus::SHELVED.to_vec();
            }
            ui.separator();
            ui.label("Purpose:");
            for p in Purpose::ALL {
                let shown = self.query.shows_purpose(p);
                let count = self.purpose_counts.get(&p).copied().unwrap_or(0);
                let text = RichText::new(format!("{} {count}", p.label()));
                let button = if shown {
                    egui::Button::new(text.color(Color32::WHITE)).fill(purpose_color(p))
                } else {
                    egui::Button::new(text.weak().strikethrough())
                };
                let resp = ui.add(button).on_hover_text(format!(
                    "{}\n\nClick to {} {} projects. Right-click to show only them. \
                     Key {} sets it on the selected projects.",
                    p.description(),
                    if shown { "hide" } else { "show" },
                    p.label(),
                    p.key_name(),
                ));
                if resp.clicked() {
                    self.query.set_purpose_shown(p, !shown);
                }
                if resp.secondary_clicked() {
                    self.query.hidden_purposes =
                        Purpose::ALL.into_iter().filter(|o| *o != p).collect();
                }
            }
            ui.separator();
            for o in Ownership::ALL {
                let shown = self.query.shows_ownership(o);
                let count = self.ownership_counts.get(&o).copied().unwrap_or(0);
                let text = RichText::new(format!("{} {count}", o.label()));
                let button = if shown {
                    egui::Button::new(text.color(Color32::WHITE)).fill(ownership_color(o))
                } else {
                    egui::Button::new(text.weak().strikethrough())
                };
                let resp = ui.add(button).on_hover_text(format!(
                    "{}\n\nClick to {} them. Right-click to show only them.",
                    o.description(),
                    if shown { "hide" } else { "show" },
                ));
                if resp.clicked() {
                    self.query.set_ownership_shown(o, !shown);
                }
                if resp.secondary_clicked() {
                    self.query.hidden_ownerships =
                        Ownership::ALL.into_iter().filter(|x| *x != o).collect();
                }
            }
        });

        if self.query != before {
            actions.push(Action::Refresh);
        }
    }

    fn project_list(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong(format!("Projects ({})", self.projects.len()))
                .on_hover_text(
                    "Click to open a project. Ctrl-click adds or removes one from the \
                     selection, Shift-click selects a range, Ctrl+A selects all.\n\
                     With projects selected: 1–7 set their status, S / W / U their purpose \
                     (Showcase, Workshop, Undecided), ↑/↓ move, Esc clears.",
                );
            let picked = self.selection.len();
            if picked > 1 {
                ui.weak(format!("· {picked} selected"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("list_layout")
                    .selected_text(self.layout.label())
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        for l in ListLayout::ALL {
                            ui.selectable_value(&mut self.layout, l, l.label());
                        }
                    });
            });
        });
        ui.separator();

        let highlight = match &self.view {
            View::Edit { id, .. } => *id,
            _ => None,
        };
        let busy = self.is_busy();
        let mut cx = ListCtx {
            selection: &self.selection,
            highlight,
            actions,
            order: Vec::new(),
            scroll_to: self.scroll_to.take(),
        };

        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.projects.is_empty() {
                    ui.weak("No projects match the current filters.");
                }
                ui.add_enabled_ui(!busy, |ui| {
                    // Redundant when the whole list is favorites.
                    if !self.query.favorites_only {
                        show_favorites(ui, &self.projects, &mut cx);
                    }
                    // Your projects first; ones you contribute to in their
                    // own section below, laid out the same way.
                    let (mine, theirs): (Vec<&Project>, Vec<&Project>) = self
                        .projects
                        .iter()
                        .partition(|p| p.ownership == Ownership::Mine);
                    let (layout, sort) = (self.layout, self.query.sort);
                    if theirs.is_empty() || mine.is_empty() {
                        let only = if mine.is_empty() { &theirs } else { &mine };
                        show_layout(ui, only, layout, sort, &mut cx);
                    } else {
                        show_layout(ui, &mine, layout, sort, &mut cx);
                        ui.separator();
                        let title = RichText::new(format!("Contributing ({})", theirs.len()))
                            .strong()
                            .color(ownership_color(Ownership::Contributing));
                        egui::CollapsingHeader::new(title)
                            .id_salt("contributing")
                            .default_open(true)
                            .show(ui, |ui| {
                                // Keeps its folders' open/closed state apart
                                // from same-named folders of your own.
                                ui.push_id("contributing", |ui| {
                                    show_layout(ui, &theirs, layout, sort, &mut cx);
                                });
                            })
                            .header_response
                            .on_hover_text(Ownership::Contributing.description());
                    }
                });
            });
        self.list_order = cx.order;
    }

    /// Asks before merging the selection into one project.
    fn merge_window(&self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(keeper_id) = self.confirm_merge else {
            return;
        };
        let Some(keeper) = self.selected_projects.iter().find(|p| p.id == keeper_id) else {
            return;
        };
        let others = self.selected_projects.len() - 1;
        egui::Window::new("Merge projects?")
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "Merge the other {others} selected project(s) into \"{}\"?",
                    keeper.name
                ));
                ui.add_space(4.0);
                ui.label(format!(
                    "• \"{}\" keeps its name and status, and gets any fields it's missing \
                     (folder, repository, group, description, next action, run command, editor) \
                     plus all technologies, skills and labels of the others.",
                    keeper.name
                ));
                ui.label(format!(
                    "• The others are set to Archived and labeled \"{DUPLICATE_LABEL}\", so \
                     you can find them later. Nothing is deleted, on disk or here, unless you \
                     choose \"Merge and delete the others\"."
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Merge").clicked() {
                        actions.push(Action::ConfirmMerge(keeper_id, false));
                    }
                    if ui
                        .button("Merge and delete the others")
                        .on_hover_text(
                            "For entries that are really the same project: fold them in, \
                             then remove them from the tracker for good. Folders on disk \
                             are not touched.",
                        )
                        .clicked()
                    {
                        actions.push(Action::ConfirmMerge(keeper_id, true));
                    }
                    if ui.button("Cancel").clicked() {
                        actions.push(Action::CancelMerge);
                    }
                });
            });
    }

    /// Asks before deleting projects for good.
    fn delete_window(&self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(targets) = &self.confirm_delete else {
            return;
        };
        let title = match targets.len() {
            1 => "Delete project?".to_string(),
            n => format!("Delete {n} projects?"),
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("These are removed from the tracker for good, with their tags, notes and status:");
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    for (_, name) in targets {
                        ui.strong(format!("• {name}"));
                    }
                });
                ui.add_space(4.0);
                ui.label("This can't be undone. Folders on disk and GitHub repositories are not touched.");
                ui.weak(
                    "To keep a record instead, set the status to Archived. For two entries of \
                     the same project, select both and use Keep → \"Merge and delete the others\".",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let delete = RichText::new("🗑 Delete").color(ui.visuals().error_fg_color);
                    if ui.button(delete).clicked() {
                        actions.push(Action::ConfirmDelete);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        actions.push(Action::CancelDelete);
                    }
                });
            });
    }

    /// List-wide keyboard shortcuts, when nothing else wants the keys.
    fn keyboard(&self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if self.is_busy()
            || self.status_queue.is_some()
            || self.confirm_merge.is_some()
            || self.confirm_delete.is_some()
            || self.rename.is_some()
            || ctx.memory(|m| m.focused().is_some())
        {
            return;
        }
        let ids: Vec<i64> = self.selection.ids().iter().copied().collect();
        ctx.input(|i| {
            if i.modifiers.command && i.key_pressed(egui::Key::A) {
                actions.push(Action::SelectAll);
            } else if i.key_pressed(egui::Key::Escape) {
                actions.push(Action::ClearSelection);
            } else if i.key_pressed(egui::Key::ArrowDown) {
                actions.push(Action::MoveSelection(1));
            } else if i.key_pressed(egui::Key::ArrowUp) {
                actions.push(Action::MoveSelection(-1));
            } else if !ids.is_empty() && i.key_pressed(egui::Key::Delete) {
                actions.push(Action::RequestDelete(ids.clone()));
            } else if !ids.is_empty()
                && !i.modifiers.any()
                && let Some(s) = status_key(i)
            {
                actions.push(Action::BulkStatus(ids, s));
            } else if !ids.is_empty()
                && !i.modifiers.any()
                && let Some(p) = purpose_key(i)
            {
                actions.push(Action::BulkPurpose(ids, p));
            }
        });
    }

    fn status_window(&self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(q) = &self.status_queue else {
            return;
        };
        let Some(p) = &q.current else {
            return;
        };
        let appraise = q.mode == QueueMode::Purpose;
        let title = if appraise {
            "Appraise"
        } else {
            "Choose a status"
        };
        egui::Window::new(title)
            .id(egui::Id::new("status_queue"))
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.weak(format!("Project {} of {}", q.pos + 1, q.ids.len()));
                ui.horizontal(|ui| {
                    ui.heading(&p.name);
                    if appraise {
                        status_badge(ui, p.status);
                    }
                });
                egui::Grid::new("status_queue_info")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        if let Some(g) = &p.group {
                            ui.strong("Group");
                            ui.label(g);
                            ui.end_row();
                        }
                        if !p.labels.is_empty() {
                            ui.strong("Labels");
                            ui.label(p.labels.join(", "));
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
                        if appraise {
                            ui.strong("Last modified");
                            ui.label(ago(p.updated_at))
                                .on_hover_text(when(p.updated_at));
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
                if appraise {
                    ui.label("Is this worth investing in?");
                    if let Some(purpose) = purpose_buttons(ui, None) {
                        actions.push(Action::SetPurpose(p.id, purpose));
                    }
                    ui.add_space(4.0);
                    ui.weak("Optionally fix its status too (this doesn't move on):");
                    if let Some(s) = status_buttons(ui, Some(p.status)) {
                        actions.push(Action::BulkStatus(vec![p.id], s));
                    }
                } else if let Some(s) = status_buttons(ui, None) {
                    actions.push(Action::SetStatus(p.id, s));
                }
                ui.horizontal(|ui| {
                    let (skip_hint, stop_hint) = if appraise {
                        (
                            "Leave this project Undecided (Space)",
                            "Leave the rest Undecided. Use \"Appraise\" to continue later.",
                        )
                    } else {
                        (
                            "Leave this project Unset (S)",
                            "Leave the rest Unset. Use \"Assign statuses\" to continue later.",
                        )
                    };
                    if ui.button("Skip").on_hover_text(skip_hint).clicked() {
                        actions.push(Action::SkipStatus);
                    }
                    if ui.button("Stop").on_hover_text(stop_hint).clicked() {
                        actions.push(Action::StopStatuses);
                    }
                });
                ui.weak(if appraise {
                    "Keys: S Showcase, W Workshop, Space skips, 1–7 set the status, Esc stops."
                } else {
                    "Keys: 1–7 choose a status, S skips, Esc stops."
                });
            });

        // Keyboard shortcuts, unless the user is typing somewhere.
        if ctx.memory(|m| m.focused().is_none()) {
            ctx.input(|i| {
                if i.key_pressed(egui::Key::Escape) {
                    actions.push(Action::StopStatuses);
                } else if appraise {
                    if let Some(purpose) = purpose_key(i).filter(|x| *x != Purpose::Undecided) {
                        actions.push(Action::SetPurpose(p.id, purpose));
                    } else if i.key_pressed(egui::Key::Space) {
                        actions.push(Action::SkipStatus);
                    } else if let Some(s) = status_key(i) {
                        actions.push(Action::BulkStatus(vec![p.id], s));
                    }
                } else if let Some(s) = status_key(i) {
                    actions.push(Action::SetStatus(p.id, s));
                } else if i.key_pressed(egui::Key::S) {
                    actions.push(Action::SkipStatus);
                }
            });
        }
    }
}

/// The status whose number key (1–7, in [`ProjectStatus::ASSIGNABLE`] order)
/// was pressed this frame.
fn status_key(i: &egui::InputState) -> Option<ProjectStatus> {
    const KEYS: [egui::Key; 7] = [
        egui::Key::Num1,
        egui::Key::Num2,
        egui::Key::Num3,
        egui::Key::Num4,
        egui::Key::Num5,
        egui::Key::Num6,
        egui::Key::Num7,
    ];
    KEYS.iter()
        .zip(ProjectStatus::ASSIGNABLE)
        .find(|(k, _)| i.key_pressed(**k))
        .map(|(_, s)| s)
}

/// The purpose whose letter (S, W, U; see [`Purpose::key_name`]) was pressed
/// this frame.
fn purpose_key(i: &egui::InputState) -> Option<Purpose> {
    [
        (egui::Key::S, Purpose::Showcase),
        (egui::Key::W, Purpose::Workshop),
        (egui::Key::U, Purpose::Undecided),
    ]
    .into_iter()
    .find(|(k, _)| i.key_pressed(*k))
    .map(|(_, p)| p)
}

/// Showcase / Workshop / Undecided buttons. `current` is shown pressed and
/// disabled; with `None`, Undecided isn't offered. Returns the one clicked.
fn purpose_buttons(ui: &mut egui::Ui, current: Option<Purpose>) -> Option<Purpose> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        for p in Purpose::ALL {
            if current.is_none() && p == Purpose::Undecided {
                continue;
            }
            let is_current = current == Some(p);
            let button = egui::Button::new(
                RichText::new(format!("{} {}", p.key_name(), p.label())).color(Color32::WHITE),
            )
            .fill(purpose_color(p))
            .selected(is_current);
            if ui
                .add_enabled(!is_current, button)
                .on_hover_text(format!("{} (key {})", p.description(), p.key_name()))
                .clicked()
            {
                picked = Some(p);
            }
        }
    });
    picked
}

/// "Mark as mine" / "Mark as contributing".
fn ownership_toggle_label(to: Ownership) -> String {
    format!("Mark as {}", to.label().to_lowercase())
}

fn ownership_color(ownership: Ownership) -> Color32 {
    match ownership {
        Ownership::Mine => Color32::from_rgb(70, 110, 160),
        Ownership::Contributing => Color32::from_rgb(130, 90, 160),
    }
}

fn purpose_color(purpose: Purpose) -> Color32 {
    match purpose {
        Purpose::Showcase => Color32::from_rgb(190, 145, 30),
        Purpose::Workshop => Color32::from_rgb(85, 110, 125),
        Purpose::Undecided => Color32::from_rgb(110, 110, 110),
    }
}

/// A small marker after a project's name, for Showcase projects only (the
/// ones worth noticing); nothing for the rest, to keep the list quiet.
fn purpose_marker(ui: &mut egui::Ui, purpose: Purpose) {
    if purpose == Purpose::Showcase {
        ui.colored_label(purpose_color(purpose), "◆")
            .on_hover_text("Showcase");
    }
}

/// A row of colored, numbered status buttons. `current` is shown pressed and
/// disabled. Returns the status clicked, if any.
fn status_buttons(ui: &mut egui::Ui, current: Option<ProjectStatus>) -> Option<ProjectStatus> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        for (i, s) in ProjectStatus::ASSIGNABLE.into_iter().enumerate() {
            let is_current = current == Some(s);
            let button = egui::Button::new(
                RichText::new(format!("{} {}", i + 1, s.label())).color(Color32::WHITE),
            )
            .fill(status_color(s))
            .selected(is_current);
            if ui
                .add_enabled(!is_current, button)
                .on_hover_text(format!("{} (key {})", s.description(), i + 1))
                .clicked()
            {
                picked = Some(s);
            }
        }
    });
    picked
}

/// What the list's row functions share while drawing one frame.
struct ListCtx<'a> {
    selection: &'a Selection,
    /// The project being edited, if any.
    highlight: Option<i64>,
    actions: &'a mut Vec<Action>,
    /// Ids in drawing order; becomes `TrackerApp::list_order`.
    order: Vec<i64>,
    scroll_to: Option<i64>,
}

impl ListCtx<'_> {
    fn is_selected(&self, id: i64) -> bool {
        self.selection.contains(id) || self.highlight == Some(id)
    }

    /// Who a right-click menu on `id` acts on: the whole selection if `id`
    /// is part of a multi-selection, otherwise just `id`.
    fn targets(&self, id: i64) -> Vec<i64> {
        if self.selection.len() > 1 && self.selection.contains(id) {
            self.selection.ids().iter().copied().collect()
        } else {
            vec![id]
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
    fn build(projects: &[&'a Project]) -> Self {
        let mut root = GroupTree::default();
        for &p in projects {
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

    /// Every project in this folder and the folders inside it.
    fn ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.projects.iter().map(|p| p.id).collect();
        for (_, sub) in self.folders.values() {
            ids.extend(sub.ids());
        }
        ids
    }
}

/// The projects in the chosen layout: a folder tree, label sections, or flat
/// (sectioned by status or technology when sorted that way).
fn show_layout(
    ui: &mut egui::Ui,
    projects: &[&Project],
    layout: ListLayout,
    sort: SortOrder,
    cx: &mut ListCtx<'_>,
) {
    match layout {
        ListLayout::Folders => {
            let tree = GroupTree::build(projects);
            show_tree(ui, &tree, "", cx);
        }
        ListLayout::Labels => {
            let sections = build_sections(projects, SectionBy::Label);
            show_sections(ui, sections, Some(TagKind::Label), cx);
        }
        ListLayout::Flat => match sort {
            SortOrder::Status => {
                let sections = build_sections(projects, SectionBy::Status);
                show_sections(ui, sections, None, cx);
            }
            SortOrder::Technology => {
                let sections = build_sections(projects, SectionBy::Technology);
                show_sections(ui, sections, Some(TagKind::Technology), cx);
            }
            _ => {
                for p in projects {
                    project_row(ui, p, cx, false);
                }
            }
        },
    }
}

fn show_tree(ui: &mut egui::Ui, tree: &GroupTree<'_>, path: &str, cx: &mut ListCtx<'_>) {
    for (name, sub) in tree.folders.values() {
        let full = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}/{name}")
        };
        let header = egui::CollapsingHeader::new(format!("📁 {name} ({})", sub.count()))
            .id_salt(("group", full.to_lowercase()))
            .default_open(true)
            .show(ui, |ui| show_tree(ui, sub, &full, cx));
        let actions = &mut *cx.actions;
        header.header_response.context_menu(|ui| {
            rename_item(ui, RenameTarget::Group(full.clone()), actions);
            purpose_menu(ui, &sub.ids(), actions);
        });
    }
    for p in &tree.projects {
        project_row(ui, p, cx, false);
    }
}

/// "Set purpose of all N" in a folder or section heading's right-click menu:
/// appraise a whole collection at once.
fn purpose_menu(ui: &mut egui::Ui, ids: &[i64], actions: &mut Vec<Action>) {
    ui.menu_button(format!("Set purpose of all {}", ids.len()), |ui| {
        for p in Purpose::ALL {
            let text = RichText::new(p.label()).color(purpose_color(p));
            if ui.button(text).on_hover_text(p.description()).clicked() {
                actions.push(Action::BulkPurpose(ids.to_vec(), p));
                ui.close();
            }
        }
    });
}

/// Collapsible sections from [`build_sections`]. With `kind`, the headings
/// are tags of that kind and can be renamed from their right-click menu.
fn show_sections(
    ui: &mut egui::Ui,
    sections: Vec<(String, Vec<&Project>)>,
    kind: Option<TagKind>,
    cx: &mut ListCtx<'_>,
) {
    for (key, list) in sections {
        let ids: Vec<i64> = list.iter().map(|p| p.id).collect();
        let header = egui::CollapsingHeader::new(format!("{key} ({})", list.len()))
            .id_salt(("section", key.to_lowercase()))
            .default_open(true)
            .show(ui, |ui| {
                for p in list {
                    project_row(ui, p, cx, false);
                }
            });
        let renamable = kind.filter(|_| key != NO_TECH && key != NO_LABEL);
        let actions = &mut *cx.actions;
        header.header_response.context_menu(|ui| {
            if let Some(kind) = renamable {
                rename_item(ui, RenameTarget::Tag(kind, key.clone()), actions);
            }
            purpose_menu(ui, &ids, actions);
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SectionBy {
    Status,
    Technology,
    Label,
}

/// Split the list under headings: one per status, technology or label. With
/// technologies and labels a project appears under each of its tags, and
/// untagged projects come last.
fn build_sections<'a>(projects: &[&'a Project], by: SectionBy) -> Vec<(String, Vec<&'a Project>)> {
    let none = match by {
        SectionBy::Technology => NO_TECH,
        SectionBy::Label => NO_LABEL,
        SectionBy::Status => "",
    };
    let mut sections: Vec<(String, Vec<&Project>)> = Vec::new();
    fn add<'a>(sections: &mut Vec<(String, Vec<&'a Project>)>, key: &str, p: &'a Project) {
        match sections
            .iter_mut()
            .find(|(k, _)| k.to_lowercase() == key.to_lowercase())
        {
            Some((_, list)) => list.push(p),
            None => sections.push((key.to_string(), vec![p])),
        }
    }
    for p in projects {
        let tags = match by {
            SectionBy::Status => {
                add(&mut sections, p.status.label(), p);
                continue;
            }
            SectionBy::Technology => &p.technologies,
            SectionBy::Label => &p.labels,
        };
        if tags.is_empty() {
            add(&mut sections, none, p);
        }
        for t in tags {
            add(&mut sections, t, p);
        }
    }
    if by != SectionBy::Status {
        sections.sort_by_key(|(k, _)| (k == none, k.to_lowercase()));
    }
    if by == SectionBy::Technology {
        for (_, list) in &mut sections {
            list.sort_by_key(|p| (p.status.sort_rank(), p.name.to_lowercase()));
        }
    }
    sections
}

/// Favorites pinned above the list, by name so each keeps its place, with a
/// quick Run button. They also stay in their usual folder or section below.
fn show_favorites(ui: &mut egui::Ui, projects: &[Project], cx: &mut ListCtx<'_>) {
    let mut favorites: Vec<&Project> = projects.iter().filter(|p| p.favorite).collect();
    if favorites.is_empty() {
        return;
    }
    favorites.sort_by_key(|p| p.name.to_lowercase());
    egui::CollapsingHeader::new(format!("★ Favorites ({})", favorites.len()))
        .id_salt("favorites")
        .default_open(true)
        .show(ui, |ui| {
            for p in favorites {
                project_row(ui, p, cx, true);
            }
        });
    ui.separator();
}

fn favorite_label(p: &Project) -> &'static str {
    if p.favorite {
        "★ Remove from favorites"
    } else {
        "☆ Add to favorites"
    }
}

/// One project in the list. `quick_run` adds a ▶ button when the project can run.
fn project_row(ui: &mut egui::Ui, p: &Project, cx: &mut ListCtx<'_>, quick_run: bool) {
    let index = cx.order.len();
    cx.order.push(p.id);
    ui.horizontal(|ui| {
        status_badge(ui, p.status);
        let resp = ui.selectable_label(cx.is_selected(p.id), &p.name);
        if cx.scroll_to == Some(p.id) {
            resp.scroll_to_me(Some(egui::Align::Center));
        }
        if resp.clicked() {
            let m = ui.input(|i| i.modifiers);
            cx.actions.push(Action::Click {
                id: p.id,
                index,
                ctrl: m.command,
                shift: m.shift,
            });
        }
        let targets = cx.targets(p.id);
        let actions = &mut *cx.actions;
        resp.context_menu(|ui| {
            if targets.len() > 1 {
                ui.weak(format!("{} selected projects", targets.len()));
            } else {
                launch_menu(ui, p, actions);
            }
            ui.separator();
            ui.menu_button("Set status", |ui| {
                for (i, s) in ProjectStatus::ASSIGNABLE.into_iter().enumerate() {
                    let text =
                        RichText::new(format!("{} {}", i + 1, s.label())).color(status_color(s));
                    if ui.button(text).on_hover_text(s.description()).clicked() {
                        actions.push(Action::BulkStatus(targets.clone(), s));
                        ui.close();
                    }
                }
            });
            ui.menu_button("Set purpose", |ui| {
                for purpose in Purpose::ALL {
                    let text = RichText::new(format!("{} {}", purpose.key_name(), purpose.label()))
                        .color(purpose_color(purpose));
                    let current = targets.len() == 1 && p.purpose == purpose;
                    if ui
                        .add_enabled(!current, egui::Button::new(text))
                        .on_hover_text(purpose.description())
                        .clicked()
                    {
                        actions.push(Action::BulkPurpose(targets.clone(), purpose));
                        ui.close();
                    }
                }
            });
            if targets.len() > 1 {
                if ui.button("★ Add all to favorites").clicked() {
                    actions.push(Action::BulkFavorite(targets.clone(), true));
                    ui.close();
                }
                if ui.button("☆ Remove all from favorites").clicked() {
                    actions.push(Action::BulkFavorite(targets.clone(), false));
                    ui.close();
                }
            } else if ui.button(favorite_label(p)).clicked() {
                actions.push(Action::SetFavorite(p.id, !p.favorite));
                ui.close();
            }
            if targets.len() > 1 {
                for o in Ownership::ALL {
                    if ui
                        .button(format!("Mark all as {}", o.label().to_lowercase()))
                        .clicked()
                    {
                        actions.push(Action::BulkOwnership(targets.clone(), o));
                        ui.close();
                    }
                }
            } else if ui
                .button(ownership_toggle_label(p.ownership.toggled()))
                .clicked()
            {
                actions.push(Action::BulkOwnership(
                    targets.clone(),
                    p.ownership.toggled(),
                ));
                ui.close();
            }
            ui.separator();
            let label = match targets.len() {
                1 => "🗑 Delete…".to_string(),
                n => format!("🗑 Delete {n} projects…"),
            };
            if ui.button(label).clicked() {
                actions.push(Action::RequestDelete(targets.clone()));
                ui.close();
            }
        });
        if p.favorite {
            ui.colored_label(FAVORITE_COLOR, "★")
                .on_hover_text("Favorite");
        }
        purpose_marker(ui, p.purpose);
        if quick_run
            && let Some(command) = launch::effective_command(p)
            && launch::project_dir(p).is_ok()
            && ui
                .small_button("▶")
                .on_hover_text(format!("Run `{command}`"))
                .clicked()
        {
            cx.actions.push(Action::Launch(p.id, LaunchKind::Run));
        }
    });
}

/// "Open in VS Code", "Open in Android Studio", … for the project's editor.
fn editor_label(p: &Project) -> String {
    format!("Open in {}", launch::effective_editor(p).0.name())
}

/// Right-click menu on a project in the list.
fn launch_menu(ui: &mut egui::Ui, p: &Project, actions: &mut Vec<Action>) {
    let has_dir = launch::project_dir(p).is_ok();
    let command = launch::effective_command(p);
    let mut item = |ui: &mut egui::Ui, enabled: bool, label: String, kind: LaunchKind| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            actions.push(Action::Launch(p.id, kind));
            ui.close();
        }
    };
    let run_label = match &command {
        Some(c) => format!("▶ Run  ({c})"),
        None => "▶ Run".to_string(),
    };
    item(ui, has_dir && command.is_some(), run_label, LaunchKind::Run);
    item(ui, has_dir, "Open folder".into(), LaunchKind::Folder);
    item(ui, has_dir, editor_label(p), LaunchKind::Editor);
    item(ui, has_dir, "Open terminal".into(), LaunchKind::Terminal);
    if !has_dir {
        ui.weak("No local folder on this computer");
    } else if command.is_none() {
        ui.weak("No run command set");
    }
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

const FAVORITE_COLOR: Color32 = Color32::from_rgb(210, 140, 30);

fn status_color(status: ProjectStatus) -> Color32 {
    match status {
        ProjectStatus::Unset => Color32::from_rgb(90, 100, 115),
        ProjectStatus::Planned => Color32::from_rgb(70, 130, 200),
        ProjectStatus::Active => Color32::from_rgb(40, 150, 70),
        ProjectStatus::Paused => Color32::from_rgb(210, 140, 30),
        ProjectStatus::Complete => Color32::from_rgb(130, 90, 190),
        ProjectStatus::Archived => Color32::from_rgb(120, 120, 120),
        ProjectStatus::Abandoned => Color32::from_rgb(160, 70, 60),
        ProjectStatus::Unknown => Color32::from_rgb(150, 125, 95),
    }
}

/// A fixed-width colored status label, so names line up in the list.
fn status_badge(ui: &mut egui::Ui, status: ProjectStatus) {
    // Monospace at a small size. (`.small()` would switch back to the
    // proportional font, and the padding would no longer line names up.)
    ui.label(
        RichText::new(format!(" {:<10} ", status.label()))
            .monospace()
            .size(10.0)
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
        if ui
            .button(favorite_label(p))
            .on_hover_text("Favorites are pinned at the top of the project list")
            .clicked()
        {
            actions.push(Action::SetFavorite(p.id, !p.favorite));
        }
        let other = p.ownership.toggled();
        if ui
            .button(ownership_toggle_label(other))
            .on_hover_text(other.description())
            .clicked()
        {
            actions.push(Action::BulkOwnership(vec![p.id], other));
        }
        if ui
            .button("🗑 Delete…")
            .on_hover_text("Remove from the tracker for good (asks first). Del key")
            .clicked()
        {
            actions.push(Action::RequestDelete(vec![p.id]));
        }
    });
    if let Some(s) = status_buttons(ui, Some(p.status)) {
        actions.push(Action::BulkStatus(vec![p.id], s));
    }
    if let Some(purpose) = purpose_buttons(ui, Some(p.purpose)) {
        actions.push(Action::BulkPurpose(vec![p.id], purpose));
    }
    ui.weak("Keys: 1–7 set the status, S / W / U the purpose; ↑/↓ move through the list.");

    let dir = launch::project_dir(p);
    let command = launch::effective_command(p);
    let this_app = dir.as_deref().is_ok_and(launch::is_this_app);
    ui.horizontal_wrapped(|ui| {
        let no_dir = match &dir {
            Ok(_) => String::new(),
            Err(e) => e.clone(),
        };
        let mut button = |ui: &mut egui::Ui, enabled: bool, label: &str, hover: String, kind| {
            if ui
                .add_enabled(enabled, egui::Button::new(label))
                .on_hover_text(hover)
                .on_disabled_hover_text(if no_dir.is_empty() {
                    "Set a run command with Edit"
                } else {
                    no_dir.as_str()
                })
                .clicked()
            {
                actions.push(Action::Launch(p.id, kind));
            }
        };
        let ok = dir.is_ok();
        let run_hover = match &command {
            Some(c) => format!("Run `{c}` in a new console window"),
            None => String::new(),
        };
        button(
            ui,
            ok && command.is_some(),
            "▶ Run",
            run_hover,
            LaunchKind::Run,
        );
        button(
            ui,
            ok,
            "📂 Open folder",
            "Show in the file explorer".into(),
            LaunchKind::Folder,
        );
        let (editor, guessed) = launch::effective_editor(p);
        let editor_hover = match (&editor, guessed) {
            (launch::EditorChoice::Custom(c), _) => format!("Run `{c}`"),
            (_, true) => format!(
                "Open the folder in {}. Picked for this project; choose another with Edit.",
                editor.name()
            ),
            (_, false) => format!("Open the folder in {}", editor.name()),
        };
        button(ui, ok, &editor_label(p), editor_hover, LaunchKind::Editor);
        button(
            ui,
            ok,
            "Terminal",
            "Open a terminal in the folder".into(),
            LaunchKind::Terminal,
        );
    });
    if this_app {
        ui.weak(
            "This is the Project Tracker's own source. Run builds it into a separate \
             target folder so it doesn't clash with the copy you're using now; both \
             copies share the same database.",
        );
    }
    ui.separator();

    egui::Grid::new("details")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .striped(true)
        .show(ui, |ui| {
            ui.strong("Status");
            ui.label(format!("{} — {}", p.status.label(), p.status.description()));
            ui.end_row();

            ui.strong("Purpose");
            ui.label(format!(
                "{} — {}",
                p.purpose.label(),
                p.purpose.description()
            ));
            ui.end_row();

            ui.strong("Ownership");
            ui.colored_label(ownership_color(p.ownership), p.ownership.label())
                .on_hover_text(p.ownership.description());
            ui.end_row();

            ui.strong("Group");
            match &p.group {
                Some(g) => {
                    let r = ui
                        .small_button(g)
                        .on_hover_text("Click to show only this group. Right-click to rename it.");
                    if r.clicked() {
                        actions.push(Action::FilterByGroup(g.clone()));
                    }
                    r.context_menu(|ui| {
                        rename_item(ui, RenameTarget::Group(g.clone()), actions);
                    });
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

            ui.strong("Run command");
            match (&p.run_command, &command) {
                (Some(c), _) => ui.monospace(c),
                (None, Some(c)) => ui
                    .weak(format!("{c}  (suggested)"))
                    .on_hover_text("Guessed from the technologies. Set your own with Edit."),
                (None, None) => ui.weak("None"),
            };
            ui.end_row();

            ui.strong("Editor");
            match (&p.editor, launch::effective_editor(p)) {
                (Some(_), (launch::EditorChoice::Custom(c), _)) => ui.monospace(c),
                (Some(_), (e, _)) => ui.label(e.name()),
                (None, (e, _)) => ui.weak(format!("{}  (automatic)", e.name())).on_hover_text(
                    "Android Studio for Android projects, VS Code otherwise. Choose one with Edit.",
                ),
            };
            ui.end_row();

            ui.strong("Technologies");
            tag_chips(ui, &p.technologies, TagKind::Technology, actions);
            ui.end_row();

            ui.strong("Skills");
            tag_chips(ui, &p.skills, TagKind::Skill, actions);
            ui.end_row();

            ui.strong("Labels");
            tag_chips(ui, &p.labels, TagKind::Label, actions);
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
            let r = ui.small_button(tag).on_hover_text(format!(
                "Click to show only projects with this {0}. Right-click to rename the {0}.",
                kind.label().to_lowercase()
            ));
            if r.clicked() {
                actions.push(Action::FilterByTag(kind, tag.clone()));
            }
            r.context_menu(|ui| {
                rename_item(ui, RenameTarget::Tag(kind, tag.clone()), actions);
            });
        }
    });
}

fn edit_view(
    ui: &mut egui::Ui,
    existing: bool,
    form: &mut ProjectForm,
    errors: &[String],
    [known_groups, known_technologies, known_skills, known_labels]: [&[String]; 4],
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
            suggest_field(
                ui,
                "edit_group",
                &mut form.group,
                known_groups,
                SuggestMode::Whole,
                "e.g. Rust/Tinkering Projects",
                400.0,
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

            ui.strong("Labels")
                .on_hover_text("Any collections you like. A project can have many labels.");
            tag_input(ui, &mut form.labels, "e.g. game jam, tools", known_labels);
            ui.end_row();

            ui.strong("Next action");
            ui.add(
                egui::TextEdit::singleline(&mut form.next_action)
                    .hint_text("What should happen next?")
                    .desired_width(400.0),
            );
            ui.end_row();

            ui.strong("Run command");
            let techs = parse_tags(&form.technologies).unwrap_or_default();
            let hint = launch::suggested_command(&techs)
                .map(|c| format!("{c}  (suggested if left empty)"))
                .unwrap_or_else(|| "e.g. cargo run".to_string());
            ui.vertical(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut form.run_command)
                        .hint_text(hint)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(400.0),
                );
                ui.weak("Runs in the local directory, in a new console window.");
            });
            ui.end_row();

            ui.strong("Editor");
            editor_field(ui, &mut form.editor, &techs, form.local_dir.trim());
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

/// The edit form's editor choice: automatic, a known editor, or a custom
/// command line typed into its own field.
fn editor_field(ui: &mut egui::Ui, editor: &mut String, techs: &[String], dir: &str) {
    use launch::Editor;
    // "Custom" with nothing typed yet looks like "automatic" in the text, so
    // remember the choice (per form: the form is boxed, so its address holds).
    let custom_id = ui
        .id()
        .with(("editor_custom", editor as *const String as usize));
    let typed_custom = !editor.trim().is_empty() && Editor::parse(editor).is_none();
    let mut custom = typed_custom || ui.data(|d| d.get_temp::<bool>(custom_id)).unwrap_or(false);
    let auto = launch::suggested_editor(techs, (!dir.is_empty()).then(|| Path::new(dir)));
    let auto_text = format!("Automatic ({})", auto.label());
    let selected = match Editor::parse(editor) {
        _ if custom => "Custom command…".to_string(),
        Some(e) => e.label().to_string(),
        None => auto_text.clone(),
    };
    ui.vertical(|ui| {
        egui::ComboBox::from_id_salt("edit_editor")
            .selected_text(selected)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(!custom && editor.trim().is_empty(), auto_text)
                    .on_hover_text("Android Studio for Android projects, VS Code otherwise")
                    .clicked()
                {
                    editor.clear();
                    custom = false;
                }
                for e in Editor::ALL {
                    if ui
                        .selectable_label(!custom && Editor::parse(editor) == Some(e), e.label())
                        .clicked()
                    {
                        *editor = e.key().to_string();
                        custom = false;
                    }
                }
                if ui
                    .selectable_label(custom, "Custom command…")
                    .on_hover_text("Any other editor or IDE")
                    .clicked()
                    && !custom
                {
                    editor.clear();
                    custom = true;
                }
            });
        if custom {
            ui.add(
                egui::TextEdit::singleline(editor)
                    .hint_text(r#"e.g. "C:\Program Files\…\idea64.exe""#)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(400.0),
            );
            ui.weak("The folder is added at the end, in quotes, or wherever you write {dir}.");
        }
    });
    ui.data_mut(|d| d.insert_temp(custom_id, custom));
}

/// Comma-separated tag field that suggests existing tags as you type (all
/// unused ones as soon as it has focus).
fn tag_input(ui: &mut egui::Ui, text: &mut String, hint: &str, known: &[String]) {
    suggest_field(
        ui,
        ("tag_input", hint),
        text,
        known,
        SuggestMode::List,
        hint,
        400.0,
    );
}

fn import_view(
    ui: &mut egui::Ui,
    iv: &mut ImportView,
    source_watched: bool,
    actions: &mut Vec<Action>,
) {
    let github = iv.is_github();
    let inbox = iv.is_inbox();
    match &iv.source {
        ImportSource::Folder(root) => {
            ui.heading("Import from folder");
            ui.horizontal(|ui| {
                ui.weak(root.display().to_string());
                if !source_watched
                    && ui
                        .small_button("👁 Watch this folder")
                        .on_hover_text(
                            "Check this folder for new projects later, so they show up in the \
                             Inbox without another import",
                        )
                        .clicked()
                {
                    actions.push(Action::WatchFolder(root.clone()));
                }
            });
        }
        ImportSource::GitHub => {
            ui.heading("Import from GitHub");
            ui.weak("Repositories owned by the account the GitHub CLI (gh) is signed in to.");
        }
        ImportSource::Inbox => {
            ui.heading("📥 Inbox");
            ui.weak(
                "Projects in your watched folders that you don't track yet. Import the ones \
                 worth tracking; dismiss the rest so they stop showing up here.",
            );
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
    if inbox {
        ui.label(format!("{new} new project(s)."));
    } else {
        ui.label(format!(
            "Found {} repositories: {new} new, {update} with information to add to projects \
             you already track, and {tracked} already up to date.",
            iv.rows.len()
        ));
    }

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
        if inbox
            && ui
                .add_enabled(
                    selected > 0,
                    egui::Button::new(format!("Dismiss {selected} selected")),
                )
                .on_hover_text(
                    "Not worth tracking: keep these out of the inbox from now on. Nothing on \
                     disk is touched.",
                )
                .clicked()
        {
            actions.push(Action::DismissInbox);
        }
        if ui.button(if inbox { "Close" } else { "Cancel" }).clicked() {
            actions.push(Action::CancelImport);
        }
        ui.separator();
        // Some(Some(x)): set every row to x; Some(None): select only your own work.
        let mut set_all: Option<Option<bool>> = None;
        if ui
            .button("Select all mine")
            .on_hover_text(
                "Select every repository that isn't a fork or someone else's, \
                 and deselect the rest",
            )
            .clicked()
        {
            set_all = Some(None);
        }
        if ui.button("Select all").clicked() {
            set_all = Some(Some(true));
        }
        if ui.button("Select none").clicked() {
            set_all = Some(Some(false));
        }
        if let Some(value) = set_all {
            for i in 0..iv.rows.len() {
                if iv.is_visible(&iv.rows[i]) && !matches!(iv.rows[i].plan, Plan::UpToDate { .. }) {
                    let row = &mut iv.rows[i];
                    row.selected = value.unwrap_or(!row.candidate.is_others());
                }
            }
        }
        ui.separator();
        let others = iv.rows.iter().filter(|r| r.candidate.is_others()).count();
        ui.checkbox(
            &mut iv.show_others,
            format!("Show forks and others' repos ({others})"),
        )
        .on_hover_text(
            "Check the ones you contribute to: they're imported under Contributing, \
             in their own section of the list.",
        );
        ui.checkbox(&mut iv.show_tracked, "Show up-to-date");
    });
    if let Some(note) = &iv.note {
        ui.colored_label(ui.visuals().warn_fg_color, note);
    }
    ui.weak(
        "New projects start with status Unset, and you'll be asked to choose each one's status \
         afterwards (or skip). For projects you already track, only empty fields are filled in \
         and missing technologies added; nothing you've entered is overwritten.",
    );
    ui.add_space(4.0);

    let (show_others, show_tracked) = (iv.show_others, iv.show_tracked);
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
                if (!show_others && row.candidate.is_others())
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
                    if c.foreign {
                        let owner = c.github_owner().unwrap_or_default();
                        ui.weak(format!("{owner}'s"))
                            .on_hover_text(format!("A copy of {owner}'s repository"));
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

/// Several projects selected: change them together, and compare them side by
/// side (e.g. to pick which copy of a duplicate to keep).
#[allow(clippy::too_many_arguments)]
fn bulk_view(
    ui: &mut egui::Ui,
    projects: &[Project],
    form: &mut BulkForm,
    known_groups: &[String],
    known_labels: &[String],
    known_technologies: &[String],
    from_dupes: bool,
    actions: &mut Vec<Action>,
) {
    let ids: Vec<i64> = projects.iter().map(|p| p.id).collect();
    ui.horizontal(|ui| {
        ui.heading(format!("{} projects selected", projects.len()));
        if from_dupes && ui.button("◀ Back to duplicates").clicked() {
            actions.push(Action::FindDuplicates);
        }
        if ui.button("Clear selection").on_hover_text("Esc").clicked() {
            actions.push(Action::ClearSelection);
        }
        if ui
            .button(format!("🗑 Delete {}…", projects.len()))
            .on_hover_text("Remove these from the tracker for good (asks first). Del key")
            .clicked()
        {
            actions.push(Action::RequestDelete(ids.clone()));
        }
    });
    ui.weak("Changes here apply to every selected project.");
    ui.separator();

    egui::Grid::new("bulk_actions")
        .num_columns(2)
        .spacing([16.0, 10.0])
        .show(ui, |ui| {
            ui.strong("Status");
            ui.vertical(|ui| {
                if let Some(s) = status_buttons(ui, None) {
                    actions.push(Action::BulkStatus(ids.clone(), s));
                }
            });
            ui.end_row();

            ui.strong("Purpose");
            ui.horizontal(|ui| {
                let mut picked = purpose_buttons(ui, None);
                if ui.small_button("Back to Undecided").clicked() {
                    picked = Some(Purpose::Undecided);
                }
                if let Some(p) = picked {
                    actions.push(Action::BulkPurpose(ids.clone(), p));
                }
            });
            ui.end_row();

            ui.strong("Favorites");
            ui.horizontal(|ui| {
                if ui.button("★ Add all").clicked() {
                    actions.push(Action::BulkFavorite(ids.clone(), true));
                }
                if ui.button("☆ Remove all").clicked() {
                    actions.push(Action::BulkFavorite(ids.clone(), false));
                }
            });
            ui.end_row();

            ui.strong("Ownership");
            ui.horizontal(|ui| {
                for o in Ownership::ALL {
                    let text = RichText::new(o.label()).color(ownership_color(o));
                    if ui.button(text).on_hover_text(o.description()).clicked() {
                        actions.push(Action::BulkOwnership(ids.clone(), o));
                    }
                }
            });
            ui.end_row();

            ui.strong("Group").on_hover_text(
                "The folder-style group (one per project). Labels below let a \
                 project be in several collections at once.",
            );
            ui.horizontal_wrapped(|ui| {
                suggest_field(
                    ui,
                    "bulk_group",
                    &mut form.group,
                    known_groups,
                    SuggestMode::Whole,
                    "e.g. Learning/Tutorials",
                    260.0,
                );
                let group = normalize_group(&form.group);
                if ui
                    .add_enabled(group.is_some(), egui::Button::new("Move to group"))
                    .clicked()
                {
                    actions.push(Action::BulkGroup(ids.clone(), group));
                }
                if ui.button("Remove from group").clicked() {
                    actions.push(Action::BulkGroup(ids.clone(), None));
                }
            });
            ui.end_row();

            ui.strong("Labels");
            bulk_tag_row(
                ui,
                TagKind::Label,
                &mut form.label,
                known_labels,
                &ids,
                actions,
            );
            ui.end_row();

            ui.strong("Technologies");
            bulk_tag_row(
                ui,
                TagKind::Technology,
                &mut form.technology,
                known_technologies,
                &ids,
                actions,
            );
            ui.end_row();
        });

    ui.add_space(8.0);
    ui.separator();
    ui.strong("Side by side");
    ui.weak(
        "Looking for duplicates? \"Keep\" merges the others into that project: it fills in \
         what it's missing, and the others are archived (never deleted).",
    );
    ui.add_space(4.0);
    egui::ScrollArea::horizontal().show(ui, |ui| {
        egui::Grid::new("bulk_compare")
            .num_columns(11)
            .striped(true)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                for h in [
                    "",
                    "Name",
                    "Status",
                    "Purpose",
                    "Ownership",
                    "Group",
                    "Labels",
                    "Technologies",
                    "Modified",
                    "Folder",
                    "Repository",
                ] {
                    ui.strong(h);
                }
                ui.end_row();
                for p in projects {
                    if ui
                        .small_button("Keep")
                        .on_hover_text(format!("Merge the others into \"{}\"…", p.name))
                        .clicked()
                    {
                        actions.push(Action::RequestMerge(p.id));
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .link(&p.name)
                            .on_hover_text("Open this project")
                            .clicked()
                        {
                            actions.push(Action::Select(p.id));
                        }
                        if p.favorite {
                            ui.colored_label(FAVORITE_COLOR, "★");
                        }
                    });
                    status_badge(ui, p.status);
                    ui.colored_label(purpose_color(p.purpose), p.purpose.label());
                    ui.colored_label(ownership_color(p.ownership), p.ownership.label());
                    ui.label(p.group.as_deref().unwrap_or("—"));
                    ui.label(join_or_dash(&p.labels));
                    ui.label(join_or_dash(&p.technologies));
                    ui.label(ago(p.updated_at))
                        .on_hover_text(when(p.updated_at));
                    match &p.local_dir {
                        Some(d) if Path::new(d).is_dir() => ui.label(d),
                        Some(d) => ui
                            .colored_label(ui.visuals().warn_fg_color, d)
                            .on_hover_text("Not found on this computer"),
                        None => ui.weak("—"),
                    };
                    match &p.repo_url {
                        Some(u) => ui.hyperlink_to(u.trim_start_matches("https://"), u),
                        None => ui.weak("—"),
                    };
                    ui.end_row();
                }
            });
    });
}

fn join_or_dash(items: &[String]) -> String {
    if items.is_empty() {
        "—".into()
    } else {
        items.join(", ")
    }
}

/// Text field plus Add / Remove for one kind of tag, applied to `ids`.
/// Accepts several comma-separated tags.
fn bulk_tag_row(
    ui: &mut egui::Ui,
    kind: TagKind,
    text: &mut String,
    known: &[String],
    ids: &[i64],
    actions: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        let hint = match kind {
            TagKind::Label => "e.g. game jam, maybe duplicate",
            _ => "e.g. Godot",
        };
        suggest_field(
            ui,
            ("bulk_tag", kind.as_str()),
            text,
            known,
            SuggestMode::List,
            hint,
            260.0,
        );
        let parsed = parse_tags(text);
        let tags = parsed.clone().unwrap_or_default();
        let ok = !tags.is_empty();
        if ui.add_enabled(ok, egui::Button::new("Add")).clicked() {
            actions.push(Action::BulkTag(ids.to_vec(), kind, tags.clone(), true));
        }
        if ui.add_enabled(ok, egui::Button::new("Remove")).clicked() {
            actions.push(Action::BulkTag(ids.to_vec(), kind, tags, false));
        }
        if let Err(e) = parsed {
            ui.colored_label(ui.visuals().warn_fg_color, e);
        }
    });
}

fn dupes_view(ui: &mut egui::Ui, dv: &DupesView, numbered: &mut bool, actions: &mut Vec<Action>) {
    ui.heading("Possible duplicates");
    ui.weak(
        "Projects with similar names (ignoring case, punctuation and endings like \"old\", \
         \"copy\" or \"v2\"), the same repository, or the same folder. Every status is \
         included, whatever the list filter shows. Compare a group to merge copies or set \
         their statuses.",
    );
    if ui
        .checkbox(
            numbered,
            "Count numbered versions as copies (game, game2, game-3)",
        )
        .changed()
    {
        actions.push(Action::FindDuplicates);
    }
    ui.separator();
    if dv.groups.is_empty() {
        ui.label("No likely duplicates found.");
        return;
    }
    ui.label(format!("{} group(s) found.", dv.groups.len()));
    ui.add_space(4.0);
    for (i, g) in dv.groups.iter().enumerate() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if ui.button("Compare and merge…").clicked() {
                    actions.push(Action::SelectIds(g.ids.clone()));
                }
                ui.weak(g.reasons.join(", "));
            });
            egui::Grid::new(("dupe_group", i))
                .num_columns(4)
                .spacing([12.0, 2.0])
                .show(ui, |ui| {
                    for id in &g.ids {
                        let Some(p) = dv.projects.get(id) else {
                            continue;
                        };
                        status_badge(ui, p.status);
                        if ui.link(&p.name).clicked() {
                            actions.push(Action::Select(p.id));
                        }
                        ui.weak(p.group.as_deref().unwrap_or("—"));
                        ui.weak(ago(p.updated_at)).on_hover_text(when(p.updated_at));
                        ui.end_row();
                    }
                });
        });
    }
}

/// Dropdown state of one [`suggest_field`], kept in egui's memory.
#[derive(Clone, Default)]
struct SuggestState {
    open: bool,
    /// The suggestion chosen with the arrow keys.
    highlight: Option<usize>,
    /// The pointer was over the dropdown last frame. Clicking it takes focus
    /// from the text field, so the dropdown must stay up for that click.
    hovered: bool,
}

/// A single-line text field that drops down matching `options` while you
/// type. ↑/↓ pick one, Enter or Tab accepts it, Esc closes the list, or
/// click one. See [`suggestions`] for what matches.
fn suggest_field(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    options: &[String],
    mode: SuggestMode,
    hint: &str,
    width: f32,
) -> egui::Response {
    let id = ui.make_persistent_id(id_salt);
    let popup_id = id.with("suggest");
    let mut state: SuggestState = ui.data(|d| d.get_temp(popup_id)).unwrap_or_default();
    let matches = suggestions(text, options, mode);
    let focused = ui.memory(|m| m.has_focus(id));
    let mut accept: Option<String> = None;

    // Keys are taken before the text field sees them.
    if focused && state.open && !matches.is_empty() {
        ui.input_mut(|i| {
            let n = matches.len();
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                state.highlight = Some(state.highlight.map_or(0, |h| (h + 1).min(n - 1)));
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                state.highlight = state.highlight.and_then(|h| h.checked_sub(1));
            }
            if let Some(h) = state.highlight.filter(|h| *h < n)
                && (i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
            {
                accept = Some(matches[h].clone());
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                state.open = false;
            }
        });
    }

    let resp = ui.add(
        egui::TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .desired_width(width),
    );
    if resp.gained_focus() || resp.changed() {
        state.open = true;
        state.highlight = None;
    }

    let show = state.open && (resp.has_focus() || state.hovered) && !matches.is_empty();
    state.hovered = false;
    if show && accept.is_none() {
        let area = egui::Area::new(popup_id)
            .order(egui::Order::Foreground)
            .fixed_pos(resp.rect.left_bottom())
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(resp.rect.width() - 12.0);
                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            for (i, m) in matches.iter().enumerate() {
                                let r = ui.selectable_label(state.highlight == Some(i), m);
                                if state.highlight == Some(i) {
                                    r.scroll_to_me(None);
                                }
                                if r.clicked() {
                                    accept = Some(m.clone());
                                }
                            }
                        });
                });
            });
        state.hovered = ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|p| area.response.rect.contains(p));
    }

    if let Some(choice) = accept {
        *text = apply_suggestion(text, &choice, mode);
        state.highlight = None;
        state.hovered = false;
        // A list keeps going (the next tag); a single value is done.
        state.open = mode == SuggestMode::List;
        ui.memory_mut(|m| m.request_focus(id));
        if let Some(mut te) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
            let end = egui::text::CCursor::new(text.chars().count());
            te.cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            te.store(ui.ctx(), id);
        }
    }
    ui.data_mut(|d| d.insert_temp(popup_id, state));
    resp
}

impl TrackerApp {
    /// Apply the rename dialog. Errors stay in the dialog so the text isn't lost.
    fn rename(&mut self) {
        let Some(dlg) = &self.rename else {
            return;
        };
        let (target, text) = (dlg.target.clone(), dlg.text.clone());
        let result = match &target {
            RenameTarget::Group(old) => match normalize_group(&text) {
                None => Err("Enter a group name.".to_string()),
                Some(new) if new.chars().count() > MAX_NAME_LEN => {
                    Err(format!("A group can be at most {MAX_NAME_LEN} characters."))
                }
                Some(new) => self
                    .db
                    .rename_group(old, &new)
                    .map(|n| (new, n))
                    .map_err(|e| format!("Could not rename: {e}")),
            },
            RenameTarget::Tag(kind, old) => match parse_tags(&text) {
                Err(e) => Err(e),
                Ok(tags) if tags.len() != 1 => Err("Enter one name, without commas.".to_string()),
                Ok(mut tags) => {
                    let new = tags.remove(0);
                    self.db
                        .rename_tag(*kind, old, &new)
                        .map(|n| (new, n))
                        .map_err(|e| format!("Could not rename: {e}"))
                }
            },
        };
        let (new, n) = match result {
            Ok(r) => r,
            Err(e) => {
                if let Some(dlg) = &mut self.rename {
                    dlg.error = Some(e);
                }
                return;
            }
        };
        self.rename = None;
        // Keep a filter on the old name pointing at the same projects.
        match &target {
            RenameTarget::Group(old) => {
                if let Some(g) = &self.query.group {
                    let lower = g.to_lowercase();
                    let old_lower = old.to_lowercase();
                    if lower == old_lower || lower.starts_with(&format!("{old_lower}/")) {
                        let rest = g.get(old.len()..).unwrap_or("");
                        self.query.group = Some(format!("{new}{rest}"));
                    }
                }
                self.info(format!(
                    "Renamed group \"{old}\" to \"{new}\" ({n} project(s) moved)."
                ));
            }
            RenameTarget::Tag(kind, old) => {
                let filter = self.query.tag_filter_mut(*kind);
                if filter
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case(old))
                {
                    *filter = Some(new.clone());
                }
                self.info(format!(
                    "Renamed {} \"{old}\" to \"{new}\" on {n} project(s).",
                    kind.label().to_lowercase()
                ));
            }
        }
        self.reload();
    }

    fn rename_window(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(dlg) = &mut self.rename else {
            return;
        };
        let (title, explain, options): (String, String, &[String]) = match &dlg.target {
            RenameTarget::Group(g) => (
                "Rename group".into(),
                format!(
                    "Every project in \"{g}\", and in the groups inside it, moves to the \
                     new name. Pick an existing group to merge the two."
                ),
                &self.groups,
            ),
            RenameTarget::Tag(kind, t) => {
                let noun = kind.label().to_lowercase();
                (
                    format!("Rename {noun}"),
                    format!(
                        "Renames the {noun} \"{t}\" on every project that has it. Pick an \
                         existing {noun} to merge the two."
                    ),
                    match kind {
                        TagKind::Technology => &self.technologies,
                        TagKind::Skill => &self.skills,
                        TagKind::Label => &self.labels,
                    },
                )
            }
        };
        egui::Window::new(title)
            .id(egui::Id::new("rename_dialog"))
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, -80.0])
            .show(ctx, |ui| {
                ui.label(explain);
                ui.add_space(4.0);
                let resp = suggest_field(
                    ui,
                    "rename_text",
                    &mut dlg.text,
                    options,
                    SuggestMode::Whole,
                    "new name",
                    380.0,
                );
                if dlg.focus {
                    resp.request_focus();
                    dlg.focus = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    actions.push(Action::ConfirmRename);
                }
                if let Some(e) = &dlg.error {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked() {
                        actions.push(Action::ConfirmRename);
                    }
                    if ui.button("Cancel").clicked() {
                        actions.push(Action::CancelRename);
                    }
                });
            });
    }

    fn watched_window(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(texts) = &mut self.watched_window else {
            return;
        };
        let mut open = true;
        egui::Window::new("Watched folders")
            .id(egui::Id::new("watched_folders"))
            .open(&mut open)
            .collapsible(false)
            .default_width(640.0)
            .show(ctx, |ui| {
                ui.label(
                    "Projects in these folders that you don't track yet show up in the 📥 \
                     Inbox. Folders set to scan at startup are checked in the background \
                     each time the app starts, and also catch new subfolders that have a \
                     project file but no git repository yet. Keep that to the few folders \
                     you create projects in: a large folder on a slow drive can take minutes.",
                );
                ui.add_space(6.0);
                if self.watched.is_empty() {
                    ui.weak("No folders are watched yet.");
                } else {
                    egui::Grid::new("watched_grid")
                        .num_columns(5)
                        .striped(true)
                        .spacing([10.0, 4.0])
                        .show(ui, |ui| {
                            ui.strong("Folder");
                            ui.strong("Scan at startup");
                            ui.strong("Group prefix").on_hover_text(
                                "The group of the folder itself, put in front of the \
                                     groups found inside it",
                            );
                            ui.strong("Last checked");
                            ui.label("");
                            ui.end_row();
                            for (i, w) in self.watched.iter().enumerate() {
                                ui.label(&w.path);
                                let mut startup = w.scan_at_startup;
                                if ui.checkbox(&mut startup, "").changed() {
                                    actions.push(Action::SetWatched(
                                        w.path.clone(),
                                        startup,
                                        w.group_prefix.clone(),
                                    ));
                                }
                                ui.horizontal(|ui| {
                                    if let Some(text) = texts.get_mut(i) {
                                        suggest_field(
                                            ui,
                                            ("watched_prefix", i),
                                            text,
                                            &self.groups,
                                            SuggestMode::Whole,
                                            "none",
                                            180.0,
                                        );
                                        let typed = normalize_group(text);
                                        if typed != w.group_prefix
                                            && ui.small_button("Save").clicked()
                                        {
                                            actions.push(Action::SetWatched(
                                                w.path.clone(),
                                                w.scan_at_startup,
                                                typed,
                                            ));
                                        }
                                    }
                                });
                                match w.last_scanned {
                                    Some(t) => ui.label(ago(t)),
                                    None => ui.weak("never"),
                                };
                                if ui.small_button("Remove").clicked() {
                                    actions.push(Action::RemoveWatched(w.path.clone()));
                                }
                                ui.end_row();
                            }
                        });
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("➕ Add folder…").clicked() {
                        actions.push(Action::AddWatched);
                    }
                    match &self.inbox_job {
                        Some(job) => {
                            ui.spinner();
                            ui.label(format!(
                                "Checking… {} folders, {} repositories",
                                job.progress.folders.load(Ordering::Relaxed),
                                job.progress.repos.load(Ordering::Relaxed),
                            ));
                            if ui.button("Cancel").clicked() {
                                actions.push(Action::CancelCheck);
                            }
                        }
                        None => {
                            if ui
                                .add_enabled(
                                    !self.watched.is_empty(),
                                    egui::Button::new("Check now"),
                                )
                                .on_hover_text("Check every watched folder for new projects")
                                .clicked()
                            {
                                actions.push(Action::CheckWatched);
                            }
                        }
                    }
                    ui.separator();
                    ui.label(format!("Dismissed: {}", self.dismissed_count));
                    if self.dismissed_count > 0
                        && ui
                            .small_button("Clear")
                            .on_hover_text("Let dismissed projects show up in the inbox again")
                            .clicked()
                    {
                        actions.push(Action::ClearDismissed);
                    }
                });
            });
        if !open {
            actions.push(Action::CloseWatched);
        }
    }
}

/// "Rename…" entry for a right-click menu.
fn rename_item(ui: &mut egui::Ui, target: RenameTarget, actions: &mut Vec<Action>) {
    let label = match &target {
        RenameTarget::Group(_) => "Rename group…".to_string(),
        RenameTarget::Tag(kind, _) => format!("Rename {}…", kind.label().to_lowercase()),
    };
    if ui.button(label).clicked() {
        actions.push(Action::StartRename(target));
        ui.close();
    }
}
