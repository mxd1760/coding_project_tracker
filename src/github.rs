//! Listing the signed-in user's GitHub repositories through the GitHub CLI
//! (`gh`). Authentication is entirely gh's: run `gh auth login` once.

use crate::import::Candidate;
use crate::launch::quiet_command;
use chrono::{DateTime, Utc};
use serde::Deserialize;

const FIELDS: &str =
    "name,nameWithOwner,description,url,isArchived,isFork,pushedAt,primaryLanguage";

/// Up to this many repositories are listed.
pub const LIMIT: usize = 1000;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhRepo {
    name: String,
    #[allow(dead_code)]
    name_with_owner: String,
    description: Option<String>,
    url: String,
    is_archived: bool,
    is_fork: bool,
    pushed_at: Option<DateTime<Utc>>,
    primary_language: Option<GhLanguage>,
}

#[derive(Debug, Deserialize)]
struct GhLanguage {
    name: String,
}

/// Repositories owned by the account `gh` is signed in to.
pub fn fetch_repos() -> Result<Vec<Candidate>, String> {
    let output = quiet_command("gh")
        .args([
            "repo",
            "list",
            "--limit",
            &LIMIT.to_string(),
            "--json",
            FIELDS,
        ])
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "The GitHub CLI (gh) was not found. Install it from https://cli.github.com \
                 and run `gh auth login`."
                    .to_string()
            } else {
                format!("Could not run gh: {e}")
            }
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "gh repo list failed: {}\n(If you aren't signed in, run `gh auth login`.)",
            stderr.trim()
        ));
    }
    parse_repo_list(&String::from_utf8_lossy(&output.stdout))
}

/// The login of the account `gh` is signed in to.
pub fn current_login() -> Result<String, String> {
    let output = quiet_command("gh")
        .args(["api", "user", "--jq", ".login"])
        .output()
        .map_err(|e| format!("Could not run gh: {e}"))?;
    let login = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() && !login.is_empty() {
        Ok(login)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Ask GitHub which local clones are forks or someone else's, and flag them.
/// Does nothing (and runs no `gh`) if none of them has a GitHub remote.
/// Returns a note for the user if gh couldn't be reached.
pub fn flag_ownership(found: &mut [Candidate]) -> Option<String> {
    if !found.iter().any(|c| c.github_owner().is_some()) {
        return None;
    }
    match (current_login(), fetch_repos()) {
        (Ok(login), Ok(repos)) => {
            crate::import::mark_foreign(found, &login);
            crate::import::apply_github_info(found, &repos);
            None
        }
        _ => Some(
            "Couldn't reach the GitHub CLI (gh), so forks and clones of other people's \
             repositories aren't flagged."
                .to_string(),
        ),
    }
}

/// Parse `gh repo list --json ...` output.
pub fn parse_repo_list(json: &str) -> Result<Vec<Candidate>, String> {
    let repos: Vec<GhRepo> =
        serde_json::from_str(json).map_err(|e| format!("Unexpected output from gh: {e}"))?;
    Ok(repos
        .into_iter()
        .map(|r| {
            let mut c = Candidate::named(r.name);
            c.description = r.description.unwrap_or_default().trim().to_string();
            c.repo_url = Some(r.url);
            c.technologies = r.primary_language.into_iter().map(|l| l.name).collect();
            c.last_activity = r.pushed_at;
            c.archived_upstream = r.is_archived;
            c.is_fork = r.is_fork;
            c
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gh_json() {
        let json = r#"[
          {"name":"tracker","nameWithOwner":"me/tracker","description":" A tool ",
           "url":"https://github.com/me/tracker","isArchived":false,"isFork":false,
           "pushedAt":"2026-12-06T00:39:40Z","primaryLanguage":{"name":"Rust"}},
          {"name":"empty","nameWithOwner":"me/empty","description":null,
           "url":"https://github.com/me/empty","isArchived":true,"isFork":true,
           "pushedAt":null,"primaryLanguage":null}
        ]"#;
        let repos = parse_repo_list(json).unwrap();
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].name, "tracker");
        assert_eq!(repos[0].description, "A tool");
        assert_eq!(repos[0].technologies, vec!["Rust"]);
        assert!(repos[0].last_activity.is_some());
        assert!(repos[1].archived_upstream && repos[1].is_fork);
        assert!(repos[1].technologies.is_empty() && repos[1].last_activity.is_none());
        assert!(parse_repo_list("not json").is_err());
    }
}
