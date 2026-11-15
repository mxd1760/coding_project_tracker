use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum LifecycleStatus {
    Planned,
    Active,
    Paused,
    Complete,
    Archived,
}

impl LifecycleStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            LifecycleStatus::Planned => "Planned",
            LifecycleStatus::Active => "Active",
            LifecycleStatus::Paused => "Paused",
            LifecycleStatus::Complete => "Complete",
            LifecycleStatus::Archived => "Archived",
        }
    }
    
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "Planned" => Some(LifecycleStatus::Planned),
            "Active" => Some(LifecycleStatus::Active),
            "Paused" => Some(LifecycleStatus::Paused),
            "Complete" => Some(LifecycleStatus::Complete),
            "Archived" => Some(LifecycleStatus::Archived),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Technology {
    pub id: Option<i64>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Skill {
    pub id: Option<i64>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: Option<i64>,
    pub name: String,
    pub description: String,
    pub github_url: Option<String>,
    pub local_directory: Option<String>,
    pub status: LifecycleStatus,
    pub technologies: Vec<Technology>,
    pub skills: Vec<Skill>,
    pub next_action: Option<String>,
    pub created_at: DateTime<Utc>,
    pub modified_at: DateTime<Utc>,
}

impl Project {
    pub fn new(name: String, description: String) -> Self {
        let now = Utc::now();
        Project {
            id: None,
            name,
            description,
            github_url: None,
            local_directory: None,
            status: LifecycleStatus::Planned,
            technologies: Vec::new(),
            skills: Vec::new(),
            next_action: None,
            created_at: now,
            modified_at: now,
        }
    }
    
    pub fn update_modified(&mut self) {
        self.modified_at = Utc::now();
    }
}
