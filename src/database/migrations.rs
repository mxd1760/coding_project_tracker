use crate::database::connection::Database;
use sqlite::{Connection, State};

pub fn run_migrations(db: &Database) -> Result<(), Box<dyn std::error::Error>> {
    let conn = db.connection();

    // Create projects table
    conn.execute(
        r#"
        CREATE TABLE IF NOT EXISTS projects (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            description TEXT,
            repository_url TEXT,
            local_directory TEXT,
            status TEXT NOT NULL,
            technologies TEXT, -- JSON serialized array
            skills TEXT,       -- JSON serialized array
            next_action TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )
        "#,
    )?;

    // Create technologies table
    conn.execute(
        r#"
        CREATE TABLE IF NOT EXISTS technologies (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            category TEXT NOT NULL
        )
        "#,
    )?;

    // Create skills table
    conn.execute(
        r#"
        CREATE TABLE IF NOT EXISTS skills (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL,
            category TEXT NOT NULL
        )
        "#,
    )?;

    // Create project_technologies junction table
    conn.execute(
        r#"
        CREATE TABLE IF NOT EXISTS project_technologies (
            project_id INTEGER,
            technology_id INTEGER,
            PRIMARY KEY (project_id, technology_id),
            FOREIGN KEY (project_id) REFERENCES projects (id) ON DELETE CASCADE,
            FOREIGN KEY (technology_id) REFERENCES technologies (id) ON DELETE CASCADE
        )
        "#,
    )?;

    // Create project_skills junction table
    conn.execute(
        r#"
        CREATE TABLE IF NOT EXISTS project_skills (
            project_id INTEGER,
            skill_id INTEGER,
            PRIMARY KEY (project_id, skill_id),
            FOREIGN KEY (project_id) REFERENCES projects (id) ON DELETE CASCADE,
            FOREIGN KEY (skill_id) REFERENCES skills (id) ON DELETE CASCADE
        )
        "#,
    )?;

    Ok(())
}
