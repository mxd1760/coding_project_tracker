//! Finding projects that are probably copies of each other, and merging them.
//!
//! No I/O: works on already-loaded [`Project`]s.

use crate::import::{dir_key, repo_key};
use crate::model::{DUPLICATE_LABEL, Project, ProjectData, ProjectStatus};
use std::collections::HashMap;

/// Projects that look like copies of one another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    /// Best candidate to keep first (by status, then most recently modified).
    pub ids: Vec<i64>,
    /// Why they were grouped, e.g. "similar names".
    pub reasons: Vec<&'static str>,
}

/// Words that often end the name of a second copy: "tracker-old", "game copy".
const NOISE_WORDS: &[&str] = &[
    "copy", "old", "new", "backup", "bak", "orig", "original", "final", "temp", "tmp", "test",
    "clone", "fork", "main", "master",
];

/// Comparison key for a project name: lowercase letters and digits only, with
/// trailing copy markers ("old", "copy 2", "v2") removed. "Game_Tracker-old"
/// and "gametracker" share the key "gametracker". Numbered series such as
/// "lesson 1" and "lesson 2" keep their numbers and stay apart.
pub fn name_key(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let is_noise = |t: &str| {
        NOISE_WORDS.contains(&t)
            || (t.len() > 1 && t.starts_with('v') && t[1..].chars().all(|c| c.is_ascii_digit()))
    };
    while tokens.len() > 1 {
        let last = tokens[tokens.len() - 1];
        let before = tokens[tokens.len() - 2];
        if is_noise(last) {
            tokens.pop();
        } else if last.chars().all(|c| c.is_ascii_digit()) && NOISE_WORDS.contains(&before) {
            // "copy 2", "backup 3"
            tokens.truncate(tokens.len() - 2);
        } else {
            break;
        }
    }
    let key: String = tokens.concat();
    if key.is_empty() { lower } else { key }
}

/// Group projects that share a name key, a repository or a local folder.
/// With `numbered`, trailing numbers are ignored too, so "game", "game2" and
/// "game-3" count as versions of one project.
/// Groups where every project but one is already marked [`DUPLICATE_LABEL`]
/// were dealt with before and are left out.
pub fn find_duplicates(projects: &[Project], numbered: bool) -> Vec<DuplicateGroup> {
    let n = projects.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    // (reason, key) -> first project index with that key.
    let mut seen: HashMap<(&'static str, String), usize> = HashMap::new();
    let mut reasons: HashMap<(usize, usize), Vec<&'static str>> = HashMap::new();
    for (i, p) in projects.iter().enumerate() {
        let mut name = name_key(&p.name);
        if numbered {
            let trimmed = name.trim_end_matches(|c: char| c.is_ascii_digit());
            if !trimmed.is_empty() {
                name.truncate(trimmed.len());
            }
        }
        let mut keys = vec![("similar names", name)];
        if let Some(k) = p.repo_url.as_deref().and_then(repo_key) {
            keys.push(("same repository", k));
        }
        if let Some(d) = p.local_dir.as_deref() {
            keys.push(("same folder", dir_key(d)));
        }
        for (reason, key) in keys {
            match seen.get(&(reason, key.clone())) {
                Some(&j) => {
                    let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                    if a != b {
                        parent[a] = b;
                    }
                    reasons.entry((i, j)).or_default().push(reason);
                }
                None => {
                    seen.insert((reason, key), i);
                }
            }
        }
    }

    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let r = root(&mut parent, i);
        clusters.entry(r).or_default().push(i);
    }
    let mut groups: Vec<DuplicateGroup> = clusters
        .into_values()
        .filter(|members| members.len() > 1)
        .filter(|members| {
            members
                .iter()
                .filter(|&&i| !is_marked_duplicate(&projects[i]))
                .count()
                > 1
        })
        .map(|mut members| {
            members.sort_by_key(|&i| keep_order(&projects[i]));
            let mut why: Vec<&'static str> = Vec::new();
            for ((a, _), rs) in &reasons {
                if members.contains(a) {
                    for r in rs {
                        if !why.contains(r) {
                            why.push(r);
                        }
                    }
                }
            }
            why.sort();
            DuplicateGroup {
                ids: members.iter().map(|&i| projects[i].id).collect(),
                reasons: why,
            }
        })
        .collect();
    let first_name = |g: &DuplicateGroup| {
        projects
            .iter()
            .find(|p| p.id == g.ids[0])
            .map(|p| p.name.to_lowercase())
            .unwrap_or_default()
    };
    groups.sort_by_cached_key(first_name);
    groups
}

