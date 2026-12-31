//! Domain types, input validation, and query descriptions.
//!
//! Nothing here touches the database or the GUI.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Where a project is in its lifecycle. Exactly one per project. What kind of
/// project it is (a tutorial, an experiment) is a label, and what you want
/// out of it is its [`Purpose`].
///
/// Stored in the database as the lowercase string from [`ProjectStatus::as_str`],
/// so new variants can be added later without rewriting existing rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
    /// Not looked at yet (e.g. a freshly imported project).
    Unset,
    Planned,
    Active,
    Paused,
    Complete,
    Archived,
    /// Stopped for good.
    Abandoned,
    /// Looked at, but its state can't be told.
    Unknown,
}

impl ProjectStatus {
    pub const ALL: [ProjectStatus; 8] = [
        ProjectStatus::Unset,
        ProjectStatus::Planned,
        ProjectStatus::Active,
        ProjectStatus::Paused,
        ProjectStatus::Complete,
        ProjectStatus::Archived,
        ProjectStatus::Abandoned,
        ProjectStatus::Unknown,
    ];

    /// Statuses a user actively picks (everything except `Unset`), in the
    /// order of the 1–7 keyboard shortcuts. Keep the first six where they
    /// are: people learn the keys.
    pub const ASSIGNABLE: [ProjectStatus; 7] = [
        ProjectStatus::Planned,
        ProjectStatus::Active,
        ProjectStatus::Paused,
        ProjectStatus::Complete,
        ProjectStatus::Archived,
        ProjectStatus::Abandoned,
        ProjectStatus::Unknown,
    ];

    /// Statuses hidden from the list by default: projects put away rather
    /// than worked on.
    pub const SHELVED: [ProjectStatus; 2] = [ProjectStatus::Archived, ProjectStatus::Abandoned];

    /// Every status in [`ProjectStatus::sort_rank`] order.
    pub fn by_rank() -> [ProjectStatus; 8] {
        let mut all = Self::ALL;
        all.sort_by_key(|s| s.sort_rank());
        all
    }

    pub fn is_shelved(self) -> bool {
        Self::SHELVED.contains(&self)
    }

    /// Stable identifier used for storage.
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectStatus::Unset => "unset",
            ProjectStatus::Planned => "planned",
            ProjectStatus::Active => "active",
            ProjectStatus::Paused => "paused",
            ProjectStatus::Complete => "complete",
            ProjectStatus::Archived => "archived",
            ProjectStatus::Abandoned => "abandoned",
            ProjectStatus::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            ProjectStatus::Unset => "Unset",
            ProjectStatus::Planned => "Planned",
            ProjectStatus::Active => "Active",
            ProjectStatus::Paused => "Paused",
            ProjectStatus::Complete => "Complete",
            ProjectStatus::Archived => "Archived",
            ProjectStatus::Abandoned => "Abandoned",
            ProjectStatus::Unknown => "Unknown",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ProjectStatus::Unset => "Not looked at yet",
            ProjectStatus::Planned => "Intended for future development",
            ProjectStatus::Active => "Currently receiving development",
            ProjectStatus::Paused => "Intentionally on hold; you mean to come back",
            ProjectStatus::Complete => "Meets its intended goals",
            ProjectStatus::Archived => {
                "Put away and kept for reference, neither finished nor given up on purpose"
            }
            ProjectStatus::Abandoned => "Stopped for good; won't be picked up again",
            ProjectStatus::Unknown => "Looked at, but can't tell where it stands",
        }
    }
}

impl fmt::Display for ProjectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// What you want out of a project: worth investing in, or not. Independent
/// of status (a Complete project can be a Showcase piece to polish).
/// Like favorites, changed only by `Database::set_purpose_many`, so edits and
/// imports never touch it.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    #[default]
    Undecided,
    /// A portfolio piece or something to publish or monetize.
    Showcase,
    /// Practice, experiments, small tools, other people's code.
    Workshop,
}

impl Purpose {
    pub const ALL: [Purpose; 3] = [Purpose::Showcase, Purpose::Workshop, Purpose::Undecided];

