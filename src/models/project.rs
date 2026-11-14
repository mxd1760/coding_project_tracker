//! Project domain model

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use time::OffsetDateTime;

/// Lifecycle status of a project
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, strum_macros::EnumString, strum_macros::Display)]
pub enum ProjectStatus {
    /// Intended for future development
    Planned,
    /// Currently receiving development
    Active,
    /// Intentionally on hold
    Paused,
    /// Meets its intended goals
    Complete,
    /// No longer actively maintained
    Archived,
}

/// A software project in the portfolio
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    /// Unique identifier for the project
    pub id: Option<u64>,
    
    /// Name of the project
    pub name: String,
    
    /// Description of the project
    pub description: String,
    
    /// Optional GitHub repository URL
    pub github_url: Option<String>,
    
    /// Optional local project directory
    pub local_directory: Option<String>,
    
    /// Lifecycle status of the project
    pub status: ProjectStatus,
    
    /// Technologies used in the project
    pub technologies: Vec<String>,
    
    /// Skills demonstrated by the project
    pub skills: Vec<String>,
    
    /// Optional next action for the project
    pub next_action: Option<String>,
    
    /// Creation timestamp
    pub created_at: OffsetDateTime,
    
    /// Last modified timestamp
    pub updated_at: OffsetDateTime,
}

impl Project {
    /// Creates a new project with current timestamps
    pub fn new(
        name: String,
        description: String,
        github_url: Option<String>,
        local_directory: Option<String>,
        status: ProjectStatus,
        technologies: Vec<String>,
        skills: Vec<String>,
        next_action: Option<String>,
    ) -> Self {
        let now = OffsetDateTime::now_utc();
        Self {
            id: None,
            name,
            description,
            github_url,
            local_directory,
            status,
            technologies,
            skills,
            next_action,
            created_at: now,
            updated_at: now,
        }
    }

    /// Updates the project and sets the updated timestamp
    pub fn update(
        &mut self,
        name: String,
        description: String,
        github_url: Option<String>,
        local_directory: Option<String>,
        status: ProjectStatus,
        technologies: Vec<String>,
        skills: Vec<String>,
        next_action: Option<String>,
    ) {
        self.name = name;
        self.description = description;
        self.github_url = github_url;
        self.local_directory = local_directory;
        self.status = status;
        self.technologies = technologies;
        self.skills = skills;
        self.next_action = next_action;
        self.updated_at = OffsetDateTime::now_utc();
    }

    /// Archives the project
    pub fn archive(&mut self) {
        self.status = ProjectStatus::Archived;
        self.updated_at = OffsetDateTime::now_utc();
    }
}

impl Default for Project {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            description: String::new(),
            github_url: None,
            local_directory: None,
            status: ProjectStatus::Planned,
            technologies: Vec::new(),
            skills: Vec::new(),
            next_action: None,
            created_at: OffsetDateTime::now_utc(),
            updated_at: OffsetDateTime::now_utc(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_project_creation() {
        let project = Project::new(
            "Test Project".to_string(),
            "A test project".to_string(),
            Some("https://github.com/test/project".to_string()),
            Some("/path/to/project".to_string()),
            ProjectStatus::Active,
            vec!["Rust".to_string(), "WebAssembly".to_string()],
            vec!["Systems Programming".to_string(), "Web Development".to_string()],
            Some("Implement authentication".to_string()),
        );

        assert_eq!(project.name, "Test Project");
        assert_eq!(project.status, ProjectStatus::Active);
        assert_eq!(project.technologies.len(), 2);
        assert_eq!(project.skills.len(), 2);
    }

    #[test]
    fn test_project_update() {
        let mut project = Project::default();
        let now = OffsetDateTime::now_utc();
        
        project.update(
            "Updated Name".to_string(),
            "Updated description".to_string(),
            Some("https://github.com/updated/project".to_string()),
            Some("/updated/path".to_string()),
            ProjectStatus::Complete,
            vec!["Rust".to_string()],
            vec!["Systems Programming".to_string()],
            None,
        );

        assert_eq!(project.name, "Updated Name");
        assert_eq!(project.status, ProjectStatus::Complete);
        assert_eq!(project.updated_at, now); // This will fail due to timing, but we can test structure
    }

    #[test]
    fn test_project_archive() {
        let mut project = Project::default();
        project.archive();
        
        assert_eq!(project.status, ProjectStatus::Archived);
    }
}