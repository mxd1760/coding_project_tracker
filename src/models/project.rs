use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: Option<u64>,
    pub name: String,
    pub description: String,
    pub repository_url: Option<String>,
    pub local_directory: Option<String>,
    pub status: ProjectStatus,
    pub technologies: Vec<String>, // Using strings for simplicity - could be IDs to technology entities
    pub skills: Vec<String>,       // Using strings for simplicity - could be IDs to skill entities
    pub next_action: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Copy, PartialEq)]
pub enum ProjectStatus {
    Planned,
    Active,
    Paused,
    Complete,
    Archived,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            description: String::new(),
            repository_url: None,
            local_directory: None,
            status: ProjectStatus::Planned,
            technologies: Vec::new(),
            skills: Vec::new(),
            next_action: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }
}

impl Project {
    pub fn new(name: String, description: String) -> Self {
        Self {
            name,
            description,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_project_creation() {
        let project = Project::new("Test Project".to_string(), "Test description".to_string());
        assert_eq!(project.name, "Test Project");
        assert_eq!(project.description, "Test description");
        assert_eq!(project.status, ProjectStatus::Planned);
    }

    #[test]
    fn test_project_status_enum() {
        let statuses = [
            ProjectStatus::Planned,
            ProjectStatus::Active,
            ProjectStatus::Paused,
            ProjectStatus::Complete,
            ProjectStatus::Archived,
        ];

        assert_eq!(statuses.len(), 5);
    }
}