    pub fn as_str(self) -> &'static str {
        match self {
            Purpose::Undecided => "undecided",
            Purpose::Showcase => "showcase",
            Purpose::Workshop => "workshop",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Purpose::Undecided => "Undecided",
            Purpose::Showcase => "Showcase",
            Purpose::Workshop => "Workshop",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Purpose::Undecided => "Not decided yet",
            Purpose::Showcase => {
                "Worth investing in: a portfolio piece, or something to publish or monetize"
            }
            Purpose::Workshop => {
                "Kept, but not where your effort goes: practice, experiments, small tools, \
                 other people's code"
            }
        }
    }

    /// Keyboard shortcut in the list and the appraisal dialog.
    pub fn key_name(self) -> &'static str {
        match self {
            Purpose::Undecided => "U",
            Purpose::Showcase => "S",
            Purpose::Workshop => "W",
        }
    }
}

/// Whose project it is: your own, or someone else's that you contribute to.
/// Contributing projects get their own section at the bottom of the list but
/// open and run like any other. Like [`Purpose`], changed only by
/// `Database::set_ownership_many`, so edits and imports never touch it
/// (except that importing someone else's repository marks it Contributing).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Ownership {
    #[default]
    Mine,
    Contributing,
}

impl Ownership {
    pub const ALL: [Ownership; 2] = [Ownership::Mine, Ownership::Contributing];

    pub fn as_str(self) -> &'static str {
        match self {
            Ownership::Mine => "mine",
            Ownership::Contributing => "contributing",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Ownership::Mine => "Mine",
            Ownership::Contributing => "Contributing",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Ownership::Mine => "Your own projects",
            Ownership::Contributing => {
                "Someone else's project that you contribute to (or a fork you work in)"
            }
        }
    }

    /// The other one, for toggle buttons.
    pub fn toggled(self) -> Self {
        match self {
            Ownership::Mine => Ownership::Contributing,
            Ownership::Contributing => Ownership::Mine,
        }
    }
}

/// The kinds of tag a project can carry. "Rust" is a technology; "systems
/// programming" is a skill; a label is any user-defined collection such as
/// "game jam" or "maybe duplicate". Unlike its single folder `group`, a
/// project can have any number of labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagKind {
    Technology,
    Skill,
    Label,
}

impl TagKind {
    pub const ALL: [TagKind; 3] = [TagKind::Technology, TagKind::Skill, TagKind::Label];

    pub fn as_str(self) -> &'static str {
        match self {
            TagKind::Technology => "technology",
            TagKind::Skill => "skill",
            TagKind::Label => "label",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            TagKind::Technology => "Technology",
            TagKind::Skill => "Skill",
            TagKind::Label => "Label",
        }
    }
}

/// Label given to the projects folded into another by a duplicate merge.
pub const DUPLICATE_LABEL: &str = "duplicate";

/// A saved project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub repo_url: Option<String>,
    pub local_dir: Option<String>,
    /// Folder-style grouping such as `Rust/Tinkering Projects` ('/'-separated).
    pub group: Option<String>,
    pub status: ProjectStatus,
    pub technologies: Vec<String>,
    pub skills: Vec<String>,
    /// User-defined collections; see [`TagKind::Label`].
    pub labels: Vec<String>,
    pub next_action: Option<String>,
    /// Shell command that runs the project, executed in `local_dir`.
    pub run_command: Option<String>,
    /// What "Open in editor" uses: a known editor's key (`launch::Editor`) or a
    /// custom command line. `None` picks one from the project (see
    /// `launch::effective_editor`).
    pub editor: Option<String>,
    /// A program the user runs regularly. Independent of `status`, and changed only
    /// by `Database::set_favorite`, so edits and imports never touch it.
    pub favorite: bool,
    /// Showcase or Workshop; see [`Purpose`]. Like `favorite`, not part of
    /// [`ProjectData`].
    pub purpose: Purpose,
    /// Yours, or someone else's you contribute to; see [`Ownership`]. Not part
    /// of [`ProjectData`].
    pub ownership: Ownership,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Validated, user-editable project fields. Used to create and update projects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectData {
    pub name: String,
    pub description: String,
    pub repo_url: Option<String>,
    pub local_dir: Option<String>,
    /// See [`Project::group`]. Always normalized with [`normalize_group`].
    pub group: Option<String>,
    pub status: ProjectStatus,
    pub technologies: Vec<String>,
    pub skills: Vec<String>,
    /// User-defined collections; see [`TagKind::Label`].
    pub labels: Vec<String>,
    pub next_action: Option<String>,
    pub run_command: Option<String>,
    /// See [`Project::editor`].
    pub editor: Option<String>,
}

