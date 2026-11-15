use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub id: Option<u64>,
    pub name: String,
    pub category: String, // e.g., "Programming", "Design", "DevOps"
}

impl Skill {
    pub fn new(name: String, category: String) -> Self {
        Self {
            id: None,
            name,
            category,
        }
    }
}
