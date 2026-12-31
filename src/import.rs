//! Turning discovered repositories (from a folder scan or GitHub) into
//! projects: matching them against what is already tracked and deciding
//! what would change.
//!
//! Nothing here touches the database or the GUI; see [`crate::scan`] and
//! [`crate::github`] for where candidates come from.

use crate::model::{Project, ProjectData, ProjectStatus};
use chrono::{DateTime, Utc};

/// A repository found by an import source, not yet saved.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub name: String,
    pub description: String,
    pub local_dir: Option<String>,
    pub repo_url: Option<String>,
    pub group: Option<String>,
    pub technologies: Vec<String>,
    /// Most recent known activity: last local git activity or last GitHub push.
    pub last_activity: Option<DateTime<Utc>>,
    /// GitHub only: the repository is archived on GitHub.
    pub archived_upstream: bool,
    /// GitHub only: the repository is a fork.
    pub is_fork: bool,
    /// The repository's GitHub owner is someone other than the signed-in
    /// user (e.g. a local clone of another person's project).
    pub foreign: bool,
}

impl Candidate {
    pub fn named(name: impl Into<String>) -> Self {
        Candidate {
            name: name.into(),
            description: String::new(),
            local_dir: None,
            repo_url: None,
            group: None,
            technologies: Vec::new(),
            last_activity: None,
            archived_upstream: false,
            is_fork: false,
            foreign: false,
        }
    }

    /// A fork or a copy of someone else's repository, rather than the user's own work.
    pub fn is_others(&self) -> bool {
        self.is_fork || self.foreign
    }

    /// The GitHub account that owns the repository, if it is on github.com.
    pub fn github_owner(&self) -> Option<String> {
        let path = repo_path(self.repo_url.as_deref()?)?;
        let mut parts = path.split('/');
        (parts.next()? == "github.com").then(|| parts.next().map(str::to_string))?
    }

    /// Data for a brand-new project. Status is left `Unset` so the user can
    /// choose it afterwards.
    pub fn to_new_project(&self) -> ProjectData {
        ProjectData {
            name: self.name.clone(),
            description: self.description.clone(),
            repo_url: self.repo_url.clone(),
            local_dir: self.local_dir.clone(),
            group: self.group.clone(),
            status: ProjectStatus::Unset,
            technologies: self.technologies.clone(),
            skills: Vec::new(),
            labels: Vec::new(),
            next_action: None,
            run_command: None,
            editor: None,
        }
    }
}

/// Copy what GitHub knows (fork, archived, description) onto local
/// candidates whose remote is one of `github_repos`. A local scan alone can't
/// tell that a clone of your own repository is actually a fork.
pub fn apply_github_info(local: &mut [Candidate], github_repos: &[Candidate]) {
    for c in local {
        let Some(key) = c.repo_url.as_deref().and_then(repo_key) else {
            continue;
        };
        if let Some(gh) = github_repos
            .iter()
            .find(|g| g.repo_url.as_deref().and_then(repo_key).as_deref() == Some(key.as_str()))
        {
            c.is_fork |= gh.is_fork;
            c.archived_upstream |= gh.archived_upstream;
            if c.description.is_empty() {
                c.description = gh.description.clone();
            }
        }
    }
}

/// Flag candidates whose GitHub owner isn't `login` (case-insensitive).
/// Repositories not on GitHub, or without a remote, are left alone.
pub fn mark_foreign(candidates: &mut [Candidate], login: &str) {
    for c in candidates {
        if let Some(owner) = c.github_owner() {
            c.foreign = !owner.eq_ignore_ascii_case(login);
        }
    }
}

/// What importing a candidate would do.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Create a new project.
    New,
    /// Fill in missing fields of an existing project. Nothing already set is overwritten.
    Update {
        id: i64,
        existing_name: String,
        changes: Vec<&'static str>,
        merged: Box<ProjectData>,
    },
    /// Already tracked; importing would change nothing.
    UpToDate { id: i64, existing_name: String },
}

/// Find the tracked project (if any) that `c` refers to: same local directory
/// or same repository (comparing URLs loosely, so SSH and HTTPS remotes match).
pub fn find_match<'a>(c: &Candidate, existing: &'a [Project]) -> Option<&'a Project> {
    let dir = c.local_dir.as_deref().map(dir_key);
    let repo = c.repo_url.as_deref().and_then(repo_key);
    existing.iter().find(|p| {
        (dir.is_some() && p.local_dir.as_deref().map(dir_key) == dir)
            || (repo.is_some() && p.repo_url.as_deref().and_then(repo_key) == repo)
    })
}

