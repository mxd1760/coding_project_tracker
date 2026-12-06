//! SQLite persistence. All SQL in the application lives in this module.

use crate::model::{Project, ProjectData, ProjectQuery, ProjectStatus, SortOrder, TagKind};
use chrono::{DateTime, Utc};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, Transaction, params, params_from_iter};
use std::fmt;
use std::path::{Path, PathBuf};

/// Schema migrations, applied in order. Index `i` upgrades the schema from
/// version `i` to `i + 1` (tracked in `PRAGMA user_version`).
///
/// Never edit a migration that has shipped; append a new one instead.
/// New project attributes should be added as nullable columns or columns
/// with defaults so existing rows remain valid.
const MIGRATIONS: &[&str] = &[
    // v1: initial schema
    r#"
    CREATE TABLE projects (
        id          INTEGER PRIMARY KEY,
        name        TEXT NOT NULL,
        description TEXT NOT NULL DEFAULT '',
        repo_url    TEXT,
        local_dir   TEXT,
        status      TEXT NOT NULL,
        next_action TEXT,
        created_at  TEXT NOT NULL,
        updated_at  TEXT NOT NULL
    );

    CREATE TABLE tags (
        id   INTEGER PRIMARY KEY,
        kind TEXT NOT NULL CHECK (kind IN ('technology', 'skill')),
        name TEXT NOT NULL COLLATE NOCASE,
        UNIQUE (kind, name)
    );

    CREATE TABLE project_tags (
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        tag_id     INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
        PRIMARY KEY (project_id, tag_id)
    );

    CREATE INDEX project_tags_by_tag ON project_tags(tag_id);
    "#,
    // v2: folder-style grouping ('/'-separated), e.g. "Rust/Tinkering Projects"
    r#"
    ALTER TABLE projects ADD COLUMN group_path TEXT;
    "#,
];

pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

#[derive(Debug)]
pub enum DbError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    /// The file was written by a newer version of the app; refuse to touch it.
    NewerSchema {
        found: i64,
        supported: i64,
    },
    NotFound(i64),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::Sqlite(e) => write!(f, "Database error: {e}"),
            DbError::Io(e) => write!(f, "File system error: {e}"),
            DbError::NewerSchema { found, supported } => write!(
                f,
                "The database uses schema version {found}, but this version of the app only \
                 understands up to version {supported}. It was not modified."
            ),
            DbError::NotFound(id) => write!(f, "Project {id} no longer exists."),
        }
    }
}

impl std::error::Error for DbError {}

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        DbError::Sqlite(e)
    }
}

impl From<std::io::Error> for DbError {
    fn from(e: std::io::Error) -> Self {
        DbError::Io(e)
    }
}

pub type DbResult<T> = Result<T, DbError>;

impl ToSql for ProjectStatus {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_str()))
    }
}

impl FromSql for ProjectStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let s = value.as_str()?;
        ProjectStatus::parse(s)
            .ok_or_else(|| FromSqlError::Other(format!("unknown project status {s:?}").into()))
    }
}

impl ToSql for TagKind {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_str()))
    }
}

const PROJECT_COLUMNS: &str = "p.id, p.name, p.description, p.repo_url, p.local_dir, p.status, \
                               p.next_action, p.created_at, p.updated_at, p.group_path";

pub struct Database {
    conn: Connection,
}

