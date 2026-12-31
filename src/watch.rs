//! Watched folders and the new-projects inbox: checking the folders the user
//! works in for projects that aren't tracked yet.
//!
//! Nothing here touches the database or the GUI. The folders and dismissals
//! are stored by [`crate::db`]; the scanning itself is [`crate::scan`].

use crate::import::{Candidate, dir_key, find_match};
use crate::model::{Project, normalize_group};
use crate::scan::{self, Progress};
use chrono::{DateTime, Utc};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::Ordering;

/// A folder checked for new projects.
#[derive(Debug, Clone, PartialEq)]
pub struct WatchedFolder {
    pub path: String,
    /// Checked in the background each time the app starts.
    pub scan_at_startup: bool,
    /// The group of the folder itself, put in front of the groups found
    /// inside it (so watching "Rust/Tinkering" still gives full group paths).
    pub group_prefix: Option<String>,
    pub last_scanned: Option<DateTime<Utc>>,
}

/// What checking the watched folders found: the new candidates, plus an
/// optional note for the user (e.g. why ownership couldn't be checked).
pub type InboxResult = Result<(Vec<Candidate>, Option<String>), String>;

/// A default group prefix for a newly watched `path`: its place inside
/// another watched folder (that folder's prefix, then the folders between).
pub fn default_prefix(path: &str, watched: &[WatchedFolder]) -> Option<String> {
    let key = dir_key(path);
    watched
        .iter()
        .filter(|w| {
            let outer = dir_key(&w.path);
            key != outer && key.starts_with(&format!("{outer}/"))
        })
        // The closest (longest) containing folder.
        .max_by_key(|w| w.path.len())
        .and_then(|w| {
            let rel = Path::new(path).strip_prefix(&w.path).ok()?;
            let rel = rel.to_string_lossy();
            let joined = match &w.group_prefix {
                Some(p) => format!("{p}/{rel}"),
                None => rel.into_owned(),
            };
            normalize_group(&joined)
        })
}

/// Put `prefix` in front of the candidate's group.
pub fn apply_prefix(c: &mut Candidate, prefix: Option<&str>) {
    let Some(prefix) = prefix.and_then(normalize_group) else {
        return;
    };
    c.group = match &c.group {
        Some(g) => normalize_group(&format!("{prefix}/{g}")),
        None => Some(prefix),
    };
}

/// The candidates that belong in the inbox: not tracked yet (by folder or
/// repository), not dismissed, not a folder that contains a tracked project
/// (a group folder or a monorepo), and each folder only once.
pub fn new_candidates(
    found: Vec<Candidate>,
    existing: &[Project],
    dismissed: &HashSet<String>,
) -> Vec<Candidate> {
    let tracked_dirs: Vec<String> = existing
        .iter()
        .filter_map(|p| p.local_dir.as_deref().map(dir_key))
        .collect();
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter(|c| {
            let Some(key) = c.local_dir.as_deref().map(dir_key) else {
                return false;
            };
            find_match(c, existing).is_none()
                && !dismissed.contains(&key)
                && !tracked_dirs
                    .iter()
                    .any(|t| t.starts_with(&format!("{key}/")))
                && seen.insert(key)
        })
        .collect()
}