pub fn plan(c: &Candidate, existing: &[Project]) -> Plan {
    let Some(p) = find_match(c, existing) else {
        return Plan::New;
    };
    let (merged, changes) = merge(p, c);
    if changes.is_empty() {
        Plan::UpToDate {
            id: p.id,
            existing_name: p.name.clone(),
        }
    } else {
        Plan::Update {
            id: p.id,
            existing_name: p.name.clone(),
            changes,
            merged: Box::new(merged),
        }
    }
}

/// Fill the existing project's empty fields from the candidate and add any
/// technologies it lacks. Returns the merged data and the names of changed fields.
pub fn merge(existing: &Project, c: &Candidate) -> (ProjectData, Vec<&'static str>) {
    let mut data = ProjectData::from(existing);
    let mut changes = Vec::new();

    fn fill(slot: &mut Option<String>, value: &Option<String>) -> bool {
        if slot.is_none() && value.is_some() {
            *slot = value.clone();
            true
        } else {
            false
        }
    }
    if fill(&mut data.local_dir, &c.local_dir) {
        changes.push("local directory");
    }
    if fill(&mut data.repo_url, &c.repo_url) {
        changes.push("repository URL");
    }
    if fill(&mut data.group, &c.group) {
        changes.push("group");
    }
    if data.description.is_empty() && !c.description.is_empty() {
        data.description = c.description.clone();
        changes.push("description");
    }
    let mut added_tech = false;
    for t in &c.technologies {
        if !data
            .technologies
            .iter()
            .any(|e| e.to_lowercase() == t.to_lowercase())
        {
            data.technologies.push(t.clone());
            added_tech = true;
        }
    }
    if added_tech {
        changes.push("technologies");
    }
    (data, changes)
}

