//! Finding git repositories under a folder and describing them as import
//! [`Candidate`]s.
//!
//! Repositories are read directly from disk (`.git/config`, `.git/logs/HEAD`)
//! rather than by running `git`, so scanning is fast, needs no git install, and
//! is unaffected by git's `safe.directory` ownership checks.

use crate::import::{Candidate, remote_to_https};
use crate::model::normalize_group;
use chrono::{DateTime, Utc};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// How many folders deep below the root to look.
pub const MAX_DEPTH: usize = 12;

/// Folder names never descended into (besides any starting with '.' or '$').
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "__pycache__",
    "venv",
    "System Volume Information",
];

/// Live counters for a running scan, shared with the UI thread, plus a way
/// to stop it early. A first scan of a large tree on a cold disk can take minutes.
#[derive(Debug, Default)]
pub struct Progress {
    pub folders: AtomicUsize,
    pub repos: AtomicUsize,
    pub cancel: AtomicBool,
}

/// Scan `root` recursively and describe every repository found.
pub fn scan(root: &Path) -> Result<Vec<Candidate>, String> {
    scan_with_progress(root, &Progress::default())
}

/// [`scan`], reporting into `progress`. Returns an error if cancelled.
pub fn scan_with_progress(root: &Path, progress: &Progress) -> Result<Vec<Candidate>, String> {
    if !root.is_dir() {
        return Err(format!("{} is not a folder.", root.display()));
    }
    let repos = find_git_repos(root, progress);
    if progress.cancel.load(Ordering::Relaxed) {
        return Err("Scan cancelled.".to_string());
    }
    Ok(repos.iter().map(|repo| describe_repo(root, repo)).collect())
}

/// Every folder under `root` (including `root` itself) that contains `.git`.
/// Repositories are not searched inside, so submodules and nested repos are
/// skipped. Symlinks and junctions are not followed.
pub fn find_git_repos(root: &Path, progress: &Progress) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, 0, &mut out, progress);
    out.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, progress: &Progress) {
    if progress.cancel.load(Ordering::Relaxed) {
        return;
    }
    progress.folders.fetch_add(1, Ordering::Relaxed);
    if dir.join(".git").exists() {
        out.push(dir.to_path_buf());
        progress.repos.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if depth >= MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return; // unreadable: skip quietly
    };
    for entry in entries.flatten() {
        // `file_type` does not follow links, so symlinks/junctions are skipped.
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        if skip_dir(&entry.file_name().to_string_lossy()) {
            continue;
        }
        walk(&entry.path(), depth + 1, out, progress);
    }
}

/// Folders a scan never looks into: hidden (`.`), system (`$`), and build or
/// dependency output.
fn skip_dir(name: &str) -> bool {
    name.starts_with('.')
        || name.starts_with('$')
        || SKIP_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s))
}

/// Direct subfolders of `folder` that aren't git repositories but look like
/// projects (a `Cargo.toml`, `pyproject.toml`, `project.godot`, ... — anything
/// [`detect_technologies`] recognizes). New projects often have no `.git` yet,
/// e.g. Android Studio doesn't create one by default. Only one level deep, so
/// the subfolders of a project without git don't each show up.
pub fn find_marker_projects(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !skip_dir(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .filter(|p| !p.join(".git").exists() && !detect_technologies(p).is_empty())
        .collect();
    out.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    out
}

/// Build a candidate for the repository at `repo`, found under `root`.
pub fn describe_repo(root: &Path, repo: &Path) -> Candidate {
    let name = repo
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| repo.display().to_string());
    let mut c = Candidate::named(name);
    c.local_dir = Some(repo.display().to_string());
    c.group = repo
        .parent()
        .and_then(|parent| parent.strip_prefix(root).ok())
        .and_then(|rel| {
            let parts: Vec<String> = rel
                .components()
                .map(|p| p.as_os_str().to_string_lossy().into_owned())
                .collect();
            normalize_group(&parts.join("/"))
        });
    c.technologies = detect_technologies(repo);
    c.description = readme_summary(repo).unwrap_or_default();
    if let Some(git) = git_dir(repo) {
        let config_dir = common_dir(&git);
        c.repo_url = fs::read_to_string(config_dir.join("config"))
            .ok()
            .and_then(|cfg| parse_remote_url(&cfg))
            .and_then(|remote| remote_to_https(&remote));
        c.last_activity = last_activity(&git);
    }
    c
}

/// The repository's git directory: `.git` itself, or where a `.git` file
/// (worktrees, submodules) points.
fn git_dir(repo: &Path) -> Option<PathBuf> {
    let dot = repo.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = fs::read_to_string(&dot).ok()?;
    let target = Path::new(text.trim().strip_prefix("gitdir:")?.trim());
    Some(if target.is_absolute() {
        target.to_path_buf()
    } else {
        repo.join(target)
    })
}