impl ProjectData {
    /// Convenience constructor with only a name; everything else empty / Planned.
    pub fn named(name: &str) -> Self {
        ProjectData {
            name: name.to_string(),
            description: String::new(),
            repo_url: None,
            local_dir: None,
            group: None,
            status: ProjectStatus::Planned,
            technologies: Vec::new(),
            skills: Vec::new(),
            labels: Vec::new(),
            next_action: None,
            run_command: None,
            editor: None,
        }
    }
}

impl From<&Project> for ProjectData {
    fn from(p: &Project) -> Self {
        ProjectData {
            name: p.name.clone(),
            description: p.description.clone(),
            repo_url: p.repo_url.clone(),
            local_dir: p.local_dir.clone(),
            group: p.group.clone(),
            status: p.status,
            technologies: p.technologies.clone(),
            skills: p.skills.clone(),
            labels: p.labels.clone(),
            next_action: p.next_action.clone(),
            run_command: p.run_command.clone(),
            editor: p.editor.clone(),
        }
    }
}

pub const MAX_NAME_LEN: usize = 200;
pub const MAX_TAG_LEN: usize = 60;

/// Raw text as typed into the edit form. Convert with [`ProjectForm::validate`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectForm {
    pub name: String,
    pub description: String,
    pub repo_url: String,
    pub local_dir: String,
    /// Folder path; '/' or '\' separated.
    pub group: String,
    pub status: Option<ProjectStatus>,
    /// Comma-separated.
    pub technologies: String,
    /// Comma-separated.
    pub skills: String,
    /// Comma-separated.
    pub labels: String,
    pub next_action: String,
    pub run_command: String,
    /// Empty (automatic), a known editor's key, or a custom command line.
    pub editor: String,
}

impl ProjectForm {
    pub fn from_project(p: &Project) -> Self {
        ProjectForm {
            name: p.name.clone(),
            description: p.description.clone(),
            repo_url: p.repo_url.clone().unwrap_or_default(),
            local_dir: p.local_dir.clone().unwrap_or_default(),
            group: p.group.clone().unwrap_or_default(),
            status: Some(p.status),
            technologies: p.technologies.join(", "),
            skills: p.skills.join(", "),
            labels: p.labels.join(", "),
            next_action: p.next_action.clone().unwrap_or_default(),
            run_command: p.run_command.clone().unwrap_or_default(),
            editor: p.editor.clone().unwrap_or_default(),
        }
    }

