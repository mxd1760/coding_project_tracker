//! Domain types, input validation, and query descriptions.
//!
//! Nothing here touches the database or the GUI.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Where a project is in its lifecycle.
///
/// Stored in the database as the lowercase string from [`ProjectStatus::as_str`],
/// so new variants can be added later without rewriting existing rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
    /// No status chosen yet (e.g. a freshly imported project).
    Unset,
    Planned,
    Active,
    Paused,
    Complete,
    Archived,
}

impl ProjectStatus {
    pub const ALL: [ProjectStatus; 6] = [
        ProjectStatus::Unset,
        ProjectStatus::Planned,
        ProjectStatus::Active,
        ProjectStatus::Paused,
        ProjectStatus::Complete,
        ProjectStatus::Archived,
    ];

    /// Statuses a user actively picks (everything except `Unset`).
    pub const ASSIGNABLE: [ProjectStatus; 5] = [
        ProjectStatus::Planned,
        ProjectStatus::Active,
        ProjectStatus::Paused,
        ProjectStatus::Complete,
        ProjectStatus::Archived,
    ];

    /// Stable identifier used for storage.
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectStatus::Unset => "unset",
            ProjectStatus::Planned => "planned",
            ProjectStatus::Active => "active",
            ProjectStatus::Paused => "paused",
            ProjectStatus::Complete => "complete",
            ProjectStatus::Archived => "archived",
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
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ProjectStatus::Unset => "No status chosen yet",
            ProjectStatus::Planned => "Intended for future development",
            ProjectStatus::Active => "Currently receiving development",
            ProjectStatus::Paused => "Intentionally on hold",
            ProjectStatus::Complete => "Meets its intended goals",
            ProjectStatus::Archived => "No longer actively maintained",
        }
    }
}

impl fmt::Display for ProjectStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The two kinds of tag a project can carry. "Rust" is a technology;
/// "systems programming" is a skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagKind {
    Technology,
    Skill,
}

impl TagKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TagKind::Technology => "technology",
            TagKind::Skill => "skill",
        }
    }
}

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
    pub next_action: Option<String>,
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
    pub next_action: Option<String>,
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
            next_action: None,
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
            next_action: p.next_action.clone(),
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
    pub next_action: String,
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
            next_action: p.next_action.clone().unwrap_or_default(),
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
        if group.as_ref().is_some_and(|g| g.chars().count() > MAX_NAME_LEN) {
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
            next_action: non_empty(&self.next_action),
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
            if !out.iter().any(|o| o.to_lowercase() == prefix.to_lowercase()) {
                out.push(prefix);
            }
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    out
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    LastModified,
    Name,
}

impl SortOrder {
    pub fn label(self) -> &'static str {
        match self {
            SortOrder::LastModified => "Last modified",
            SortOrder::Name => "Name",
        }
    }
}

/// Search, filter and sort options for listing projects.
/// The default lists every non-archived project, most recently modified first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectQuery {
    /// Case-insensitive substring match on name or description. Empty = no filter.
    pub text: String,
    /// Only this status. When set, `include_archived` is ignored.
    pub status: Option<ProjectStatus>,
    /// When no status is selected, whether archived projects are listed.
    pub include_archived: bool,
    /// Only projects tagged with this technology (case-insensitive).
    pub technology: Option<String>,
    /// Only projects tagged with this skill (case-insensitive).
    pub skill: Option<String>,
    /// Only projects in this group or a group nested inside it (case-insensitive).
    pub group: Option<String>,
    pub sort: SortOrder,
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
            groups_with_ancestors(&[
                "Rust/Tinkering".into(),
                "rust/Games".into(),
                "Godot".into()
            ]),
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
            next_action: "".into(),
        };
        let data = form.validate().unwrap();
        assert_eq!(data.name, "Tracker");
        assert_eq!(data.description, "desc");
        assert_eq!(data.repo_url, None);
        assert_eq!(data.local_dir, None);
        assert_eq!(data.group.as_deref(), Some("Rust/Tinkering Projects"));
        assert_eq!(data.next_action, None);
        assert_eq!(data.status, ProjectStatus::Active);
        assert_eq!(data.technologies, vec!["Rust", "SQLite"]);
        assert_eq!(data.skills, vec!["GUI design"]);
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
            next_action: Some("Write docs".into()),
            created_at: now,
            updated_at: now,
        };
        let data = ProjectForm::from_project(&project).validate().unwrap();
        assert_eq!(data, ProjectData::from(&project));
    }
}