/// For a worktree's git dir, the shared dir holding `config`; otherwise itself.
fn common_dir(git: &Path) -> PathBuf {
    match fs::read_to_string(git.join("commondir")) {
        Ok(rel) => git.join(rel.trim()),
        Err(_) => git.to_path_buf(),
    }
}

/// When the repo last saw git activity (commit, checkout, pull, ...): the
/// modification time of the HEAD reflog, falling back to HEAD itself.
fn last_activity(git: &Path) -> Option<DateTime<Utc>> {
    ["logs/HEAD", "HEAD"]
        .iter()
        .find_map(|f| fs::metadata(git.join(f)).and_then(|m| m.modified()).ok())
        .map(DateTime::<Utc>::from)
}

/// The URL of remote `origin` from a git config file, or else the first remote's.
pub fn parse_remote_url(config: &str) -> Option<String> {
    let mut section: Option<String> = None;
    let mut origin = None;
    let mut first = None;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line
                .strip_prefix("[remote \"")
                .and_then(|r| r.strip_suffix("\"]"))
                .map(str::to_string);
        } else if let Some(remote) = &section
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let url = value.trim().trim_matches('"').to_string();
            if remote == "origin" {
                origin = Some(url);
            } else if first.is_none() {
                first = Some(url);
            }
        }
    }
    origin.or(first)
}

/// Guess technologies from well-known files in the repository's top folder.
pub fn detect_technologies(repo: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(repo) else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_lowercase())
        .collect();
    let has = |n: &str| names.iter().any(|x| x == n);
    let has_ext = |ext: &str| names.iter().any(|x| x.ends_with(ext));

    let mut tech = Vec::new();
    let mut add = |cond: bool, t: &str| {
        if cond && !tech.iter().any(|x: &String| x == t) {
            tech.push(t.to_string());
        }
    };
    add(has("cargo.toml"), "Rust");
    add(has("project.godot"), "Godot");
    add(has("assets") && has("projectsettings"), "Unity");
    add(has("tsconfig.json"), "TypeScript");
    add(has("package.json"), "JavaScript");
    add(
        has("pyproject.toml") || has("requirements.txt") || has("setup.py"),
        "Python",
    );
    add(has("go.mod"), "Go");
    add(has("cmakelists.txt"), "C++");
    add(has_ext(".csproj") || has_ext(".sln"), "C#");
    add(
        has("pom.xml") || has("build.gradle") || has("build.gradle.kts"),
        "Java",
    );
    add(has("gemfile"), "Ruby");
    add(has("pubspec.yaml"), "Dart");
    add(
        [
            "app/src/main/AndroidManifest.xml",
            "src/main/AndroidManifest.xml",
        ]
        .iter()
        .any(|m| repo.join(m).is_file()),
        "Android",
    );
    add(has("index.html"), "HTML");
    tech
}

/// The first prose paragraph of the README (skipping headings, badges, images
/// and HTML), shortened to about 300 characters.
fn readme_summary(repo: &Path) -> Option<String> {
    let entries = fs::read_dir(repo).ok()?;
    let readme = entries.flatten().map(|e| e.path()).find(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .is_some_and(|n| n == "readme.md" || n == "readme.txt" || n == "readme")
    })?;
    let text = fs::read_to_string(readme).ok()?;
    readme_paragraph(&text)
}

