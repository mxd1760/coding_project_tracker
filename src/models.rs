//! Domain models for the project tracker application.
//!
//! This module contains the core business entities and data structures.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Represents the lifecycle status of a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectStatus {
    /// Intended for future development.
    Planned,
    /// Currently receiving development.
    Active,
    /// Intentionally on hold.
    Paused,
    /// Meets its intended goals.
    Complete,
    /// No longer actively maintained.
    Archived,
}

impl ProjectStatus {
    /// Returns all valid project statuses in order.
    pub fn all() -> [Self; 5] {
        [
            Self::Planned,
            Self::Active,
            Self::Paused,
            Self::Complete,
            Self::Archived,
        ]
    }

    /// Returns a description for this status.
    pub fn description(&self) -> &'static str {
        match self {
            Self::Planned => "Intended for future development",
            Self::Active => "Currently receiving development",
            Self::Paused => "Intentionally on hold",
            Self::Complete => "Meets its intended goals",
            Self::Archived => "No longer actively maintained",
        }
    }
}

/// An error type for project operations.
#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("Project not found")]
    NotFound { id: i64 },

    #[error(transparent)]
    Database(#[from] DbError),
}

/// Represents a software development project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    /// Unique identifier for the project.
    pub id: i64,

    /// Name of the project.
    pub name: String,

    /// Description of what the project does.
    pub description: Option<String>,

    /// Optional GitHub repository URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_url: Option<String>,

    /// Optional local project directory path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_directory: Option<String>,

    /// Current lifecycle status.
    pub status: ProjectStatus,

    /// Technologies used in the project (comma-separated).
    /// Note: For proper handling, use a separate table with foreign keys.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub technologies: String,

    /// Skills demonstrated through the project (comma-separated).
    /// Note: For proper handling, use a separate table with foreign keys.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub skills: String,

    /// Optional next action to work on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,

    /// When the project was created.
    pub created_at: chrono::DateTime<chrono::Utc>,

    /// Last time the project was modified.
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl Project {
    /// Creates a new project with placeholder data.
    pub fn new(
        name: impl Into<String>,
        description: Option<String>,
        github_url: Option<String>,
        local_directory: Option<String>,
        status: ProjectStatus,
        technologies: String,
        skills: String,
        next_action: Option<String>,
    ) -> Self {
        let now = chrono::Utc::now();

        Self {
            id: -1, // Will be assigned by database
            name: name.into(),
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

    /// Checks if the project has no meaningful content (empty name).
    pub fn is_valid(&self) -> bool {
        !self.name.is_empty()
    }
}

/// Represents an error that can occur during database operations.
#[derive(Debug, Error)]
pub enum DbError {
    #[error("Database initialization failed: {0}")]
    Initialization(String),

    #[error("Failed to execute query: {0}")]
    Query(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Represents tags (technologies or skills) with unique identifiers.
#[derive(Debug, Clone)]
pub struct Tag {
    pub id: i64,
    pub name: String,
    pub category: TagCategory,
}

/// Category of a tag (technology or skill).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagCategory {
    Technology,
    Skill,
}

impl From<TagCategory> for &'static str {
    fn from(category: TagCategory) -> Self {
        match category {
            TagCategory::Technology => "technology",
            TagCategory::Skill => "skill",
        }
    }
}

impl Tag {
    /// Creates a new tag with an auto-generated ID for the database.
    pub fn new(id: i64, name: String, category: TagCategory) -> Self {
        Self { id, name, category }
    }
}

/// Result type for project operations.
pub type ProjectResult<T> = Result<T, ProjectError>;
