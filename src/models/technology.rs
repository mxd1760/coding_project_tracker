use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Technology {
    pub id: Option<u64>,
    pub name: String,
    pub category: String, // e.g., "Language", "Framework", "Tool"
}

impl Technology {
    pub fn new(name: String, category: String) -> Self {
        Self {
            id: None,
            name,
            category,
        }
    }
}