    /// Validate and normalize the form. Returns every problem found, not just the first.
    pub fn validate(&self) -> Result<ProjectData, Vec<String>> {
        let mut errors = Vec::new();

        let name = self.name.trim().to_string();
        if name.is_empty() {
            errors.push("Name is required.".to_string());
        } else if name.chars().count() > MAX_NAME_LEN {
            errors.push(format!("Name must be at most {MAX_NAME_LEN} characters."));
        }

        let repo_url = match validate_repo_url(&self.repo_url) {
            Ok(url) => url,
            Err(e) => {
                errors.push(e);
                None
            }
        };

        let group = normalize_group(&self.group);
        if group
            .as_ref()
            .is_some_and(|g| g.chars().count() > MAX_NAME_LEN)
        {
            errors.push(format!("Group must be at most {MAX_NAME_LEN} characters."));
        }

        let technologies = match parse_tags(&self.technologies) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("Technologies: {e}"));
                Vec::new()
            }
        };
        let skills = match parse_tags(&self.skills) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("Skills: {e}"));
                Vec::new()
            }
        };
        let labels = match parse_tags(&self.labels) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("Labels: {e}"));
                Vec::new()
            }
        };

        if !errors.is_empty() {
            return Err(errors);
        }

        Ok(ProjectData {
            name,
            description: self.description.trim().to_string(),
            repo_url,
            local_dir: non_empty(&self.local_dir),
            group,
            status: self.status.unwrap_or(ProjectStatus::Planned),
            technologies,
            skills,
            labels,
            next_action: non_empty(&self.next_action),
            run_command: non_empty(&self.run_command),
            editor: non_empty(&self.editor),
        })
    }
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// Normalize a group path: accept '/' or '\' separators, collapse whitespace in
/// each segment, drop empty segments, and join with '/'. Empty means "no group".
pub fn normalize_group(input: &str) -> Option<String> {
    let parts: Vec<String> = input
        .split(['/', '\\'])
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Every group in `groups` plus all of their ancestors, sorted and
/// de-duplicated case-insensitively. `["A/B/C"]` gives `["A", "A/B", "A/B/C"]`.
pub fn groups_with_ancestors(groups: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for g in groups {
        let parts: Vec<&str> = g.split('/').collect();
        for i in 1..=parts.len() {
            let prefix = parts[..i].join("/");
            if !out
                .iter()
                .any(|o| o.to_lowercase() == prefix.to_lowercase())
            {
                out.push(prefix);
            }
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    out
}

/// What a text field with suggestions holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestMode {
    /// One value, such as a group path. A suggestion replaces the text.
    Whole,
    /// A comma-separated tag list. Suggestions complete the last entry.
    List,
}

/// Existing values that match what's being typed: case-insensitive
/// substring matches, those starting with the typed text first, otherwise in
/// `options` order. With nothing typed, every option. Leaves out an exact
/// match (nothing to complete) and, in a list, tags already in it.
pub fn suggestions(text: &str, options: &[String], mode: SuggestMode) -> Vec<String> {
    let (query, taken) = match mode {
        SuggestMode::Whole => (text.trim(), Vec::new()),
        SuggestMode::List => {
            let (done, last) = text.rsplit_once(',').unwrap_or(("", text));
            let taken: Vec<String> = parse_tags(done)
                .unwrap_or_default()
                .iter()
                .map(|t| t.to_lowercase())
                .collect();
            (last.trim(), taken)
        }
    };
    let query = query.to_lowercase();
    let mut starts = Vec::new();
    let mut contains = Vec::new();
    for option in options {
        let lower = option.to_lowercase();
        if lower == query || taken.contains(&lower) {
            continue;
        }
        if lower.starts_with(&query) {
            starts.push(option.clone());
        } else if lower.contains(&query) {
            contains.push(option.clone());
        }
    }
    starts.extend(contains);
    starts
}

/// `text` with `choice` accepted. In a list, the entry being typed is
/// replaced and ", " is appended, ready for the next one.
pub fn apply_suggestion(text: &str, choice: &str, mode: SuggestMode) -> String {
    match mode {
        SuggestMode::Whole => choice.to_string(),
        SuggestMode::List => match text.rsplit_once(',') {
            Some((done, _)) => format!("{}, {choice}, ", done.trim_end()),
            None => format!("{choice}, "),
        },
    }
}

/// Empty input means "no URL". Otherwise require an http(s) URL with a host
/// and no whitespace. Deliberately loose: this is a reference link, not something we fetch.
pub fn validate_repo_url(input: &str) -> Result<Option<String>, String> {
    let url = input.trim();
    if url.is_empty() {
        return Ok(None);
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| "Repository URL must start with http:// or https://".to_string())?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err("Repository URL is missing a host name.".to_string());
    }
    if url.chars().any(char::is_whitespace) {
        return Err("Repository URL must not contain spaces.".to_string());
    }
    Ok(Some(url.to_string()))
}

/// Split comma-separated tags, trim and collapse whitespace, and drop
/// case-insensitive duplicates (keeping the first spelling).
pub fn parse_tags(input: &str) -> Result<Vec<String>, String> {
    let mut tags: Vec<String> = Vec::new();
    for raw in input.split(',') {
        let tag = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if tag.is_empty() {
            continue;
        }
        if tag.chars().count() > MAX_TAG_LEN {
            return Err(format!(
                "\"{tag}\" is longer than {MAX_TAG_LEN} characters."
            ));
        }
        let lower = tag.to_lowercase();
        if !tags.iter().any(|t| t.to_lowercase() == lower) {
            tags.push(tag);
        }
    }
    Ok(tags)
}

/// How to order the project list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortOrder {
    /// By [`ProjectStatus::sort_rank`] (Active, Planned, Paused, Unset, ...);
    /// most recently modified first within each status.
    #[default]
    Status,
    LastModified,
    Name,
    /// Alphabetically by the project's first technology (projects without one
    /// last), then by status.
    Technology,
}