/// Check `folders` for projects that aren't tracked yet: git repositories
/// anywhere inside, plus (for Scan-at-startup folders) direct subfolders that
/// look like projects without git. Runs `gh` only if something new has a
/// GitHub remote. Meant for a background thread.
pub fn run(
    folders: &[WatchedFolder],
    existing: &[Project],
    dismissed: &HashSet<String>,
    progress: &Progress,
) -> InboxResult {
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for f in folders {
        let root = Path::new(&f.path);
        if !root.is_dir() {
            missing.push(f.path.clone());
            continue;
        }
        let mut here: Vec<Candidate> = scan::find_git_repos(root, progress)
            .iter()
            .map(|repo| scan::describe_repo(root, repo))
            .collect();
        if progress.cancel.load(Ordering::Relaxed) {
            return Err("Check cancelled.".to_string());
        }
        if f.scan_at_startup {
            here.extend(
                scan::find_marker_projects(root)
                    .iter()
                    .map(|dir| scan::describe_repo(root, dir)),
            );
        }
        for c in &mut here {
            apply_prefix(c, f.group_prefix.as_deref());
        }
        found.extend(here);
    }
    let mut new = new_candidates(found, existing, dismissed);
    new.sort_by_key(|c| c.name.to_lowercase());
    let mut notes = Vec::new();
    if !missing.is_empty() {
        notes.push(format!(
            "Watched folder(s) not found, skipped: {}",
            missing.join(", ")
        ));
    }
    notes.extend(crate::github::flag_ownership(&mut new));
    Ok((new, (!notes.is_empty()).then(|| notes.join(" "))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProjectStatus;

    fn project(dir: Option<&str>, repo: Option<&str>) -> Project {
        let now = Utc::now();
        Project {
            id: 1,
            name: "p".into(),
            description: String::new(),
            repo_url: repo.map(Into::into),
            local_dir: dir.map(Into::into),
            group: None,
            status: ProjectStatus::Active,
            technologies: vec![],
            skills: vec![],
            labels: vec![],
            next_action: None,
            run_command: None,
            editor: None,
            favorite: false,
            purpose: Default::default(),
            ownership: Default::default(),
            created_at: now,
            updated_at: now,
        }
    }

    fn at(dir: &str) -> Candidate {
        let mut c = Candidate::named(dir.rsplit('/').next().unwrap());
        c.local_dir = Some(dir.into());
        c
    }

    fn watched(path: &str, prefix: Option<&str>) -> WatchedFolder {
        WatchedFolder {
            path: path.into(),
            scan_at_startup: false,
            group_prefix: prefix.map(Into::into),
            last_scanned: None,
        }
    }

    #[test]
    fn only_untracked_undismissed_projects_are_new() {
        let existing = vec![
            project(Some("C:/code/tracked"), None),
            project(Some("C:/code/group/inner"), None),
            project(None, Some("https://github.com/me/cloned")),
        ];
        let mut clone = at("C:/code/elsewhere/cloned");
        clone.repo_url = Some("git@github.com:me/cloned.git".into());
        let found = vec![
            at("C:/code/tracked/"),  // tracked (trailing slash)
            at("C:/code/group"),     // contains a tracked project
            clone,                   // same repository as a tracked one
            at("C:/code/gone"),      // dismissed
            at("C:/code/fresh"),     // new
            at("C:\\code\\fresh"),   // same folder again
            at("C:/code/group-two"), // new: a prefix of "group", not inside it
            Candidate::named("no folder"),
        ];
        let dismissed: HashSet<String> = [dir_key("C:/code/gone")].into();
        let new: Vec<String> = new_candidates(found, &existing, &dismissed)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(new, vec!["fresh", "group-two"]);
    }

    #[test]
    fn prefix_goes_in_front_of_the_group() {
        let mut c = at("x");
        apply_prefix(&mut c, Some("Rust/Tinkering"));
        assert_eq!(c.group.as_deref(), Some("Rust/Tinkering"));
        c.group = Some("Games".into());
        apply_prefix(&mut c, Some("Rust/"));
        assert_eq!(c.group.as_deref(), Some("Rust/Games"));
        apply_prefix(&mut c, None);
        assert_eq!(c.group.as_deref(), Some("Rust/Games"));
    }

    #[test]
    fn default_prefix_comes_from_the_closest_containing_folder() {
        let sep = std::path::MAIN_SEPARATOR;
        let root = format!("{sep}code");
        let rust = format!("{root}{sep}Rust");
        let inner = format!("{rust}{sep}Tinkering Projects");
        let list = vec![watched(&root, None), watched(&rust, Some("Langs/Rust"))];
        assert_eq!(
            default_prefix(&inner, &list).as_deref(),
            Some("Langs/Rust/Tinkering Projects")
        );
        assert_eq!(default_prefix(&rust, &list[..1]).as_deref(), Some("Rust"));
        assert_eq!(default_prefix(&root, &list), None);
        assert_eq!(default_prefix(&format!("{root}x"), &list), None);
    }
}