fn readme_paragraph(text: &str) -> Option<String> {
    let mut para: Vec<&str> = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        let skip = in_code
            || line.starts_with('#')
            || line.starts_with('!')
            || line.starts_with('[')
            || line.starts_with('<')
            || line.starts_with('=')
            || line.starts_with("---");
        if line.is_empty() || skip {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        para.push(line);
    }
    let joined = para.join(" ");
    if joined.is_empty() {
        return None;
    }
    const MAX: usize = 300;
    Some(if joined.chars().count() > MAX {
        let cut: String = joined.chars().take(MAX).collect();
        format!("{}…", cut.trim_end())
    } else {
        joined
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mkrepo(path: &Path, remote: Option<&str>) {
        fs::create_dir_all(path.join(".git").join("logs")).unwrap();
        fs::write(path.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(path.join(".git").join("logs").join("HEAD"), "").unwrap();
        let mut cfg = String::from("[core]\n\tbare = false\n");
        if let Some(r) = remote {
            cfg.push_str(&format!("[remote \"origin\"]\n\turl = {r}\n"));
        }
        fs::write(path.join(".git").join("config"), cfg).unwrap();
    }

    #[test]
    fn detects_android_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("build.gradle"), "").unwrap();
        assert_eq!(detect_technologies(dir), vec!["Java"]);
        fs::create_dir_all(dir.join("app/src/main")).unwrap();
        fs::write(dir.join("app/src/main/AndroidManifest.xml"), "").unwrap();
        assert_eq!(detect_technologies(dir), vec!["Java", "Android"]);
    }

    #[test]
    fn finds_repos_and_records_folder_structure() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        mkrepo(
            &root.join("Rust/Tinkering/tracker"),
            Some("git@github.com:me/tracker.git"),
        );
        fs::write(root.join("Rust/Tinkering/tracker/Cargo.toml"), "").unwrap();
        fs::write(
            root.join("Rust/Tinkering/tracker/README.md"),
            "# Tracker\n\n[![badge](x)](y)\n\nTracks projects.\nIn Rust.\n\nMore.",
        )
        .unwrap();
        mkrepo(&root.join("game"), None);
        fs::write(root.join("game/project.godot"), "").unwrap();
        // Nested inside a repo: not reported separately.
        mkrepo(&root.join("game/addons/plugin"), None);
        // Skipped folders.
        mkrepo(&root.join("web/node_modules/dep"), None);
        mkrepo(&root.join(".hidden/secret"), None);
        // Not a repo at all.
        fs::create_dir_all(root.join("notes")).unwrap();

        let found = scan(root).unwrap();
        let names: Vec<&str> = found.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["game", "tracker"]);

        let game = &found[0];
        assert_eq!(game.group, None);
        assert_eq!(game.technologies, vec!["Godot"]);
        assert_eq!(game.repo_url, None);
        assert!(game.last_activity.is_some());

        let tracker = &found[1];
        assert_eq!(tracker.group.as_deref(), Some("Rust/Tinkering"));
        assert_eq!(tracker.technologies, vec!["Rust"]);
        assert_eq!(
            tracker.repo_url.as_deref(),
            Some("https://github.com/me/tracker")
        );
        assert_eq!(tracker.description, "Tracks projects. In Rust.");
        assert_eq!(
            tracker.local_dir.as_deref(),
            Some(
                root.join("Rust")
                    .join("Tinkering")
                    .join("tracker")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
    }

    #[test]
    fn progress_counts_and_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        mkrepo(&tmp.path().join("a/one"), None);
        mkrepo(&tmp.path().join("b/two"), None);
        let progress = Progress::default();
        assert_eq!(scan_with_progress(tmp.path(), &progress).unwrap().len(), 2);
        assert_eq!(progress.repos.load(Ordering::Relaxed), 2);
        assert_eq!(progress.folders.load(Ordering::Relaxed), 5); // root, a, a/one, b, b/two

        let cancelled = Progress::default();
        cancelled.cancel.store(true, Ordering::Relaxed);
        assert!(scan_with_progress(tmp.path(), &cancelled).is_err());
    }

    #[test]
    fn marker_projects_are_direct_children_without_git() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("fresh")).unwrap();
        fs::write(root.join("fresh/Cargo.toml"), "[package]").unwrap();
        fs::create_dir_all(root.join("py")).unwrap();
        fs::write(root.join("py/pyproject.toml"), "").unwrap();
        // A repo is the git scan's job.
        mkrepo(&root.join("repo"), None);
        fs::write(root.join("repo/Cargo.toml"), "").unwrap();
        // Skipped folders, plain folders, and anything deeper are ignored.
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("target/Cargo.toml"), "").unwrap();
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::create_dir_all(root.join("group/deep")).unwrap();
        fs::write(root.join("group/deep/Cargo.toml"), "").unwrap();

        let names: Vec<String> = find_marker_projects(root)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["fresh", "py"]);
    }

    #[test]
    fn scanning_a_repo_itself_finds_it() {
        let tmp = tempfile::tempdir().unwrap();
        mkrepo(tmp.path(), None);
        let found = scan(tmp.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].group, None);
    }

    #[test]
    fn worktree_git_file_is_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        mkrepo(&main, Some("https://github.com/me/wt.git"));
        let wt_git = main.join(".git/worktrees/feature");
        fs::create_dir_all(&wt_git).unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        fs::write(wt_git.join("HEAD"), "ref: refs/heads/feature\n").unwrap();
        let wt = tmp.path().join("feature");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();

        let c = describe_repo(tmp.path(), &wt);
        assert_eq!(c.repo_url.as_deref(), Some("https://github.com/me/wt"));
        assert!(c.last_activity.is_some());
    }

    #[test]
    fn remote_url_prefers_origin() {
        let cfg = "[remote \"upstream\"]\n\turl = https://github.com/them/x\n\
                   [branch \"main\"]\n\tremote = origin\n\
                   [remote \"origin\"]\n\turl = https://github.com/me/x\n";
        assert_eq!(
            parse_remote_url(cfg).as_deref(),
            Some("https://github.com/me/x")
        );
        assert_eq!(
            parse_remote_url("[remote \"fork\"]\nurl=git@github.com:a/b.git").as_deref(),
            Some("git@github.com:a/b.git")
        );
        assert_eq!(parse_remote_url("[core]\n"), None);
    }

    #[test]
    fn readme_paragraph_skips_noise() {
        assert_eq!(
            readme_paragraph("# T\n```\ncode\n```\n<p>x</p>\nHello\n"),
            Some("Hello".into())
        );
        assert_eq!(readme_paragraph("# Only a title\n"), None);
        let long = "a".repeat(400);
        assert_eq!(readme_paragraph(&long).unwrap().chars().count(), 301);
    }
}