impl SortOrder {
    pub const ALL: [SortOrder; 4] = [
        SortOrder::Status,
        SortOrder::LastModified,
        SortOrder::Name,
        SortOrder::Technology,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortOrder::Status => "Status (active first)",
            SortOrder::LastModified => "Last modified",
            SortOrder::Name => "Name",
            SortOrder::Technology => "Technology",
        }
    }
}

impl ProjectStatus {
    /// Position when sorting by status: what you're working on comes first,
    /// then what's undecided or done, then what's been put away.
    pub fn sort_rank(self) -> u8 {
        match self {
            ProjectStatus::Active => 0,
            ProjectStatus::Planned => 1,
            ProjectStatus::Paused => 2,
            ProjectStatus::Unset => 3,
            ProjectStatus::Unknown => 4,
            ProjectStatus::Complete => 5,
            ProjectStatus::Abandoned => 6,
            ProjectStatus::Archived => 7,
        }
    }
}

/// Search, filter and sort options for listing projects.
/// The default hides shelved projects ([`ProjectStatus::SHELVED`]) and lists
/// the rest active-first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectQuery {
    /// Case-insensitive substring match on name or description. Empty = no filter.
    pub text: String,
    /// Statuses left out of the list.
    pub hidden_statuses: Vec<ProjectStatus>,
    /// Only projects tagged with this technology (case-insensitive).
    pub technology: Option<String>,
    /// Only projects tagged with this skill (case-insensitive).
    pub skill: Option<String>,
    /// Only projects with this label (case-insensitive).
    pub label: Option<String>,
    /// Only projects in this group or a group nested inside it (case-insensitive).
    pub group: Option<String>,
    pub favorites_only: bool,
    /// Purposes left out of the list.
    pub hidden_purposes: Vec<Purpose>,
    /// Ownerships left out of the list (e.g. only Contributing).
    pub hidden_ownerships: Vec<Ownership>,
    pub sort: SortOrder,
}

impl Default for ProjectQuery {
    fn default() -> Self {
        ProjectQuery {
            text: String::new(),
            hidden_statuses: ProjectStatus::SHELVED.to_vec(),
            technology: None,
            skill: None,
            label: None,
            group: None,
            favorites_only: false,
            hidden_purposes: Vec::new(),
            hidden_ownerships: Vec::new(),
            sort: SortOrder::default(),
        }
    }
}

impl ProjectQuery {
    /// Every project, whatever its status.
    pub fn all() -> Self {
        ProjectQuery {
            hidden_statuses: Vec::new(),
            ..Default::default()
        }
    }

    /// Only projects with `status`.
    pub fn only(status: ProjectStatus) -> Self {
        ProjectQuery {
            hidden_statuses: ProjectStatus::ALL
                .into_iter()
                .filter(|s| *s != status)
                .collect(),
            ..Default::default()
        }
    }

    pub fn shows(&self, status: ProjectStatus) -> bool {
        !self.hidden_statuses.contains(&status)
    }

    /// Show or hide one status.
    pub fn set_shown(&mut self, status: ProjectStatus, shown: bool) {
        self.hidden_statuses.retain(|s| *s != status);
        if !shown {
            self.hidden_statuses.push(status);
            self.hidden_statuses.sort();
        }
    }

    pub fn shows_purpose(&self, purpose: Purpose) -> bool {
        !self.hidden_purposes.contains(&purpose)
    }

    /// Show or hide one purpose.
    pub fn set_purpose_shown(&mut self, purpose: Purpose, shown: bool) {
        self.hidden_purposes.retain(|p| *p != purpose);
        if !shown {
            self.hidden_purposes.push(purpose);
            self.hidden_purposes.sort();
        }
    }

    pub fn shows_ownership(&self, ownership: Ownership) -> bool {
        !self.hidden_ownerships.contains(&ownership)
    }

    /// Show or hide one ownership.
    pub fn set_ownership_shown(&mut self, ownership: Ownership, shown: bool) {
        self.hidden_ownerships.retain(|o| *o != ownership);
        if !shown {
            self.hidden_ownerships.push(ownership);
            self.hidden_ownerships.sort();
        }
    }