impl Database {
    /// Open (creating if necessary) the database at `path` and bring its schema
    /// up to date. If an existing database needs migrating, a copy is saved
    /// next to it first (`<name>.backup-v<old version>`).
    pub fn open(path: &Path) -> DbResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let version = schema_version(&conn)?;
        if version > 0 && version < SCHEMA_VERSION {
            let backup = backup_path(path, version);
            if !backup.exists() {
                conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()])?;
            }
        }
        Self::init(conn)
    }

    /// A private, throwaway database. Useful for tests.
    pub fn open_in_memory() -> DbResult<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> DbResult<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        let mut db = Database { conn };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&mut self) -> DbResult<()> {
        let version = schema_version(&self.conn)?;
        if version > SCHEMA_VERSION {
            return Err(DbError::NewerSchema {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            // Each step is atomic: either the migration and its version bump
            // both land, or neither does.
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn create_project(&mut self, data: &ProjectData) -> DbResult<Project> {
        let now = Utc::now();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO projects
                (name, description, repo_url, local_dir, status, next_action, created_at, updated_at,
                 group_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8)",
            params![
                data.name,
                data.description,
                data.repo_url,
                data.local_dir,
                data.status,
                data.next_action,
                now,
                data.group
            ],
        )?;
        let id = tx.last_insert_rowid();
        replace_tags(&tx, id, data)?;
        tx.commit()?;
        self.get_project(id)?.ok_or(DbError::NotFound(id))
    }

    pub fn get_project(&self, id: i64) -> DbResult<Option<Project>> {
        let sql = format!("SELECT {PROJECT_COLUMNS} FROM projects p WHERE p.id = ?1");
        let project = self
            .conn
            .query_row(&sql, [id], project_from_row)
            .optional()?;
        match project {
            Some(mut p) => {
                self.load_tags(&mut p)?;
                Ok(Some(p))
            }
            None => Ok(None),
        }
    }

    pub fn update_project(&mut self, id: i64, data: &ProjectData) -> DbResult<Project> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE projects
             SET name = ?1, description = ?2, repo_url = ?3, local_dir = ?4,
                 status = ?5, next_action = ?6, updated_at = ?7, group_path = ?8
             WHERE id = ?9",
            params![
                data.name,
                data.description,
                data.repo_url,
                data.local_dir,
                data.status,
                data.next_action,
                Utc::now(),
                data.group,
                id
            ],
        )?;
        if changed == 0 {
            return Err(DbError::NotFound(id));
        }
        replace_tags(&tx, id, data)?;
        tx.commit()?;
        self.get_project(id)?.ok_or(DbError::NotFound(id))
    }

    /// Mark a project as archived. Its data is kept; it can be un-archived by
    /// editing its status.
    pub fn archive_project(&mut self, id: i64) -> DbResult<Project> {
        self.set_status(id, ProjectStatus::Archived)
    }

    /// Change only a project's status.
    pub fn set_status(&mut self, id: i64, status: ProjectStatus) -> DbResult<Project> {
        let changed = self.conn.execute(
            "UPDATE projects SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status, Utc::now(), id],
        )?;
        if changed == 0 {
            return Err(DbError::NotFound(id));
        }
        self.get_project(id)?.ok_or(DbError::NotFound(id))
    }

    /// List projects matching `query`, in the requested order.
    pub fn list_projects(&self, query: &ProjectQuery) -> DbResult<Vec<Project>> {
        let mut sql = format!("SELECT {PROJECT_COLUMNS} FROM projects p WHERE 1 = 1");
        let mut args: Vec<Value> = Vec::new();

        let text = query.text.trim();
        if !text.is_empty() {
            sql.push_str(" AND (p.name LIKE ? ESCAPE '\\' OR p.description LIKE ? ESCAPE '\\')");
            let pattern = format!("%{}%", escape_like(text));
            args.push(Value::Text(pattern.clone()));
            args.push(Value::Text(pattern));
        }

        match query.status {
            Some(status) => {
                sql.push_str(" AND p.status = ?");
                args.push(Value::Text(status.as_str().into()));
            }
            None if !query.include_archived => {
                sql.push_str(" AND p.status <> ?");
                args.push(Value::Text(ProjectStatus::Archived.as_str().into()));
            }
            None => {}
        }

        for (kind, name) in [
            (TagKind::Technology, &query.technology),
            (TagKind::Skill, &query.skill),
        ] {
            if let Some(name) = name {
                sql.push_str(
                    " AND EXISTS (SELECT 1 FROM project_tags pt JOIN tags t ON t.id = pt.tag_id
                                  WHERE pt.project_id = p.id AND t.kind = ? AND t.name = ?)",
                );
                args.push(Value::Text(kind.as_str().into()));
                args.push(Value::Text(name.clone()));
            }
        }

        if let Some(group) = &query.group {
            sql.push_str(
                " AND (p.group_path = ? COLLATE NOCASE OR p.group_path LIKE ? ESCAPE '\\')",
            );
            args.push(Value::Text(group.clone()));
            args.push(Value::Text(format!("{}/%", escape_like(group))));
        }

        sql.push_str(match query.sort {
            SortOrder::Name => " ORDER BY p.name COLLATE NOCASE, p.id",
            SortOrder::LastModified => " ORDER BY p.updated_at DESC, p.id DESC",
        });

        let mut stmt = self.conn.prepare(&sql)?;
        let mut projects = stmt
            .query_map(params_from_iter(args), project_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        for p in &mut projects {
            self.load_tags(p)?;
        }
        Ok(projects)
    }

    /// All tag names of `kind` that are attached to at least one project, sorted.
    pub fn list_tags(&self, kind: TagKind) -> DbResult<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT name FROM tags WHERE kind = ?1 ORDER BY name COLLATE NOCASE")?;
        let names = stmt
            .query_map([kind], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(names)
    }

    /// Distinct group paths in use, sorted (without their ancestors; see
    /// [`crate::model::groups_with_ancestors`]).
    pub fn list_groups(&self) -> DbResult<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT group_path FROM projects WHERE group_path IS NOT NULL
             ORDER BY group_path COLLATE NOCASE",
        )?;
        let groups = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(groups)
    }

    fn load_tags(&self, project: &mut Project) -> DbResult<()> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT t.kind, t.name FROM project_tags pt JOIN tags t ON t.id = pt.tag_id
             WHERE pt.project_id = ?1 ORDER BY t.name COLLATE NOCASE",
        )?;
        let mut rows = stmt.query([project.id])?;
        project.technologies.clear();
        project.skills.clear();
        while let Some(row) = rows.next()? {
            let kind: String = row.get(0)?;
            let name: String = row.get(1)?;
            if kind == TagKind::Technology.as_str() {
                project.technologies.push(name);
            } else {
                project.skills.push(name);
            }
        }
        Ok(())
    }
}

