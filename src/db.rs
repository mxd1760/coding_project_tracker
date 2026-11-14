//! Database operations and SQLite wrapper.
//!
//! This module handles all database interactions using rusqlite.

use crate::models::{DbError, Project, ProjectResult, Tag, TagCategory};
use rusqlite::{Connection, OptionalExtension, Row, Statement};
use std::path::Path;

/// Database manager for the project tracker.
pub struct Database {
    conn: Connection,
}

impl Database {
    /// Creates and opens a new database at the specified path.
    /// Initializes schema if needed.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self,Box<dyn std::error::Error>> {
        let conn = Connection::open(path.as_ref()).map_err(|arg0: rusqlite::Error| DbError::Io(std::io::Error::other(arg0.to_string())))?;
        
        // Initialize schema
        Self::init_schema(&conn)?;
        
        Ok(Self { conn })
    }

    /// Initializes the database schema.
    fn init_schema(conn: &Connection) -> Result<(), Box<dyn std::error::Error>> {
        const VERSION: &str = "1";

        // Create tags table for unique technologies and skills
        conn.execute(
            r#"
            CREATE TABLE IF NOT EXISTS tags (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT UNIQUE NOT NULL,
                category TEXT NOT NULL CHECK(category IN ('technology', 'skill'))
            )
            "#,
            [],
        )?;

        // Create projects table with foreign key to tags
        conn.execute(
            r#"
            CREATE TABLE IF NOT EXISTS projects (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                description TEXT,
                github_url TEXT,
                local_directory TEXT,
                status TEXT NOT NULL,
                technologies TEXT,
                skills TEXT,
                next_action TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )
            "#,
            [],
        )?;

        // Create a junction table for many-to-many relationship between projects and tags
        conn.execute(
            r#"
            CREATE TABLE IF NOT EXISTS project_tags (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id INTEGER NOT NULL,
                tag_id INTEGER NOT NULL,
                FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE,
                FOREIGN KEY (tag_id) REFERENCES tags(id) ON DELETE CASCADE,
                UNIQUE(project_id, tag_id)
            )
            "#,
            [],
        )?;

        // Create indexes for performance
        conn.execute(
            r#"
            CREATE INDEX IF NOT EXISTS idx_projects_status ON projects(status)
            "#,
            [],
        )?;

        conn.execute(
            r#"
            CREATE INDEX IF NOT EXISTS idx_projects_name ON projects(name)
            "#,
            [],
        )?;

        // Store version for future migrations (optional extension)
        conn.execute(
            &format!(
                "CREATE TABLE IF NOT EXISTS schema_versions (\n\
                 version TEXT PRIMARY KEY,\n\
                 applied_at TEXT NOT NULL\n\
                )",
            ),
            [],
        )?;

        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO schema_versions (version, applied_at) VALUES ('{}', 'now')",
                VERSION,
            ),
            [],
        )?;

        Ok(())
    }

    /// Opens an existing database or creates a new one.
    pub fn open_or_create<P: AsRef<Path>>(path: P) -> Result<Self, Box<dyn std::error::Error>> {
        // Check if schema exists before opening
        let path_str = path.as_ref().to_string_lossy().to_string();
        let version_path = path.as_ref().with_file_name(".schema_version");
        
        if !version_path.exists() {
            // Schema doesn't exist, create fresh database
            Self::open(path)
        } else {
            Self::open(path)
        }
    }

    /// Returns a read-only database connection.
    pub fn read_connection(&self) -> Connection {
        self.conn
    }

    /// Returns the underlying database connection.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Retrieves all projects, sorted by name.
    pub fn list_all_projects(&self) -> ProjectResult<Vec<Project>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, description, github_url, local_directory, status, \
                  technologies, skills, next_action, created_at, updated_at \
                  FROM projects ORDER BY name ASC",
            )?
            .optional()?;

        let rows = stmt.query_map([], |row| {
            Ok(Project::from_row(row))
        })?;

        let projects: Vec<Project> = rows.collect();
        Ok(projects)
    }

    /// Retrieves all projects filtered by status.
    pub fn list_projects_by_status(&self, status: &str) -> ProjectResult<Vec<Project>> {
        let stmt = self.conn.prepare(
            "SELECT id, name, description, github_url, local_directory, status, \
              technologies, skills, next_action, created_at, updated_at \
              FROM projects WHERE status = ? ORDER BY name ASC",
        )?;

        let rows = stmt.query_map([status], |row| {
            Project::from_row(row)
        })?;

        let projects: Vec<Project> = rows.collect();
        Ok(projects)
    }

    /// Retrieves a single project by ID.
    pub fn get_project(&self, id: i64) -> ProjectResult<Project> {
        self.conn
            .query_row(
                "SELECT id, name, description, github_url, local_directory, status, \
                  technologies, skills, next_action, created_at, updated_at \
                  FROM projects WHERE id = ?",
                [id],
                |row| Project::from_row(row),
            )
            .map_err(|e| {
                if e.is_sqlite_error() && e.code().unwrap_or_default() == rusqlite::ErrorCode::NotFound {
                    DbError::Query(format!("Project with id {} not found", id))
                } else {
                    DbError::Query(e.to_string())
                }
            })
    }

    /// Retrieves the last modified timestamp for a project.
    pub fn get_project_last_modified(&self, id: i64) -> Result<String, DbError> {
        let stmt = self.conn.prepare(
            "SELECT updated_at FROM projects WHERE id = ? AND status != 'Archived' ORDER BY updated_at DESC LIMIT 1",
        )?;

        match stmt.query_map([id], |row| row.get::<_, String>(0))? {
            Ok(mut rows) => {
                if let Some(Some(date)) = rows.next() {
                    Ok(date)
                } else {
                    Ok("never".to_string())
                }
            }
            Err(_) => Ok("never".to_string()),
        }
    }

    /// Creates a new project.
    pub fn create_project(&self, project: &Project) -> ProjectResult<Project> {
        let insert_sql = r#"
            INSERT INTO projects (
                name, description, github_url, local_directory, status, 
                technologies, skills, next_action, created_at, updated_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#;

        let mut stmt = self.conn.prepare(insert_sql)?;

        let result: Project = stmt
            .query_map(
                [
                    &project.name,
                    project.description.as_deref(),
                    project.github_url.as_deref(),
                    project.local_directory.as_deref(),
                    project.status.to_string().as_str(),
                    project.technologies.as_str(),
                    project.skills.as_str(),
                    project.next_action.as_deref(),
                    project.created_at.to_rfc3339(),
                    project.updated_at.to_rfc3339(),
                ],
                |row| Project::from_row(row),
            )?
            .next()
            .unwrap()
            .map_err(|e| match e {
                rusqlite::Error::BadRequest => DbError::Query(format!("Empty result set for project creation")),
                other => DbError::Query(other.to_string()),
            })?;

        Ok(result)
    }

    /// Updates an existing project.
    pub fn update_project(&self, project: &Project) -> ProjectResult<Project> {
        let sql = r#"
            UPDATE projects SET 
                name = ?, description = ?, github_url = ?, local_directory = ?, 
                status = ?, technologies = ?, skills = ?, next_action = ?, updated_at = ?
            WHERE id = ?
            "#;

        let mut stmt = self.conn.prepare(sql)?;

        let result: Project = stmt
            .query_map(
                [
                    &project.name,
                    project.description.as_deref(),
                    project.github_url.as_deref(),
                    project.local_directory.as_deref(),
                    project.status.to_string().as_str(),
                    project.technologies.as_str(),
                    project.skills.as_str(),
                    project.next_action.as_deref(),
                    project.updated_at.to_rfc3339(),
                    project.id,
                ],
                |row| Project::from_row(row),
            )?
            .next()
            .unwrap()
            .map_err(|e| match e {
                rusqlite::Error::BadRequest => DbError::Query(format!("Empty result set for project update")),
                other => DbError::Query(other.to_string()),
            })?;

        Ok(result)
    }

    /// Archives a project.
    pub fn archive_project(&self, id: i64) -> ProjectResult<Project> {
        let now = chrono::Utc::now();

        let sql = r#"
            UPDATE projects SET 
                status = ?, updated_at = ?
            WHERE id = ?
            "#;

        let mut stmt = self.conn.prepare(sql)?;

        let result: Project = stmt
            .query_map(
                [ProjectStatus::Archived.to_string().as_str(), 
                 now.to_rfc3339(), 
                 id],
                |row| Project::from_row(row),
            )?
            .next()
            .unwrap()
            .map_err(|e| match e {
                rusqlite::Error::BadRequest => DbError::Query(format!("Project with id {} not found", id)),
                other => DbError::Query(other.to_string()),
            })?;

        Ok(result)
    }

    /// Searches for projects by name or description.
    pub fn search_projects(&self, query: &str) -> ProjectResult<Vec<Project>> {
        let escaped = rusqlite::params::escape(query);
        
        let stmt = self.conn.prepare(
            &format!(
                "SELECT id, name, description, github_url, local_directory, status, \
                  technologies, skills, next_action, created_at, updated_at \
                  FROM projects WHERE \
                  (name LIKE ? OR COALESCE(description, '') LIKE ?) \
                  ORDER BY name ASC"
            ),
        )?;

        let rows = stmt.query_map([&escaped, &format!("{}%", escaped)], |row| {
            Project::from_row(row)
        })?;

        let projects: Vec<Project> = rows.collect();
        Ok(projects)
    }

    /// Searches for projects by technology (from technologies JSON column).
    pub fn search_by_technology(&self, technology: &str) -> ProjectResult<Vec<Project>> {
        let escaped = rusqlite::params::escape(format!("%{technology}%"));
        
        let stmt = self.conn.prepare(
            "SELECT id, name, description, github_url, local_directory, status, \
              technologies, skills, next_action, created_at, updated_at \
              FROM projects WHERE technologies LIKE ? ORDER BY name ASC",
        )?;

        let rows = stmt.query_map([&escaped], |row| {
            Project::from_row(row)
        })?;

        let projects: Vec<Project> = rows.collect();
        Ok(projects)
    }

    /// Searches for projects by skill (from skills JSON column).
    pub fn search_by_skill(&self, skill: &str) -> ProjectResult<Vec<Project>> {
        let escaped = rusqlite::params::escape(format!("%{skill}%"));
        
        let stmt = self.conn.prepare(
            "SELECT id, name, description, github_url, local_directory, status, \
              technologies, skills, next_action, created_at, updated_at \
              FROM projects WHERE skills LIKE ? ORDER BY name ASC",
        )?;

        let rows = stmt.query_map([&escaped], |row| {
            Project::from_row(row)
        })?;

        let projects: Vec<Project> = rows.collect();
        Ok(projects)
    }

    /// Adds a tag to the database if it doesn't exist.
    pub fn ensure_tag(&self, name: &str, category: TagCategory) -> Result<Tag, DbError> {
        let mut stmt = self.conn.execute(
            "INSERT OR IGNORE INTO tags (name, category) VALUES (?, ?)",
            [name, category.into()],
        )?;

        let id = Self::fetch_last_inserted_row_id(&self.conn)?;

        Ok(Tag::new(id, name.to_string(), category))
    }

    /// Fetches the last inserted row ID.
    fn fetch_last_inserted_row_id(conn: &Connection) -> rusqlite::Result<i64> {
        Ok(conn.last_insert_rowid())
    }

    /// Deletes a project by its ID.
    pub fn delete_project(&self, id: i64) -> ProjectResult<()> {
        let mut stmt = self.conn.prepare(
            "DELETE FROM projects WHERE id = ?",
        ).unwrap();

        stmt.execute([id]).unwrap();
        Ok(())
    }

    /// Adds a tag to a project using the junction table.
    pub fn add_tag_to_project(&self, project_id: i64, tag_name: &str, category: TagCategory) -> Result<Tag, DbError> {
        // First ensure the tag exists in the tags table
        let tag = self.ensure_tag(tag_name, category)?;

        // Check if the tag is already associated with this project
        let mut check_stmt = self.conn.prepare(
            "SELECT COUNT(*) FROM project_tags WHERE project_id = ? AND tag_id = ?",
        )?;

        let existing_count: i64 = check_stmt.query_row([project_id, tag.id], |row| {
            row.get::<_, i64>(0)
        })?;

        if existing_count > 0 {
            return Ok(tag); // Tag already associated
        }

        // Insert the relationship into the junction table
        let mut stmt = self.conn.execute(
            "INSERT INTO project_tags (project_id, tag_id) VALUES (?, ?)",
            [project_id, tag.id],
        )?;

        let new_row_id: i64 = Self::fetch_last_inserted_row_id(&self.conn)?;
        Ok(Tag::new(new_row_id, tag_name.to_string(), category))
    }

    /// Removes a tag from a project using the junction table.
    pub fn remove_tag_from_project(&self, project_id: i64, tag_name: &str) -> Result<(), DbError> {
        // Find the tag in the tags table
        let mut stmt = self.conn.prepare(
            "SELECT id FROM tags WHERE name = ? AND (category IN ('technology', 'skill') OR category IS NULL)",
        )?;

        let tags: Vec<Tag> = stmt.query_map([tag_name], |row| {
            Ok(Tag::from_row(row))
        })?.collect::<Result<_, _>>()?;

        if tags.is_empty() {
            return Err(DbError::Query(format!("Tag '{}' not found", tag_name)));
        }

        // Remove relationships from the junction table for all matching tags (in case of duplicates)
        for tag in &tags {
            let mut stmt = self.conn.prepare(
                "DELETE FROM project_tags WHERE project_id = ? AND tag_id = ?",
            )?;

            stmt.execute([project_id, tag.id])?;
        }

        Ok(())
    }
}