/// Comparison key for a local directory: separators unified, trailing
/// separators dropped, and (on Windows) case folded.
pub fn dir_key(path: &str) -> String {
    let unified = path.trim().replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

/// Parse a git remote or repository URL into `host/owner/repo` (original
/// casing). Understands https, ssh and scp-style (`git@host:owner/repo.git`)
/// remotes. Returns `None` for anything else, such as local paths.
fn repo_path(url: &str) -> Option<String> {
    let mut s = url.trim();
    let lower = s.to_lowercase();
    let mut had_scheme = false;
    for scheme in ["https://", "http://", "ssh://", "git+ssh://", "git://"] {
        if lower.starts_with(scheme) {
            s = &s[scheme.len()..];
            had_scheme = true;
            break;
        }
    }
    // Drop credentials / user (`git@`, `user:token@`).
    if let Some(at) = s.find('@')
        && !s[..at].contains('/')
    {
        s = &s[at + 1..];
    }
    let sep = s.find([':', '/'])?;
    let (host, mut rest) = (&s[..sep], &s[sep + 1..]);
    // `scheme://host:22/owner/repo` has a port. (scp-style `host:owner/repo`
    // never does, so a numeric owner there is left alone.)
    if had_scheme && s[sep..].starts_with(':') {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with('/') {
            rest = &rest[digits + 1..];
        }
    }
    // A real host has a dot (github.com); this rejects `C:/code/repo`.
    if !host.contains('.') {
        return None;
    }
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    (parts.len() >= 2).then(|| format!("{}/{}", host.to_lowercase(), parts.join("/")))
}

/// Comparison key for a repository URL: `host/owner/repo`, lowercase.
pub fn repo_key(url: &str) -> Option<String> {
    repo_path(url).map(|p| p.to_lowercase())
}

/// Turn a git remote into a browsable `https://` URL when possible
/// (`git@github.com:me/repo.git` -> `https://github.com/me/repo`).
pub fn remote_to_https(remote: &str) -> Option<String> {
    repo_path(remote).map(|p| format!("https://{p}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: i64, name: &str, dir: Option<&str>, repo: Option<&str>) -> Project {
        let now = Utc::now();
        Project {
            id,
            name: name.into(),
            description: String::new(),
            repo_url: repo.map(Into::into),
            local_dir: dir.map(Into::into),
            group: None,
            status: ProjectStatus::Active,
            technologies: vec!["Rust".into()],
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

    #[test]
    fn repo_keys_match_across_url_styles() {
        let want = Some("github.com/me/repo".to_string());
        for url in [
            "https://github.com/me/repo",
            "https://github.com/Me/Repo.git",
            "https://github.com/me/repo/",
            "http://user:token@github.com/me/repo.git",
            "git@github.com:me/repo.git",
            "ssh://git@github.com/me/repo.git",
            "ssh://git@github.com:22/me/repo",
        ] {
            assert_eq!(repo_key(url), want, "{url}");
        }
        assert_eq!(repo_key("C:/code/repo"), None);
        assert_eq!(repo_key("C:\\code\\repo"), None);
        assert_eq!(repo_key("../other-repo"), None);
        assert_eq!(repo_key("https://github.com/me"), None);
        // A numeric owner is not mistaken for a port.
        assert_eq!(
            repo_key("git@github.com:1234/repo.git").as_deref(),
            Some("github.com/1234/repo")
        );
    }

    #[test]
    fn remotes_become_https_urls() {
        assert_eq!(
            remote_to_https("git@github.com:Me/My-Repo.git").as_deref(),
            Some("https://github.com/Me/My-Repo")
        );
        assert_eq!(
            remote_to_https("https://github.com/Me/My-Repo.git").as_deref(),
            Some("https://github.com/Me/My-Repo")
        );
        assert_eq!(remote_to_https("../other-repo"), None);
    }

    #[test]
    fn dir_keys_ignore_separators_and_trailing_slash() {
        assert_eq!(dir_key("C:\\code\\proj\\"), dir_key("C:/code/proj"));
    }

    #[test]
    fn plan_new_update_and_up_to_date() {
        let existing = vec![
            project(1, "Local", Some("C:\\code\\local"), None),
            project(2, "Remote", None, Some("https://github.com/me/remote")),
        ];

        assert_eq!(plan(&Candidate::named("Other"), &existing), Plan::New);

        // Found locally, already tracked by directory: gains repo URL + group.
        let mut c = Candidate::named("local");
        c.local_dir = Some("c:/code/local/".into());
        c.repo_url = Some("https://github.com/me/local".into());
        c.group = Some("Rust".into());
        c.technologies = vec!["rust".into()];
        match plan(&c, &existing) {
            Plan::Update {
                id,
                changes,
                merged,
                ..
            } => {
                assert_eq!(id, 1);
                assert_eq!(changes, vec!["repository URL", "group"]);
                assert_eq!(merged.name, "Local"); // user's name kept
                assert_eq!(merged.local_dir.as_deref(), Some("C:\\code\\local"));
                assert_eq!(merged.technologies, vec!["Rust"]); // no case-duplicate
                assert_eq!(merged.status, ProjectStatus::Active); // status untouched
            }
            other => panic!("expected update, got {other:?}"),
        }

        // From GitHub with an SSH-equivalent URL and nothing new to add.
        let mut c = Candidate::named("remote");
        c.repo_url = Some("git@github.com:me/remote.git".into());
        assert_eq!(
            plan(&c, &existing),
            Plan::UpToDate {
                id: 2,
                existing_name: "Remote".into()
            }
        );
    }

    #[test]
    fn foreign_repos_are_flagged() {
        let mut mine = Candidate::named("mine");
        mine.repo_url = Some("https://github.com/Me/mine".into());
        let mut theirs = Candidate::named("theirs");
        theirs.repo_url = Some("https://github.com/someone/theirs".into());
        let mut elsewhere = Candidate::named("gitlab");
        elsewhere.repo_url = Some("https://gitlab.com/someone/x".into());
        let local_only = Candidate::named("local");
        let mut fork = Candidate::named("fork");
        fork.is_fork = true;

        assert_eq!(theirs.github_owner().as_deref(), Some("someone"));
        assert_eq!(elsewhere.github_owner(), None);

        let mut all = vec![mine, theirs, elsewhere, local_only, fork];
        mark_foreign(&mut all, "me");
        let others: Vec<bool> = all.iter().map(|c| c.is_others()).collect();
        assert_eq!(others, vec![false, true, false, false, true]);
    }

    #[test]
    fn github_info_marks_local_forks() {
        let mut local = Candidate::named("clone");
        local.repo_url = Some("https://github.com/me/forked".into());
        local.description = "my notes".into();
        let mut other = Candidate::named("other");
        other.repo_url = Some("https://github.com/me/own".into());
        let mut gh_fork = Candidate::named("forked");
        gh_fork.repo_url = Some("https://github.com/Me/Forked".into());
        gh_fork.is_fork = true;
        gh_fork.archived_upstream = true;
        gh_fork.description = "upstream text".into();

        let mut all = vec![local, other];
        apply_github_info(&mut all, &[gh_fork]);
        assert!(all[0].is_fork && all[0].archived_upstream);
        assert_eq!(all[0].description, "my notes"); // not overwritten
        assert!(!all[1].is_fork);
    }

    #[test]
    fn new_projects_start_unset() {
        let mut c = Candidate::named("X");
        c.technologies = vec!["Godot".into()];
        let d = c.to_new_project();
        assert_eq!(d.status, ProjectStatus::Unset);
        assert_eq!(d.technologies, vec!["Godot"]);
    }
}