fn schema_version(conn: &Connection) -> DbResult<i64> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

fn backup_path(path: &Path, version: i64) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".backup-v{version}"));
    path.with_file_name(name)
}

fn project_from_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        repo_url: row.get(3)?,
        local_dir: row.get(4)?,
        status: row.get(5)?,
        next_action: row.get(6)?,
        created_at: row.get::<_, DateTime<Utc>>(7)?,
        updated_at: row.get::<_, DateTime<Utc>>(8)?,
        group: row.get(9)?,
        technologies: Vec::new(),
        skills: Vec::new(),
    })
}

/// Replace a project's technology and skill tags, creating tags as needed and
/// removing tags no project uses any more.
fn replace_tags(tx: &Transaction<'_>, project_id: i64, data: &ProjectData) -> DbResult<()> {
    tx.execute(
        "DELETE FROM project_tags WHERE project_id = ?1",
        [project_id],
    )?;
    for (kind, names) in [
        (TagKind::Technology, &data.technologies),
        (TagKind::Skill, &data.skills),
    ] {
        for name in names {
            tx.execute(
                "INSERT INTO tags (kind, name) VALUES (?1, ?2) ON CONFLICT (kind, name) DO NOTHING",
                params![kind, name],
            )?;
            let tag_id: i64 = tx.query_row(
                "SELECT id FROM tags WHERE kind = ?1 AND name = ?2",
                params![kind, name],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO project_tags (project_id, tag_id) VALUES (?1, ?2)",
                [project_id, tag_id],
            )?;
        }
    }
    tx.execute(
        "DELETE FROM tags WHERE id NOT IN (SELECT tag_id FROM project_tags)",
        [],
    )?;
    Ok(())
}

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProjectForm;

    fn data(name: &str, techs: &[&str], skills: &[&str]) -> ProjectData {
        ProjectData {
            technologies: techs.iter().map(|s| s.to_string()).collect(),
            skills: skills.iter().map(|s| s.to_string()).collect(),
            ..ProjectData::named(name)
        }
    }

    fn names(projects: &[Project]) -> Vec<&str> {
        projects.iter().map(|p| p.name.as_str()).collect()
    }

    fn all() -> ProjectQuery {
        ProjectQuery {
            include_archived: true,
            ..Default::default()
        }
    }

    #[test]
    fn create_and_retrieve_project() {
        let mut db = Database::open_in_memory().unwrap();
        let input = ProjectData {
            name: "Tracker".into(),
            description: "Portfolio tool".into(),
            repo_url: Some("https://github.com/me/tracker".into()),
            local_dir: Some("C:\\code\\tracker".into()),
            group: Some("Rust/Tools".into()),
            status: ProjectStatus::Active,
            technologies: vec!["Rust".into(), "SQLite".into()],
            skills: vec!["GUI design".into()],
            next_action: Some("Add tests".into()),
        };
        let created = db.create_project(&input).unwrap();
        assert_eq!(ProjectData::from(&created), input);
        assert_eq!(created.created_at, created.updated_at);

        let fetched = db.get_project(created.id).unwrap().unwrap();
        assert_eq!(fetched, created);
        assert!(db.get_project(created.id + 100).unwrap().is_none());
    }

    #[test]
    fn update_project_changes_fields_and_tags() {
        let mut db = Database::open_in_memory().unwrap();
        let p = db
            .create_project(&data("Old", &["Rust", "C"], &["Testing"]))
            .unwrap();

        let mut changed = ProjectData::from(&p);
        changed.name = "New".into();
        changed.status = ProjectStatus::Paused;
        changed.technologies = vec!["Rust".into(), "egui".into()];
        changed.skills = vec![];
        changed.next_action = Some("Ship it".into());
        let updated = db.update_project(p.id, &changed).unwrap();

        assert_eq!(updated.id, p.id);
        assert_eq!(updated.name, "New");
        assert_eq!(updated.status, ProjectStatus::Paused);
        assert_eq!(updated.technologies, vec!["egui", "Rust"]);
        assert!(updated.skills.is_empty());
        assert_eq!(updated.created_at, p.created_at);
        assert!(updated.updated_at >= p.updated_at);

        // Tags no longer used by any project are cleaned up.
        assert_eq!(
            db.list_tags(TagKind::Technology).unwrap(),
            vec!["egui", "Rust"]
        );
        assert!(db.list_tags(TagKind::Skill).unwrap().is_empty());
    }

    #[test]
    fn updating_missing_project_is_an_error() {
        let mut db = Database::open_in_memory().unwrap();
        assert!(matches!(
            db.update_project(42, &data("X", &[], &[])),
            Err(DbError::NotFound(42))
        ));
        assert!(matches!(db.archive_project(42), Err(DbError::NotFound(42))));
    }

    #[test]
    fn archive_project_keeps_data_and_hides_by_default() {
        let mut db = Database::open_in_memory().unwrap();
        let p = db
            .create_project(&data("Old thing", &["Perl"], &[]))
            .unwrap();
        db.create_project(&data("Current", &[], &[])).unwrap();

        let archived = db.archive_project(p.id).unwrap();
        assert_eq!(archived.status, ProjectStatus::Archived);
        assert_eq!(archived.technologies, vec!["Perl"]);

        assert_eq!(
            names(&db.list_projects(&ProjectQuery::default()).unwrap()),
            vec!["Current"]
        );
        let only_archived = ProjectQuery {
            status: Some(ProjectStatus::Archived),
            ..Default::default()
        };
        assert_eq!(
            names(&db.list_projects(&only_archived).unwrap()),
            vec!["Old thing"]
        );
        assert_eq!(db.list_projects(&all()).unwrap().len(), 2);
    }

    #[test]
    fn multiple_projects_share_tags_and_kinds_are_distinct() {
        let mut db = Database::open_in_memory().unwrap();
        let a = db
            .create_project(&data(
                "A",
                &["Rust", "SQLite"],
                &["Systems programming", "Testing"],
            ))
            .unwrap();
        // Different capitalization maps to the same shared tag.
        let b = db
            .create_project(&data("B", &["rust"], &["Testing"]))
            .unwrap();
        // Same name can exist as both a technology and a skill.
        db.create_project(&data("C", &["Testing"], &[])).unwrap();

        assert_eq!(a.technologies, vec!["Rust", "SQLite"]);
        assert_eq!(a.skills, vec!["Systems programming", "Testing"]);
        assert_eq!(b.technologies, vec!["Rust"]);
        assert_eq!(
            db.list_tags(TagKind::Technology).unwrap(),
            vec!["Rust", "SQLite", "Testing"]
        );
        assert_eq!(
            db.list_tags(TagKind::Skill).unwrap(),
            vec!["Systems programming", "Testing"]
        );
    }

    #[test]
    fn search_filter_and_sort() {
        let mut db = Database::open_in_memory().unwrap();
        let mut make = |name: &str, desc: &str, status, techs: &[&str], skills: &[&str]| {
            let mut d = data(name, techs, skills);
            d.description = desc.into();
            d.status = status;
            let p = db.create_project(&d).unwrap();
            // Make last-modified ordering deterministic.
            std::thread::sleep(std::time::Duration::from_millis(5));
            p
        };
        make(
            "zeta engine",
            "A game engine",
            ProjectStatus::Active,
            &["Rust"],
            &["Graphics"],
        );
        make(
            "Alpha site",
            "Personal website",
            ProjectStatus::Planned,
            &["HTML"],
            &["Web design"],
        );
        make(
            "beta CLI",
            "Command-line tool for 100% fun",
            ProjectStatus::Paused,
            &["Rust"],
            &["CLI design"],
        );
        make(
            "Gamma",
            "Old game",
            ProjectStatus::Archived,
            &["Rust"],
            &["Graphics"],
        );

        let q = |f: &dyn Fn(&mut ProjectQuery)| {
            let mut query = all();
            f(&mut query);
            query
        };
        let run = |query: ProjectQuery| -> Vec<String> {
            db.list_projects(&query)
                .unwrap()
                .into_iter()
                .map(|p| p.name)
                .collect()
        };

        // Sorting
        assert_eq!(
            run(q(&|q| q.sort = SortOrder::Name)),
            vec!["Alpha site", "beta CLI", "Gamma", "zeta engine"]
        );
        assert_eq!(
            run(q(&|q| q.sort = SortOrder::LastModified)),
            vec!["Gamma", "beta CLI", "Alpha site", "zeta engine"]
        );

        // Text search: name or description, case-insensitive.
        let by_name = |text: &str| {
            run(q(&|q| {
                q.text = text.into();
                q.sort = SortOrder::Name;
            }))
        };
        assert_eq!(by_name("GAME"), vec!["Gamma", "zeta engine"]);
        assert_eq!(by_name("website"), vec!["Alpha site"]);
        // LIKE wildcards in the search text are matched literally.
        assert_eq!(by_name("100%"), vec!["beta CLI"]);
        assert!(by_name("_").is_empty());

        // Status filter
        assert_eq!(
            run(q(&|q| q.status = Some(ProjectStatus::Paused))),
            vec!["beta CLI"]
        );

        // Tag filters, alone and combined with others.
        let sorted = |f: &dyn Fn(&mut ProjectQuery)| {
            run(q(&|q| {
                q.sort = SortOrder::Name;
                f(q);
            }))
        };
        assert_eq!(
            sorted(&|q| q.technology = Some("rust".into())),
            vec!["beta CLI", "Gamma", "zeta engine"]
        );
        assert_eq!(
            sorted(&|q| q.skill = Some("Graphics".into())),
            vec!["Gamma", "zeta engine"]
        );
        assert_eq!(
            sorted(&|q| {
                q.technology = Some("Rust".into());
                q.skill = Some("Graphics".into());
                q.include_archived = false;
            }),
            vec!["zeta engine"]
        );
        assert!(sorted(&|q| q.technology = Some("Graphics".into())).is_empty());
    }

    #[test]
    fn data_persists_across_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("projects.db");

        let id = {
            let mut db = Database::open(&path).unwrap();
            let form = ProjectForm {
                name: "Persistent".into(),
                technologies: "Rust".into(),
                skills: "Persistence".into(),
                status: Some(ProjectStatus::Active),
                ..Default::default()
            };
            db.create_project(&form.validate().unwrap()).unwrap().id
        };

        let mut db = Database::open(&path).unwrap();
        let p = db.get_project(id).unwrap().unwrap();
        assert_eq!(p.name, "Persistent");
        assert_eq!(p.status, ProjectStatus::Active);
        assert_eq!(p.technologies, vec!["Rust"]);
        assert_eq!(p.skills, vec!["Persistence"]);
        db.archive_project(id).unwrap();
        drop(db);

        let db = Database::open(&path).unwrap();
        assert_eq!(
            db.get_project(id).unwrap().unwrap().status,
            ProjectStatus::Archived
        );
    }

    #[test]
    fn refuses_database_from_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        assert!(matches!(
            Database::open(&path),
            Err(DbError::NewerSchema { .. })
        ));
        // Untouched.
        let conn = Connection::open(&path).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION + 1);
    }

    #[test]
    fn group_filter_matches_group_and_descendants() {
        let mut db = Database::open_in_memory().unwrap();
        for (name, group) in [
            ("a", Some("Rust")),
            ("b", Some("rust/Tinkering")),
            ("c", Some("Rust/Tinkering/Deep")),
            ("d", Some("Rustacean")),
            ("e", Some("Ru_t")),
            ("f", None),
        ] {
            let mut d = data(name, &[], &[]);
            d.group = group.map(Into::into);
            db.create_project(&d).unwrap();
        }
        let in_group = |g: &str| {
            let q = ProjectQuery {
                group: Some(g.into()),
                sort: SortOrder::Name,
                ..Default::default()
            };
            db.list_projects(&q)
                .unwrap()
                .into_iter()
                .map(|p| p.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(in_group("Rust"), vec!["a", "b", "c"]);
        assert_eq!(in_group("Rust/Tinkering"), vec!["b", "c"]);
        assert_eq!(in_group("Ru_t"), vec!["e"]);
        assert_eq!(
            db.list_groups().unwrap(),
            vec!["Ru_t", "Rust", "rust/Tinkering", "Rust/Tinkering/Deep", "Rustacean"]
        );
    }

    #[test]
    fn set_status_changes_only_status() {
        let mut db = Database::open_in_memory().unwrap();
        let mut d = data("Imported", &["Rust"], &[]);
        d.status = ProjectStatus::Unset;
        let p = db.create_project(&d).unwrap();
        let q = ProjectQuery {
            status: Some(ProjectStatus::Unset),
            ..Default::default()
        };
        assert_eq!(db.list_projects(&q).unwrap().len(), 1);
        let updated = db.set_status(p.id, ProjectStatus::Active).unwrap();
        assert_eq!(updated.status, ProjectStatus::Active);
        assert_eq!(updated.technologies, vec!["Rust"]);
        assert!(db.list_projects(&q).unwrap().is_empty());
    }

    #[test]
    fn migrating_v1_database_keeps_data_and_makes_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO projects (name, status, created_at, updated_at)
                 VALUES ('Old', 'active', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        assert_eq!(schema_version(&db.conn).unwrap(), SCHEMA_VERSION);
        assert!(backup_path(&path, 1).exists());
        let all = db.list_projects(&all()).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Old");
        assert_eq!(all[0].status, ProjectStatus::Active);
        assert_eq!(all[0].group, None);
    }

    #[test]
    fn reopening_current_database_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.db");
        Database::open(&path).unwrap();
        let db = Database::open(&path).unwrap();
        assert_eq!(schema_version(&db.conn).unwrap(), SCHEMA_VERSION);
        // No backup is made when no migration is needed.
        assert!(!backup_path(&path, SCHEMA_VERSION).exists());
    }
}
