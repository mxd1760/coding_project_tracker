//! Database access layer for project tracker

use crate::models::project::{Project, ProjectStatus};
use rusqlite::{Connection, Result as SqliteResult, params};
use serde_json;
use time::OffsetDateTime;
use std::path::Path;

pub struct Database {
    connection: Connection,
}

impl Database {
    /// Creates a new database instance
    pub fn new(db_path: &str) -> SqliteResult<Self> {
        let connection = Connection::open(db_path)?;
        let db = Self { connection };
        db.init_schema()?;
        Ok(db)
    }

    /// Initializes the database schema
    fn init_schema(&self) -> SqliteResult<()> {
        self.connection.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS projects (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                description TEXT NOT NULL,
                github_url TEXT,
                local_directory TEXT,
                status TEXT NOT NULL,
                technologies TEXT NOT NULL,
                skills TEXT NOT NULL,
                next_action TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            "#,
        )?;
        
        Ok(())
    }

    /// Saves a project to the database
    pub fn save_project(&self, project: &Project) -> SqliteResult<u64> {
        if let Some(id) = project.id {
            // Update existing project
            self.update_project(project)?;
            Ok(id)
        } else {
            // Insert new project
            self.insert_project(project)
        }
    }

    /// Inserts a new project into the database
    fn insert_project(&self, project: &Project) -> SqliteResult<u64> {
        let technologies_json = serde_json::to_string(&project.technologies).unwrap_or_default();
        let skills_json = serde_json::to_string(&project.skills).unwrap_or_default();
        
        let created_at = project.created_at.to_string();
        let updated_at = project.updated_at.to_string();

        let mut stmt = self.connection.prepare(
            r#"
            INSERT INTO projects 
            (name, description, github_url, local_directory, status, technologies, skills, next_action, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            RETURNING id
            "#,
        )?;

        let id: u64 = stmt.query_row(
            params![
                project.name,
                project.description,
                project.github_url.as_deref(),
                project.local_directory.as_deref(),
                project.status.to_string(),
                technologies_json,
                skills_json,
                project.next_action.as_deref(),
                created_at,
                updated_at
            ],
            |row| row.get(0)
        )?;

        Ok(id)
    }

    /// Updates an existing project in the database
    fn update_project(&self, project: &Project) -> SqliteResult<()> {
        let technologies_json = serde_json::to_string(&project.technologies).unwrap_or_default();
        let skills_json = serde_json::to_string(&project.skills).unwrap_or_default();
        
        let updated_at = project.updated_at.to_string();

        self.connection.execute(
            r#"
            UPDATE projects 
            SET name = ?1, description = ?2, github_url = ?3, local_directory = ?4, 
                status = ?5, technologies = ?6, skills = ?7, next_action = ?8, updated_at = ?9
            WHERE id = ?10
            "#,
            params![
                project.name,
                project.description,
                project.github_url.as_deref(),
                project.local_directory.as_deref(),
                project.status.to_string(),
                technologies_json,
                skills_json,
                project.next_action.as_deref(),
                updated_at,
                project.id.unwrap_or(0)
            ]
        )?;

        Ok(())
    }