    pub fn tag_filter_mut(&mut self, kind: TagKind) -> &mut Option<String> {
        match kind {
            TagKind::Technology => &mut self.technology,
            TagKind::Skill => &mut self.skill,
            TagKind::Label => &mut self.label,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_round_trips_through_storage_string() {
        for status in ProjectStatus::ALL {
            assert_eq!(ProjectStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(ProjectStatus::parse("bogus"), None);
        assert!(!ProjectStatus::ASSIGNABLE.contains(&ProjectStatus::Unset));
        let mut ranks: Vec<u8> = ProjectStatus::ALL.iter().map(|s| s.sort_rank()).collect();
        ranks.sort();
        ranks.dedup();
        assert_eq!(
            ranks.len(),
            ProjectStatus::ALL.len(),
            "ranks must be distinct"
        );
        assert_eq!(ProjectStatus::Active.sort_rank(), 0);
        assert_eq!(ProjectStatus::by_rank()[0], ProjectStatus::Active);
        assert!(ProjectStatus::SHELVED.iter().all(|s| s.is_shelved()));
        assert!(!ProjectStatus::Unset.is_shelved());
        // The first six shortcut keys must not move.
        assert_eq!(
            ProjectStatus::ASSIGNABLE[..6],
            [
                ProjectStatus::Planned,
                ProjectStatus::Active,
                ProjectStatus::Paused,
                ProjectStatus::Complete,
                ProjectStatus::Archived,
                ProjectStatus::Abandoned
            ]
        );
        for purpose in Purpose::ALL {
            assert_eq!(Purpose::parse(purpose.as_str()), Some(purpose));
        }
        assert_eq!(Purpose::default(), Purpose::Undecided);
        for kind in TagKind::ALL {
            assert_eq!(TagKind::parse(kind.as_str()), Some(kind));
        }
    }

    #[test]
    fn suggestions_complete_values_and_lists() {
        let opts: Vec<String> = ["egui", "Godot", "Rust", "rust-analyzer", "Trusty"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let whole = |t: &str| suggestions(t, &opts, SuggestMode::Whole);
        assert_eq!(whole("").len(), 5);
        // Prefix matches first, then other substring matches.
        assert_eq!(whole("RU"), vec!["Rust", "rust-analyzer", "Trusty"]);
        // An exact match has nothing left to complete.
        assert_eq!(whole("rust"), vec!["rust-analyzer", "Trusty"]);
        assert!(whole("zig").is_empty());

        let list = |t: &str| suggestions(t, &opts, SuggestMode::List);
        assert_eq!(list("Godot, ru"), vec!["Rust", "rust-analyzer", "Trusty"]);
        // Tags already in the list aren't offered again.
        assert_eq!(
            list("rust, egui, "),
            vec!["Godot", "rust-analyzer", "Trusty"]
        );

        assert_eq!(
            apply_suggestion("x", "Rust/Games", SuggestMode::Whole),
            "Rust/Games"
        );
        assert_eq!(apply_suggestion("eg", "egui", SuggestMode::List), "egui, ");
        assert_eq!(
            apply_suggestion("Rust ,  go", "Godot", SuggestMode::List),
            "Rust, Godot, "
        );
        // The result parses back cleanly.
        assert_eq!(parse_tags("Rust, Godot, ").unwrap(), vec!["Rust", "Godot"]);
    }

    #[test]
    fn query_status_visibility() {
        let q = ProjectQuery::default();
        assert!(q.shows(ProjectStatus::Active) && q.shows(ProjectStatus::Unset));
        assert!(!q.shows(ProjectStatus::Abandoned) && !q.shows(ProjectStatus::Archived));
        assert!(q.shows(ProjectStatus::Unknown));
        assert!(Purpose::ALL.iter().all(|p| q.shows_purpose(*p)));

        let only = ProjectQuery::only(ProjectStatus::Paused);
        assert_eq!(
            ProjectStatus::ALL
                .iter()
                .filter(|s| only.shows(**s))
                .count(),
            1
        );
        assert!(only.shows(ProjectStatus::Paused));

        let mut q = ProjectQuery::all();
        q.set_shown(ProjectStatus::Active, false);
        q.set_shown(ProjectStatus::Active, false);
        assert_eq!(q.hidden_statuses, vec![ProjectStatus::Active]);
        q.set_shown(ProjectStatus::Active, true);
        assert!(q.hidden_statuses.is_empty());
    }

    #[test]
    fn parse_tags_trims_dedupes_and_skips_empties() {
        let tags = parse_tags(" Rust ,egui,, rust,  systems   programming ,").unwrap();
        assert_eq!(tags, vec!["Rust", "egui", "systems programming"]);
        assert!(parse_tags("").unwrap().is_empty());
        assert!(parse_tags(&"x".repeat(MAX_TAG_LEN + 1)).is_err());
    }

    #[test]
    fn group_normalization_and_ancestors() {
        assert_eq!(normalize_group(""), None);
        assert_eq!(normalize_group(" / \\ "), None);
        assert_eq!(normalize_group("a\\b/ c  d "), Some("a/b/c d".into()));
        assert_eq!(
            groups_with_ancestors(&["Rust/Tinkering".into(), "rust/Games".into(), "Godot".into()]),
            vec!["Godot", "Rust", "rust/Games", "Rust/Tinkering"]
        );
    }

    #[test]
    fn repo_url_validation() {
        assert_eq!(validate_repo_url("  ").unwrap(), None);
        assert_eq!(
            validate_repo_url(" https://github.com/me/repo ").unwrap(),
            Some("https://github.com/me/repo".to_string())
        );
        assert!(validate_repo_url("github.com/me/repo").is_err());
        assert!(validate_repo_url("https://").is_err());
        assert!(validate_repo_url("https://github.com/me/my repo").is_err());
    }

    #[test]
    fn form_validation_reports_all_errors() {
        let form = ProjectForm {
            name: "   ".into(),
            repo_url: "ftp://example.com".into(),
            ..Default::default()
        };
        let errors = form.validate().unwrap_err();
        assert_eq!(errors.len(), 2, "{errors:?}");
    }

    #[test]
    fn form_validation_normalizes_fields() {
        let form = ProjectForm {
            name: "  Tracker  ".into(),
            description: " desc ".into(),
            repo_url: "".into(),
            local_dir: "  ".into(),
            group: " Rust \\ Tinkering  Projects/ ".into(),
            status: Some(ProjectStatus::Active),
            technologies: "Rust, SQLite".into(),
            skills: "GUI design".into(),
            labels: "tools, daily".into(),
            next_action: "".into(),
            run_command: "  cargo run  ".into(),
            editor: "  idea64  ".into(),
        };
        let data = form.validate().unwrap();
        assert_eq!(data.name, "Tracker");
        assert_eq!(data.description, "desc");
        assert_eq!(data.repo_url, None);
        assert_eq!(data.local_dir, None);
        assert_eq!(data.group.as_deref(), Some("Rust/Tinkering Projects"));
        assert_eq!(data.next_action, None);
        assert_eq!(data.run_command.as_deref(), Some("cargo run"));
        assert_eq!(data.editor.as_deref(), Some("idea64"));
        assert_eq!(data.status, ProjectStatus::Active);
        assert_eq!(data.technologies, vec!["Rust", "SQLite"]);
        assert_eq!(data.skills, vec!["GUI design"]);
        assert_eq!(data.labels, vec!["tools", "daily"]);
    }

    #[test]
    fn form_round_trips_from_project() {
        let now = Utc::now();
        let project = Project {
            id: 1,
            name: "P".into(),
            description: "D".into(),
            repo_url: Some("https://example.com/r".into()),
            local_dir: Some("C:\\code\\p".into()),
            group: Some("Games/Prototypes".into()),
            status: ProjectStatus::Paused,
            technologies: vec!["Rust".into(), "egui".into()],
            skills: vec!["Testing".into()],
            labels: vec!["Jam".into()],
            next_action: Some("Write docs".into()),
            run_command: Some("cargo run --release".into()),
            editor: Some("android-studio".into()),
            favorite: false,
            purpose: Purpose::Undecided,
            ownership: Default::default(),
            created_at: now,
            updated_at: now,
        };
        let data = ProjectForm::from_project(&project).validate().unwrap();
        assert_eq!(data, ProjectData::from(&project));
    }
}