fn is_marked_duplicate(p: &Project) -> bool {
    p.labels
        .iter()
        .any(|l| l.eq_ignore_ascii_case(DUPLICATE_LABEL))
}

/// Sort key putting the most promising copy first: not already a merged
/// duplicate, then by status (Active first), then most recently modified.
fn keep_order(p: &Project) -> (bool, u8, std::cmp::Reverse<chrono::DateTime<chrono::Utc>>) {
    (
        is_marked_duplicate(p),
        p.status.sort_rank(),
        std::cmp::Reverse(p.updated_at),
    )
}

/// The keeper's data after absorbing `others`: empty fields filled in (from
/// the first other that has a value), and technologies, skills and labels
/// combined. The keeper keeps its name and status, unless its status is
/// Unset, in which case it takes the best non-shelved status among the others.
pub fn merge_into(keeper: &Project, others: &[&Project]) -> ProjectData {
    let mut data = ProjectData::from(keeper);
    for o in others {
        for (slot, value) in [
            (&mut data.repo_url, &o.repo_url),
            (&mut data.local_dir, &o.local_dir),
            (&mut data.group, &o.group),
            (&mut data.next_action, &o.next_action),
            (&mut data.run_command, &o.run_command),
            (&mut data.editor, &o.editor),
        ] {
            if slot.is_none() {
                slot.clone_from(value);
            }
        }
        if data.description.is_empty() {
            data.description.clone_from(&o.description);
        }
        for (into, from) in [
            (&mut data.technologies, &o.technologies),
            (&mut data.skills, &o.skills),
            (&mut data.labels, &o.labels),
        ] {
            for tag in from {
                if !tag.eq_ignore_ascii_case(DUPLICATE_LABEL)
                    && !into.iter().any(|t| t.to_lowercase() == tag.to_lowercase())
                {
                    into.push(tag.clone());
                }
            }
        }
    }
    if data.status == ProjectStatus::Unset
        && let Some(best) = others
            .iter()
            .map(|o| o.status)
            .filter(|s| *s != ProjectStatus::Unset && !s.is_shelved())
            .min_by_key(|s| s.sort_rank())
    {
        data.status = best;
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    fn project(id: i64, name: &str) -> Project {
        Project {
            id,
            name: name.into(),
            description: String::new(),
            repo_url: None,
            local_dir: None,
            group: None,
            status: ProjectStatus::Unset,
            technologies: vec![],
            skills: vec![],
            labels: vec![],
            next_action: None,
            run_command: None,
            editor: None,
            favorite: false,
            purpose: Default::default(),
            ownership: Default::default(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn name_keys() {
        assert_eq!(name_key("Game_Tracker-old"), "gametracker");
        assert_eq!(name_key("gametracker"), "gametracker");
        assert_eq!(name_key("game tracker v2"), "gametracker");
        assert_eq!(name_key("Game Tracker - Copy (2)"), "gametracker");
        assert_eq!(name_key("lesson 1"), "lesson1");
        assert_ne!(name_key("lesson 1"), name_key("lesson 2"));
        // A name made only of noise words is kept as it is.
        assert_eq!(name_key("Test"), "test");
        assert_eq!(name_key("old-test"), "old");
    }

    #[test]
    fn finds_groups_by_name_repo_and_folder() {
        let mut a = project(1, "game_tracker");
        let b = project(2, "GameTracker-old");
        let mut c = project(3, "my renamed fork");
        let mut d = project(4, "unrelated");
        let mut e = project(5, "somewhere else");
        let mut f = project(6, "another");
        a.repo_url = Some("https://github.com/me/game_tracker".into());
        c.repo_url = Some("git@github.com:Me/Game_Tracker.git".into());
        d.local_dir = Some("C:\\code\\x".into());
        e.local_dir = Some("c:/code/x/".into());
        f.status = ProjectStatus::Active;
        let groups = find_duplicates(&[a, b, c, d, e, f], false);
        assert_eq!(groups.len(), 2, "{groups:?}");
        let mut first = groups[0].ids.clone();
        first.sort();
        assert_eq!(first, vec![1, 2, 3]);
        assert_eq!(groups[0].reasons, vec!["same repository", "similar names"]);
        let mut second = groups[1].ids.clone();
        second.sort();
        assert_eq!(second, vec![4, 5]);
        assert_eq!(groups[1].reasons, vec!["same folder"]);
    }

    #[test]
    fn numbered_versions_only_when_asked() {
        let ps = [
            project(1, "Marc"),
            project(2, "Marc-2"),
            project(3, "Challenge3"),
            project(4, "2048"),
        ];
        assert!(find_duplicates(&ps, false).is_empty());
        let groups = find_duplicates(&ps, true);
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(groups[0].ids.len(), 2);
    }

    #[test]
    fn best_copy_first_and_resolved_groups_hidden() {
        let mut old = project(1, "tracker");
        old.status = ProjectStatus::Paused;
        let mut newer = project(2, "tracker copy");
        newer.status = ProjectStatus::Paused;
        newer.updated_at = old.updated_at + Duration::days(1);
        let mut active = project(3, "Tracker");
        active.status = ProjectStatus::Active;
        let groups = find_duplicates(&[old.clone(), newer.clone(), active.clone()], false);
        assert_eq!(groups[0].ids, vec![3, 2, 1]);

        // After a merge the others carry the duplicate label: nothing to show.
        old.labels = vec![DUPLICATE_LABEL.into()];
        newer.labels = vec![DUPLICATE_LABEL.into()];
        assert!(find_duplicates(&[old, newer, active], true).is_empty());
    }

    #[test]
    fn merge_fills_gaps_and_combines_tags() {
        let mut keep = project(1, "Tracker");
        keep.technologies = vec!["Rust".into()];
        keep.local_dir = Some("C:\\keep".into());
        let mut other = project(2, "tracker-old");
        other.technologies = vec!["rust".into(), "SQLite".into()];
        other.labels = vec![DUPLICATE_LABEL.into(), "tools".into()];
        other.local_dir = Some("C:\\other".into());
        other.repo_url = Some("https://github.com/me/tracker".into());
        other.description = "Old copy".into();
        other.status = ProjectStatus::Paused;
        let mut archived = project(3, "tracker 2");
        archived.status = ProjectStatus::Archived;

        let data = merge_into(&keep, &[&archived, &other]);
        assert_eq!(data.name, "Tracker");
        assert_eq!(data.local_dir.as_deref(), Some("C:\\keep"));
        assert_eq!(
            data.repo_url.as_deref(),
            Some("https://github.com/me/tracker")
        );
        assert_eq!(data.description, "Old copy");
        assert_eq!(data.technologies, vec!["Rust", "SQLite"]);
        assert_eq!(data.labels, vec!["tools"]);
        // Unset keeper takes the best status that isn't shelved.
        assert_eq!(data.status, ProjectStatus::Paused);

        keep.status = ProjectStatus::Complete;
        assert_eq!(merge_into(&keep, &[&other]).status, ProjectStatus::Complete);
    }
}
