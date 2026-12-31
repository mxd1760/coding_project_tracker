//! SQLite persistence. All SQL in the application lives in this module.

use crate::model::{
    DUPLICATE_LABEL, Ownership, Project, ProjectData, ProjectQuery, ProjectStatus, Purpose,
    SortOrder, TagKind,
};
use crate::watch::WatchedFolder;
use chrono::{DateTime, Utc};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, Transaction, params, params_from_iter};
use std::collections::{HashMap, HashSet};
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
    // v3: command that runs the project from its local directory
    r#"
    ALTER TABLE projects ADD COLUMN run_command TEXT;
    "#,
    // v4: programs the user runs regularly
    r#"
    ALTER TABLE projects ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;
    "#,
    // v5: tags gain a third kind, "label". The v1 CHECK only allowed technology
    // and skill, and SQLite can't alter a CHECK, so the table is rebuilt (ids
    // kept, so project_tags stays valid). Kinds are now checked in Rust only.
    r#"
    CREATE TABLE tags_v5 (
        id   INTEGER PRIMARY KEY,
        kind TEXT NOT NULL,
        name TEXT NOT NULL COLLATE NOCASE,
        UNIQUE (kind, name)
    );
    INSERT INTO tags_v5 (id, kind, name) SELECT id, kind, name FROM tags;
    DROP TABLE tags;
    ALTER TABLE tags_v5 RENAME TO tags;
    "#,
    // v6: a project's purpose (showcase / workshop / undecided), and the
    // statuses "tutorial" and "experiment" become labels of the same name.
    // Those projects become Archived (still hidden by default, as before)
    // and Workshop. `updated_at` is left alone: nothing about them changed.
    r#"
    ALTER TABLE projects ADD COLUMN purpose TEXT NOT NULL DEFAULT 'undecided';
    INSERT OR IGNORE INTO tags (kind, name)
        SELECT DISTINCT 'label', status FROM projects WHERE status IN ('tutorial', 'experiment');
    INSERT OR IGNORE INTO project_tags (project_id, tag_id)
        SELECT p.id, t.id FROM projects p
        JOIN tags t ON t.kind = 'label' AND t.name = p.status
        WHERE p.status IN ('tutorial', 'experiment');
    UPDATE projects SET status = 'archived', purpose = 'workshop'
        WHERE status IN ('tutorial', 'experiment');
    "#,
    // v7: the editor "Open in editor" uses: a known editor's key (see
    // `launch::Editor`) or a custom command line. NULL picks one automatically.
    r#"
    ALTER TABLE projects ADD COLUMN editor TEXT;
    "#,
    // v8: your own project, or someone else's you contribute to.
    r#"
    ALTER TABLE projects ADD COLUMN ownership TEXT NOT NULL DEFAULT 'mine';
    "#,
    // v9: folders checked for new projects (the inbox), and inbox entries the
    // user dismissed (keyed by `import::dir_key`) so they don't come back.
    r#"
    CREATE TABLE watched_folders (
        path            TEXT PRIMARY KEY,
        scan_at_startup INTEGER NOT NULL DEFAULT 0,
        group_prefix    TEXT,
        last_scanned    TEXT
    );
    CREATE TABLE dismissed_paths (
        path_key     TEXT PRIMARY KEY,
        dismissed_at TEXT NOT NULL
    );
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
    /// A schema migration failed a consistency check and was rolled back.
    Migration(String),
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
            DbError::Migration(e) => write!(f, "Could not upgrade the database: {e}"),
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

impl ToSql for Purpose {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_str()))
    }
}

impl FromSql for Purpose {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let s = value.as_str()?;
        // Written by a newer version of the app: treat as not decided.
        Ok(Purpose::parse(s).unwrap_or_default())
    }
}

impl ToSql for Ownership {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_str()))
    }
}

impl FromSql for Ownership {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Ok(Ownership::parse(value.as_str()?).unwrap_or_default())
    }
}

const PROJECT_COLUMNS: &str = "p.id, p.name, p.description, p.repo_url, p.local_dir, p.status, \
                               p.next_action, p.created_at, p.updated_at, p.group_path, \
                               p.run_command, p.favorite, p.purpose, p.editor, p.ownership";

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
        // Foreign keys stay off while migrating: rebuilding a table (v5) means
        // dropping it, which with them on would cascade-delete its links.
        // Each step is checked with `foreign_key_check` instead.
        conn.pragma_update(None, "foreign_keys", false)?;
        let mut db = Database { conn };
        db.migrate()?;
        db.conn.pragma_update(None, "foreign_keys", true)?;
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
            let broken: Option<String> = tx
                .query_row("PRAGMA foreign_key_check", [], |r| r.get(0))
                .optional()?;
            if let Some(table) = broken {
                return Err(DbError::Migration(format!(
                    "step {} left broken references in {table}; nothing was changed",
                    i + 1
                )));
            }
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
                 group_path, run_command, editor)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10)",
            params![
                data.name,
                data.description,
                data.repo_url,
                data.local_dir,
                data.status,
                data.next_action,
                now,
                data.group,
                data.run_command,
                data.editor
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
        update_in(&tx, id, data, Utc::now())?;
        tx.commit()?;
        self.get_project(id)?.ok_or(DbError::NotFound(id))
    }

    /// Mark a project as archived. Its data is kept; it can be un-archived by
    /// editing its status.
    pub fn archive_project(&mut self, id: i64) -> DbResult<Project> {
        self.set_status(id, ProjectStatus::Archived)
    }

    /// Remove projects for good, with their tag links (tags no other project
    /// uses go too). Folders on disk are not touched. All or nothing; returns
    /// how many were deleted.
    pub fn delete_projects(&mut self, ids: &[i64]) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let mut n = 0;
        for &id in ids {
            tx.execute("DELETE FROM project_tags WHERE project_id = ?1", [id])?;
            n += tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
        }
        delete_unused_tags(&tx)?;
        tx.commit()?;
        Ok(n)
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

    /// Mark or unmark a project as a favorite. This isn't a change to the project
    /// itself, so `updated_at` is left alone.
    pub fn set_favorite(&mut self, id: i64, favorite: bool) -> DbResult<Project> {
        if self.set_favorite_many(&[id], favorite)? == 0 && self.get_project(id)?.is_none() {
            return Err(DbError::NotFound(id));
        }
        self.get_project(id)?.ok_or(DbError::NotFound(id))
    }

    /// Set the status of every project in `ids`. Projects that already have it
    /// (or don't exist) are left alone. Returns how many changed.
    pub fn set_status_many(&mut self, ids: &[i64], status: ProjectStatus) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        let mut changed = 0;
        for id in ids {
            changed += tx.execute(
                "UPDATE projects SET status = ?1, updated_at = ?2 WHERE id = ?3 AND status <> ?1",
                params![status, now, id],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Move every project in `ids` to `group` (already normalized; `None`
    /// removes the group). Returns how many changed.
    pub fn set_group_many(&mut self, ids: &[i64], group: Option<&str>) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        let mut changed = 0;
        for id in ids {
            changed += tx.execute(
                "UPDATE projects SET group_path = ?1, updated_at = ?2
                 WHERE id = ?3 AND group_path IS NOT ?1",
                params![group, now, id],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Favorite or unfavorite every project in `ids` (without touching
    /// `updated_at`). Returns how many changed.
    pub fn set_favorite_many(&mut self, ids: &[i64], favorite: bool) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let mut changed = 0;
        for id in ids {
            changed += tx.execute(
                "UPDATE projects SET favorite = ?1 WHERE id = ?2 AND favorite <> ?1",
                params![favorite, id],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Set the purpose of every project in `ids`. Like favorites, this is a
    /// judgment about the project rather than a change to it, so `updated_at`
    /// is left alone. Returns how many changed.
    pub fn set_purpose_many(&mut self, ids: &[i64], purpose: Purpose) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let mut changed = 0;
        for id in ids {
            changed += tx.execute(
                "UPDATE projects SET purpose = ?1 WHERE id = ?2 AND purpose <> ?1",
                params![purpose, id],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Mark every project in `ids` as yours or as one you contribute to.
    /// Leaves `updated_at` alone. Returns how many changed.
    pub fn set_ownership_many(&mut self, ids: &[i64], ownership: Ownership) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let mut changed = 0;
        for id in ids {
            changed += tx.execute(
                "UPDATE projects SET ownership = ?1 WHERE id = ?2 AND ownership <> ?1",
                params![ownership, id],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Add the tag `name` of `kind` to every project in `ids`. Returns how many
    /// projects didn't have it yet.
    pub fn add_tag(&mut self, ids: &[i64], kind: TagKind, name: &str) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        let mut added = 0;
        for &id in ids {
            if link_tag(&tx, id, kind, name)? {
                touch(&tx, id, now)?;
                added += 1;
            }
        }
        tx.commit()?;
        Ok(added)
    }

    /// Remove the tag `name` of `kind` (case-insensitive) from every project in
    /// `ids`. Returns how many projects had it.
    pub fn remove_tag(&mut self, ids: &[i64], kind: TagKind, name: &str) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        let mut removed = 0;
        for &id in ids {
            let n = tx.execute(
                "DELETE FROM project_tags WHERE project_id = ?1
                 AND tag_id = (SELECT id FROM tags WHERE kind = ?2 AND name = ?3)",
                params![id, kind, name],
            )?;
            if n > 0 {
                touch(&tx, id, now)?;
                removed += 1;
            }
        }
        delete_unused_tags(&tx)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Rename the group `old` (case-insensitive) to `new` (already
    /// normalized) on every project, including groups nested inside it:
    /// "Rust/Tinkerng/Deep" follows "Rust/Tinkerng". Renaming onto an
    /// existing group merges the two. Like favorites, this reorganizes rather
    /// than edits, so `updated_at` is left alone. Returns how many projects moved.
    pub fn rename_group(&mut self, old: &str, new: &str) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let rows: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, group_path FROM projects
                 WHERE group_path = ?1 COLLATE NOCASE OR group_path LIKE ?2 ESCAPE '\\'",
            )?;
            stmt.query_map(params![old, format!("{}/%", escape_like(old))], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<Result<_, _>>()?
        };
        let mut changed = 0;
        for (id, path) in rows {
            // SQLite only folds ASCII case, so the matched prefix has the
            // same byte length as `old`.
            let rest = path.get(old.len()..).unwrap_or("");
            let renamed = format!("{new}{rest}");
            if renamed != path {
                tx.execute(
                    "UPDATE projects SET group_path = ?1 WHERE id = ?2",
                    params![renamed, id],
                )?;
                changed += 1;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Rename a tag of `kind` everywhere it's used. If a tag named `new`
    /// already exists, the two are merged. A change of capitalization alone
    /// just renames. Returns how many projects carry the tag afterwards
    /// because of this rename (0 if `old` doesn't exist).
    pub fn rename_tag(&mut self, kind: TagKind, old: &str, new: &str) -> DbResult<usize> {
        let tx = self.conn.transaction()?;
        let find = |name: &str| -> DbResult<Option<i64>> {
            Ok(tx
                .query_row(
                    "SELECT id FROM tags WHERE kind = ?1 AND name = ?2",
                    params![kind, name],
                    |r| r.get(0),
                )
                .optional()?)
        };
        let Some(old_id) = find(old)? else {
            return Ok(0);
        };
        let affected: usize = tx.query_row(
            "SELECT COUNT(*) FROM project_tags WHERE tag_id = ?1",
            [old_id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        match find(new)? {
            Some(new_id) if new_id != old_id => {
                tx.execute(
                    "INSERT OR IGNORE INTO project_tags (project_id, tag_id)
                     SELECT project_id, ?2 FROM project_tags WHERE tag_id = ?1",
                    [old_id, new_id],
                )?;
                tx.execute("DELETE FROM project_tags WHERE tag_id = ?1", [old_id])?;
                tx.execute("DELETE FROM tags WHERE id = ?1", [old_id])?;
            }
            _ => {
                tx.execute(
                    "UPDATE tags SET name = ?1 WHERE id = ?2",
                    params![new, old_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(affected)
    }

    /// Fold `others` into `keeper`: save `merged` (normally from
    /// [`crate::dupes::merge_into`]) as the keeper's data, and set each of the
    /// others to Archived with the [`DUPLICATE_LABEL`] label. Nothing is
    /// deleted. All or nothing.
    pub fn merge_projects(
        &mut self,
        keeper: i64,
        merged: &ProjectData,
        others: &[i64],
    ) -> DbResult<Project> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        update_in(&tx, keeper, merged, now)?;
        for &id in others.iter().filter(|&&id| id != keeper) {
            let n = tx.execute(
                "UPDATE projects SET status = ?1, updated_at = ?2 WHERE id = ?3",
                params![ProjectStatus::Archived, now, id],
            )?;
            if n == 0 {
                return Err(DbError::NotFound(id));
            }
            link_tag(&tx, id, TagKind::Label, DUPLICATE_LABEL)?;
        }
        // An undecided keeper takes the others' purpose (Showcase wins).
        let purpose_of = |id: i64| -> DbResult<Purpose> {
            Ok(
                tx.query_row("SELECT purpose FROM projects WHERE id = ?1", [id], |r| {
                    r.get(0)
                })?,
            )
        };
        if purpose_of(keeper)? == Purpose::Undecided {
            let mut best = Purpose::Undecided;
            for &id in others {
                match purpose_of(id)? {
                    Purpose::Showcase => best = Purpose::Showcase,
                    Purpose::Workshop if best == Purpose::Undecided => best = Purpose::Workshop,
                    _ => {}
                }
            }
            tx.execute(
                "UPDATE projects SET purpose = ?1 WHERE id = ?2",
                params![best, keeper],
            )?;
        }
        tx.commit()?;
        self.get_project(keeper)?.ok_or(DbError::NotFound(keeper))
    }

    /// How many projects have each status (ignoring every filter).
    pub fn status_counts(&self) -> DbResult<HashMap<ProjectStatus, usize>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT status, COUNT(*) FROM projects GROUP BY status")?;
        let counts = stmt
            .query_map([], |r| {
                Ok((r.get::<_, ProjectStatus>(0)?, r.get::<_, i64>(1)? as usize))
            })?
            .collect::<Result<HashMap<_, _>, _>>()?;
        Ok(counts)
    }

    /// How many projects have each purpose (ignoring every filter).
    pub fn purpose_counts(&self) -> DbResult<HashMap<Purpose, usize>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT purpose, COUNT(*) FROM projects GROUP BY purpose")?;
        let mut counts = HashMap::new();
        for row in stmt.query_map([], |r| Ok((r.get::<_, Purpose>(0)?, r.get::<_, i64>(1)?)))? {
            let (purpose, n) = row?;
            *counts.entry(purpose).or_insert(0) += n as usize;
        }
        Ok(counts)
    }

    /// How many projects have each ownership (ignoring every filter).
    pub fn ownership_counts(&self) -> DbResult<HashMap<Ownership, usize>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT ownership, COUNT(*) FROM projects GROUP BY ownership")?;
        let mut counts = HashMap::new();
        for row in stmt.query_map([], |r| Ok((r.get::<_, Ownership>(0)?, r.get::<_, i64>(1)?)))? {
            let (o, n) = row?;
            *counts.entry(o).or_insert(0) += n as usize;
        }
        Ok(counts)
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

        if !query.hidden_statuses.is_empty() {
            let marks = vec!["?"; query.hidden_statuses.len()].join(", ");
            sql.push_str(&format!(" AND p.status NOT IN ({marks})"));
            for s in &query.hidden_statuses {
                args.push(Value::Text(s.as_str().into()));
            }
        }

        for (kind, name) in [
            (TagKind::Technology, &query.technology),
            (TagKind::Skill, &query.skill),
            (TagKind::Label, &query.label),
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

        if query.favorites_only {
            sql.push_str(" AND p.favorite");
        }

        if !query.hidden_purposes.is_empty() {
            let marks = vec!["?"; query.hidden_purposes.len()].join(", ");
            sql.push_str(&format!(" AND p.purpose NOT IN ({marks})"));
            for p in &query.hidden_purposes {
                args.push(Value::Text(p.as_str().into()));
            }
        }
        if !query.hidden_ownerships.is_empty() {
            let marks = vec!["?"; query.hidden_ownerships.len()].join(", ");
            sql.push_str(&format!(" AND p.ownership NOT IN ({marks})"));
            for o in &query.hidden_ownerships {
                args.push(Value::Text(o.as_str().into()));
            }
        }

        let status_rank = status_rank_sql();
        let first_tech = "(SELECT MIN(t.name COLLATE NOCASE) FROM project_tags pt \
                          JOIN tags t ON t.id = pt.tag_id \
                          WHERE pt.project_id = p.id AND t.kind = 'technology')";
        sql.push_str(&match query.sort {
            SortOrder::Name => " ORDER BY p.name COLLATE NOCASE, p.id".to_string(),
            SortOrder::LastModified => " ORDER BY p.updated_at DESC, p.id DESC".to_string(),
            SortOrder::Status => {
                format!(" ORDER BY {status_rank}, p.updated_at DESC, p.id DESC")
            }
            SortOrder::Technology => format!(
                " ORDER BY {first_tech} IS NULL, {first_tech} COLLATE NOCASE, {status_rank}, \
                 p.name COLLATE NOCASE, p.id"
            ),
        });

        let mut stmt = self.conn.prepare(&sql)?;
        let mut projects = stmt
            .query_map(params_from_iter(args), project_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        self.load_all_tags(&mut projects)?;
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
        self.load_all_tags(std::slice::from_mut(project))
    }

    /// Fill in the tags of every project in `projects` with one query.
    fn load_all_tags(&self, projects: &mut [Project]) -> DbResult<()> {
        if projects.is_empty() {
            return Ok(());
        }
        let index: HashMap<i64, usize> = projects
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, i))
            .collect();
        for p in projects.iter_mut() {
            p.technologies.clear();
            p.skills.clear();
            p.labels.clear();
        }
        // For a single project, ask for just its rows; otherwise read the whole
        // (small) link table rather than building a huge IN list.
        let single = (projects.len() == 1).then(|| projects[0].id);
        let mut stmt = self.conn.prepare_cached(
            "SELECT pt.project_id, t.kind, t.name FROM project_tags pt
             JOIN tags t ON t.id = pt.tag_id
             WHERE ?1 IS NULL OR pt.project_id = ?1
             ORDER BY t.name COLLATE NOCASE",
        )?;
        let mut rows = stmt.query([single])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let Some(&i) = index.get(&id) else {
                continue;
            };
            let kind: String = row.get(1)?;
            let name: String = row.get(2)?;
            let p = &mut projects[i];
            match TagKind::parse(&kind) {
                Some(TagKind::Technology) => p.technologies.push(name),
                Some(TagKind::Skill) => p.skills.push(name),
                Some(TagKind::Label) => p.labels.push(name),
                // Written by a newer version of the app; leave it alone.
                None => {}
            }
        }
        Ok(())
    }

    // ----- Watched folders and the inbox -----

    /// Every watched folder, in path order.
    pub fn list_watched(&self) -> DbResult<Vec<WatchedFolder>> {
        let mut stmt = self.conn.prepare(
            "SELECT path, scan_at_startup, group_prefix, last_scanned FROM watched_folders \
             ORDER BY path COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(WatchedFolder {
                path: r.get(0)?,
                scan_at_startup: r.get(1)?,
                group_prefix: r.get(2)?,
                last_scanned: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Start watching `path`, or update its settings if it is already watched.
    pub fn add_watched(
        &mut self,
        path: &str,
        scan_at_startup: bool,
        group_prefix: Option<&str>,
    ) -> DbResult<()> {
        self.conn.execute(
            "INSERT INTO watched_folders (path, scan_at_startup, group_prefix) VALUES (?1, ?2, ?3) \
             ON CONFLICT(path) DO UPDATE SET scan_at_startup = ?2, group_prefix = ?3",
            params![path, scan_at_startup, group_prefix],
        )?;
        Ok(())
    }

    pub fn remove_watched(&mut self, path: &str) -> DbResult<()> {
        self.conn
            .execute("DELETE FROM watched_folders WHERE path = ?1", [path])?;
        Ok(())
    }

    /// Record that these folders were just checked.
    pub fn mark_scanned(&mut self, paths: &[String]) -> DbResult<()> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        for p in paths {
            tx.execute(
                "UPDATE watched_folders SET last_scanned = ?1 WHERE path = ?2",
                params![now, p],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Keep these inbox entries (keys from `import::dir_key`) out of the inbox.
    pub fn dismiss_paths(&mut self, keys: &[String]) -> DbResult<()> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        for k in keys {
            tx.execute(
                "INSERT OR IGNORE INTO dismissed_paths (path_key, dismissed_at) VALUES (?1, ?2)",
                params![k, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn dismissed_keys(&self) -> DbResult<HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT path_key FROM dismissed_paths")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forget every dismissal. Returns how many there were.
    pub fn clear_dismissed(&mut self) -> DbResult<usize> {
        Ok(self.conn.execute("DELETE FROM dismissed_paths", [])?)
    }
}

/// `CASE p.status WHEN 'active' THEN 0 ... END`, from [`ProjectStatus::sort_rank`].
/// Built only from the enum's fixed storage strings, never from user input.
fn status_rank_sql() -> String {
    let mut sql = String::from("CASE p.status");
    for s in ProjectStatus::ALL {
        sql.push_str(&format!(" WHEN '{}' THEN {}", s.as_str(), s.sort_rank()));
    }
    sql.push_str(" ELSE 99 END");
    sql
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
        run_command: row.get(10)?,
        favorite: row.get(11)?,
        purpose: row.get(12)?,
        editor: row.get(13)?,
        ownership: row.get(14)?,
        technologies: Vec::new(),
        skills: Vec::new(),
        labels: Vec::new(),
    })
}

/// Replace a project's technologies, skills and labels, creating tags as
/// needed and removing tags no project uses any more.
fn replace_tags(tx: &Transaction<'_>, project_id: i64, data: &ProjectData) -> DbResult<()> {
    tx.execute(
        "DELETE FROM project_tags WHERE project_id = ?1",
        [project_id],
    )?;
    for (kind, names) in [
        (TagKind::Technology, &data.technologies),
        (TagKind::Skill, &data.skills),
        (TagKind::Label, &data.labels),
    ] {
        for name in names {
            link_tag(tx, project_id, kind, name)?;
        }
    }
    delete_unused_tags(tx)
}

/// Attach a tag to a project, creating the tag if needed. Returns whether the
/// project didn't have it before.
fn link_tag(tx: &Transaction<'_>, project_id: i64, kind: TagKind, name: &str) -> DbResult<bool> {
    tx.execute(
        "INSERT INTO tags (kind, name) VALUES (?1, ?2) ON CONFLICT (kind, name) DO NOTHING",
        params![kind, name],
    )?;
    let tag_id: i64 = tx.query_row(
        "SELECT id FROM tags WHERE kind = ?1 AND name = ?2",
        params![kind, name],
        |r| r.get(0),
    )?;
    let added = tx.execute(
        "INSERT OR IGNORE INTO project_tags (project_id, tag_id) VALUES (?1, ?2)",
        [project_id, tag_id],
    )?;
    Ok(added > 0)
}

fn delete_unused_tags(tx: &Transaction<'_>) -> DbResult<()> {
    tx.execute(
        "DELETE FROM tags WHERE id NOT IN (SELECT tag_id FROM project_tags)",
        [],
    )?;
    Ok(())
}

fn touch(tx: &Transaction<'_>, id: i64, now: DateTime<Utc>) -> DbResult<()> {
    tx.execute(
        "UPDATE projects SET updated_at = ?1 WHERE id = ?2",
        params![now, id],
    )?;
    Ok(())
}

/// The UPDATE half of [`Database::update_project`].
fn update_in(
    tx: &Transaction<'_>,
    id: i64,
    data: &ProjectData,
    now: DateTime<Utc>,
) -> DbResult<()> {
    let changed = tx.execute(
        "UPDATE projects
         SET name = ?1, description = ?2, repo_url = ?3, local_dir = ?4,
             status = ?5, next_action = ?6, updated_at = ?7, group_path = ?8,
             run_command = ?9, editor = ?10
         WHERE id = ?11",
        params![
            data.name,
            data.description,
            data.repo_url,
            data.local_dir,
            data.status,
            data.next_action,
            now,
            data.group,
            data.run_command,
            data.editor,
            id
        ],
    )?;
    if changed == 0 {
        return Err(DbError::NotFound(id));
    }
    replace_tags(tx, id, data)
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
        ProjectQuery::all()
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
            labels: vec!["daily".into(), "tools".into()],
            next_action: Some("Add tests".into()),
            run_command: Some("cargo run".into()),
            editor: Some("code-insiders".into()),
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
        let only_archived = ProjectQuery::only(ProjectStatus::Archived);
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
            run(q(
                &|q| q.hidden_statuses = ProjectQuery::only(ProjectStatus::Paused).hidden_statuses
            )),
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
                q.hidden_statuses = ProjectQuery::default().hidden_statuses;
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
            vec![
                "Ru_t",
                "Rust",
                "rust/Tinkering",
                "Rust/Tinkering/Deep",
                "Rustacean"
            ]
        );
    }

    #[test]
    fn sort_by_status_and_technology() {
        let mut db = Database::open_in_memory().unwrap();
        for (name, status, techs) in [
            ("paused-go", ProjectStatus::Paused, &["Go"][..]),
            ("active-rust", ProjectStatus::Active, &["Rust", "egui"][..]),
            ("planned-none", ProjectStatus::Planned, &[][..]),
            ("unset-c", ProjectStatus::Unset, &["C++"][..]),
            ("active-go", ProjectStatus::Active, &["go"][..]),
            ("done-rust", ProjectStatus::Complete, &["Rust"][..]),
        ] {
            let mut d = data(name, techs, &[]);
            d.status = status;
            db.create_project(&d).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let order = |sort| {
            db.list_projects(&ProjectQuery {
                sort,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect::<Vec<_>>()
        };
        // Status: Active (newest first), Planned, Paused, Unset, Complete.
        assert_eq!(
            order(SortOrder::Status),
            vec![
                "active-go",
                "active-rust",
                "planned-none",
                "paused-go",
                "unset-c",
                "done-rust"
            ]
        );
        assert_eq!(ProjectQuery::default().sort, SortOrder::Status);
        // Technology: by first tech alphabetically ("egui" for active-rust),
        // then status, untagged last.
        assert_eq!(
            order(SortOrder::Technology),
            vec![
                "unset-c",
                "active-rust",
                "active-go",
                "paused-go",
                "done-rust",
                "planned-none"
            ]
        );
    }

    #[test]
    fn set_status_changes_only_status() {
        let mut db = Database::open_in_memory().unwrap();
        let mut d = data("Imported", &["Rust"], &[]);
        d.status = ProjectStatus::Unset;
        let p = db.create_project(&d).unwrap();
        let q = ProjectQuery::only(ProjectStatus::Unset);
        assert_eq!(db.list_projects(&q).unwrap().len(), 1);
        let updated = db.set_status(p.id, ProjectStatus::Active).unwrap();
        assert_eq!(updated.status, ProjectStatus::Active);
        assert_eq!(updated.technologies, vec!["Rust"]);
        assert!(db.list_projects(&q).unwrap().is_empty());
    }

    #[test]
    fn favorites_filter_and_survive_edits() {
        let mut db = Database::open_in_memory().unwrap();
        let p = db.create_project(&data("Daily tool", &[], &[])).unwrap();
        db.create_project(&data("Other", &[], &[])).unwrap();
        assert!(!p.favorite);

        let fav = db.set_favorite(p.id, true).unwrap();
        assert!(fav.favorite);
        assert_eq!(fav.updated_at, p.updated_at);

        // Editing (or an import update) and changing status keep the flag.
        db.update_project(p.id, &ProjectData::from(&fav)).unwrap();
        db.set_status(p.id, ProjectStatus::Complete).unwrap();
        let q = ProjectQuery {
            favorites_only: true,
            ..Default::default()
        };
        assert_eq!(names(&db.list_projects(&q).unwrap()), vec!["Daily tool"]);

        db.set_favorite(p.id, false).unwrap();
        assert!(db.list_projects(&q).unwrap().is_empty());
        assert!(matches!(
            db.set_favorite(42, true),
            Err(DbError::NotFound(42))
        ));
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
        assert!(!all[0].favorite);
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

    #[test]
    fn migrating_v4_database_keeps_tags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "foreign_keys", true).unwrap();
            for sql in &MIGRATIONS[..4] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 4).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id, name, status, created_at, updated_at)
                     VALUES (7, 'Old', 'active', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z');
                 INSERT INTO tags (id, kind, name) VALUES (3, 'technology', 'Rust'), (9, 'skill', 'CLI');
                 INSERT INTO project_tags VALUES (7, 3), (7, 9);",
            )
            .unwrap();
            // The old schema refuses labels.
            assert!(
                conn.execute("INSERT INTO tags (kind, name) VALUES ('label', 'x')", [])
                    .is_err()
            );
        }
        let mut db = Database::open(&path).unwrap();
        assert!(backup_path(&path, 4).exists());
        let p = db.get_project(7).unwrap().unwrap();
        assert_eq!(p.technologies, vec!["Rust"]);
        assert_eq!(p.skills, vec!["CLI"]);
        // Labels work now, and foreign keys are back on (cascades still apply).
        db.add_tag(&[7], TagKind::Label, "jam").unwrap();
        assert_eq!(db.get_project(7).unwrap().unwrap().labels, vec!["jam"]);
        let fk: bool = db
            .conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert!(fk);
        let fk_errors: Option<String> = db
            .conn
            .query_row("PRAGMA foreign_key_check", [], |r| r.get(0))
            .optional()
            .unwrap();
        assert_eq!(fk_errors, None);
    }

    #[test]
    fn purpose_filters_counts_and_survives_edits() {
        let mut db = Database::open_in_memory().unwrap();
        let a = db.create_project(&data("a", &[], &[])).unwrap();
        let b = db.create_project(&data("b", &[], &[])).unwrap();
        db.create_project(&data("c", &[], &[])).unwrap();
        assert_eq!(a.purpose, Purpose::Undecided);

        assert_eq!(db.set_purpose_many(&[a.id], Purpose::Showcase).unwrap(), 1);
        assert_eq!(
            db.set_purpose_many(&[a.id, b.id], Purpose::Showcase)
                .unwrap(),
            1
        );
        assert_eq!(db.set_purpose_many(&[b.id], Purpose::Workshop).unwrap(), 1);
        let a_now = db.get_project(a.id).unwrap().unwrap();
        assert_eq!(a_now.purpose, Purpose::Showcase);
        // A judgment about the project, not an edit of it.
        assert_eq!(a_now.updated_at, a.updated_at);

        // Edits and status changes keep it.
        db.update_project(a.id, &ProjectData::from(&a_now)).unwrap();
        db.set_status(a.id, ProjectStatus::Complete).unwrap();
        assert_eq!(
            db.get_project(a.id).unwrap().unwrap().purpose,
            Purpose::Showcase
        );

        let counts = db.purpose_counts().unwrap();
        assert_eq!(counts[&Purpose::Showcase], 1);
        assert_eq!(counts[&Purpose::Workshop], 1);
        assert_eq!(counts[&Purpose::Undecided], 1);

        let mut q = all();
        q.set_purpose_shown(Purpose::Workshop, false);
        q.set_purpose_shown(Purpose::Undecided, false);
        let names: Vec<String> = db
            .list_projects(&q)
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, vec!["a"]);
    }

    #[test]
    fn merge_gives_an_undecided_keeper_the_others_purpose() {
        let mut db = Database::open_in_memory().unwrap();
        let k = db.create_project(&data("keep", &[], &[])).unwrap();
        let w = db.create_project(&data("w", &[], &[])).unwrap();
        let s = db.create_project(&data("s", &[], &[])).unwrap();
        db.set_purpose_many(&[w.id], Purpose::Workshop).unwrap();
        db.set_purpose_many(&[s.id], Purpose::Showcase).unwrap();
        let merged = db
            .merge_projects(k.id, &ProjectData::from(&k), &[w.id, s.id])
            .unwrap();
        assert_eq!(merged.purpose, Purpose::Showcase);
    }

    #[test]
    fn migrating_v5_turns_tutorial_and_experiment_into_labels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.db");
        {
            let conn = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..5] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", 5).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id, name, status, created_at, updated_at) VALUES
                     (1, 'Book', 'tutorial', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z'),
                     (2, 'Toy', 'experiment', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z'),
                     (3, 'Real', 'active', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z'),
                     (4, 'Course', 'tutorial', '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z');
                 -- A label spelled differently already exists: reuse it.
                 INSERT INTO tags (id, kind, name) VALUES (5, 'label', 'Tutorial'), (6, 'technology', 'Rust');
                 INSERT INTO project_tags VALUES (4, 5), (1, 6);",
            )
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        assert!(backup_path(&path, 5).exists());
        let get = |id| db.get_project(id).unwrap().unwrap();

        let book = get(1);
        assert_eq!(book.status, ProjectStatus::Archived);
        assert_eq!(book.purpose, Purpose::Workshop);
        assert_eq!(book.labels, vec!["Tutorial"]);
        assert_eq!(book.technologies, vec!["Rust"]);
        assert_eq!(book.updated_at.to_rfc3339(), "2025-01-01T00:00:00+00:00");

        let toy = get(2);
        assert_eq!(toy.status, ProjectStatus::Archived);
        assert_eq!(toy.labels, vec!["experiment"]);

        let real = get(3);
        assert_eq!(real.status, ProjectStatus::Active);
        assert_eq!(real.purpose, Purpose::Undecided);
        assert!(real.labels.is_empty());

        assert_eq!(get(4).labels, vec!["Tutorial"]);
        assert_eq!(
            db.list_tags(TagKind::Label).unwrap(),
            vec!["experiment", "Tutorial"]
        );
    }
    #[test]
    fn shelved_statuses_hidden_by_default() {
        let mut db = Database::open_in_memory().unwrap();
        for (name, status) in [
            ("a", ProjectStatus::Active),
            ("t", ProjectStatus::Archived),
            ("x", ProjectStatus::Unknown),
            ("b", ProjectStatus::Abandoned),
            ("u", ProjectStatus::Unset),
        ] {
            let mut d = data(name, &[], &[]);
            d.status = status;
            db.create_project(&d).unwrap();
        }
        let listed = |q: &ProjectQuery| {
            let mut n: Vec<String> = db
                .list_projects(q)
                .unwrap()
                .into_iter()
                .map(|p| p.name)
                .collect();
            n.sort();
            n
        };
        assert_eq!(listed(&ProjectQuery::default()), vec!["a", "u", "x"]);
        assert_eq!(
            listed(&ProjectQuery::only(ProjectStatus::Archived)),
            vec!["t"]
        );
        let mut q = ProjectQuery::default();
        q.set_shown(ProjectStatus::Abandoned, true);
        q.set_shown(ProjectStatus::Active, false);
        assert_eq!(listed(&q), vec!["b", "u", "x"]);
        let counts = db.status_counts().unwrap();
        assert_eq!(counts[&ProjectStatus::Archived], 1);
        assert_eq!(counts.get(&ProjectStatus::Paused), None);
    }

    #[test]
    fn bulk_status_group_favorite_and_tags() {
        let mut db = Database::open_in_memory().unwrap();
        let a = db.create_project(&data("a", &["Rust"], &[])).unwrap();
        let b = db.create_project(&data("b", &[], &[])).unwrap();
        let c = db.create_project(&data("c", &[], &[])).unwrap();
        let ab = [a.id, b.id];

        assert_eq!(db.set_status_many(&ab, ProjectStatus::Complete).unwrap(), 2);
        assert_eq!(db.set_status_many(&ab, ProjectStatus::Complete).unwrap(), 0);
        assert_eq!(
            db.get_project(c.id).unwrap().unwrap().status,
            ProjectStatus::Planned
        );

        assert_eq!(db.set_group_many(&ab, Some("Learning/Rust")).unwrap(), 2);
        assert_eq!(db.list_groups().unwrap(), vec!["Learning/Rust"]);
        assert_eq!(db.set_group_many(&ab, None).unwrap(), 2);
        assert!(db.list_groups().unwrap().is_empty());

        assert_eq!(db.set_favorite_many(&ab, true).unwrap(), 2);
        let q = ProjectQuery {
            favorites_only: true,
            ..ProjectQuery::all()
        };
        assert_eq!(db.list_projects(&q).unwrap().len(), 2);

        // Labels: added once per project, matched case-insensitively.
        assert_eq!(
            db.add_tag(&[a.id, b.id, c.id], TagKind::Label, "Jam")
                .unwrap(),
            3
        );
        assert_eq!(db.add_tag(&[a.id], TagKind::Label, "jam").unwrap(), 0);
        assert_eq!(db.add_tag(&[a.id], TagKind::Label, "Tools").unwrap(), 1);
        let a_now = db.get_project(a.id).unwrap().unwrap();
        assert_eq!(a_now.labels, vec!["Jam", "Tools"]);
        assert_eq!(a_now.technologies, vec!["Rust"]);
        let jam = ProjectQuery {
            label: Some("JAM".into()),
            ..ProjectQuery::all()
        };
        assert_eq!(db.list_projects(&jam).unwrap().len(), 3);

        assert_eq!(db.remove_tag(&ab, TagKind::Label, "jam").unwrap(), 2);
        assert_eq!(names(&db.list_projects(&jam).unwrap()), vec!["c"]);
        assert_eq!(db.remove_tag(&[c.id], TagKind::Label, "Jam").unwrap(), 1);
        assert_eq!(db.list_tags(TagKind::Label).unwrap(), vec!["Tools"]);

        // A technology added in bulk, and editing keeps labels.
        db.add_tag(&[b.id], TagKind::Technology, "Godot").unwrap();
        let b_now = db.get_project(b.id).unwrap().unwrap();
        assert_eq!(b_now.technologies, vec!["Godot"]);
        let a_now = db.get_project(a.id).unwrap().unwrap();
        let a_edit = db.update_project(a.id, &ProjectData::from(&a_now)).unwrap();
        assert_eq!(a_edit.labels, vec!["Tools"]);
    }

    #[test]
    fn merge_archives_and_labels_the_others() {
        let mut db = Database::open_in_memory().unwrap();
        let keep = db.create_project(&data("tracker", &["Rust"], &[])).unwrap();
        let old = db
            .create_project(&data("tracker-old", &["SQLite"], &[]))
            .unwrap();
        let other = db.get_project(old.id).unwrap().unwrap();
        let merged = crate::dupes::merge_into(&keep, &[&other]);
        let kept = db
            .merge_projects(keep.id, &merged, &[keep.id, old.id])
            .unwrap();
        assert_eq!(kept.technologies, vec!["Rust", "SQLite"]);
        assert_eq!(kept.status, ProjectStatus::Planned);
        let old = db.get_project(old.id).unwrap().unwrap();
        assert_eq!(old.status, ProjectStatus::Archived);
        assert_eq!(old.labels, vec![DUPLICATE_LABEL]);
        // Atomic: a missing project leaves everything as it was.
        assert!(matches!(
            db.merge_projects(keep.id, &ProjectData::named("changed"), &[999]),
            Err(DbError::NotFound(999))
        ));
        assert_eq!(db.get_project(keep.id).unwrap().unwrap().name, "tracker");
    }

    #[test]
    fn ownership_filters_counts_and_survives_edits() {
        let mut db = Database::open_in_memory().unwrap();
        let mine = db.create_project(&data("Mine", &[], &[])).unwrap();
        let theirs = db.create_project(&data("Theirs", &[], &[])).unwrap();
        assert_eq!(theirs.ownership, Ownership::Mine);
        let n = db
            .set_ownership_many(&[mine.id, theirs.id], Ownership::Contributing)
            .unwrap();
        assert_eq!(n, 2);
        db.set_ownership_many(&[mine.id], Ownership::Mine).unwrap();
        // A judgment, not an edit: updated_at stays; editing keeps it.
        let now = db.get_project(theirs.id).unwrap().unwrap();
        assert_eq!(now.updated_at, theirs.updated_at);
        db.update_project(theirs.id, &data("Theirs!", &[], &[]))
            .unwrap();
        assert_eq!(
            db.get_project(theirs.id).unwrap().unwrap().ownership,
            Ownership::Contributing
        );

        let counts = db.ownership_counts().unwrap();
        assert_eq!(
            (counts[&Ownership::Mine], counts[&Ownership::Contributing]),
            (1, 1)
        );
        let mut q = all();
        q.set_ownership_shown(Ownership::Mine, false);
        assert_eq!(names(&db.list_projects(&q).unwrap()), vec!["Theirs!"]);
    }

    #[test]
    fn delete_removes_projects_their_links_and_unused_tags() {
        let mut db = Database::open_in_memory().unwrap();
        let a = db
            .create_project(&data("A", &["Rust", "Kotlin"], &[]))
            .unwrap();
        let b = db.create_project(&data("B", &["Rust"], &[])).unwrap();
        let c = db.create_project(&data("C", &[], &["Testing"])).unwrap();
        assert_eq!(db.delete_projects(&[a.id, c.id, 999]).unwrap(), 2);
        assert_eq!(db.get_project(a.id).unwrap(), None);
        assert_eq!(names(&db.list_projects(&all()).unwrap()), vec!["B"]);
        // Kotlin and Testing were only on deleted projects.
        assert_eq!(db.list_tags(TagKind::Technology).unwrap(), vec!["Rust"]);
        assert!(db.list_tags(TagKind::Skill).unwrap().is_empty());
        assert_eq!(
            db.get_project(b.id).unwrap().unwrap().technologies,
            vec!["Rust"]
        );
    }

    #[test]
    fn editor_is_saved_and_cleared() {
        let mut db = Database::open_in_memory().unwrap();
        let mut d = data("App", &[], &[]);
        d.editor = Some("android-studio".into());
        let p = db.create_project(&d).unwrap();
        assert_eq!(p.editor.as_deref(), Some("android-studio"));
        d.editor = None;
        assert_eq!(db.update_project(p.id, &d).unwrap().editor, None);
    }

    #[test]
    fn watched_folders_and_dismissals() {
        let mut db = Database::open_in_memory().unwrap();
        db.add_watched("C:/code/rust", false, None).unwrap();
        db.add_watched("C:/code", true, None).unwrap();
        // Adding again updates the settings instead of duplicating.
        db.add_watched("C:/code/rust", true, Some("Rust")).unwrap();
        let list = db.list_watched().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].path, "C:/code");
        assert_eq!(list[1].group_prefix.as_deref(), Some("Rust"));
        assert!(list[1].scan_at_startup && list[1].last_scanned.is_none());

        db.mark_scanned(&["C:/code/rust".into()]).unwrap();
        assert!(db.list_watched().unwrap()[1].last_scanned.is_some());
        db.remove_watched("C:/code").unwrap();
        assert_eq!(db.list_watched().unwrap().len(), 1);

        db.dismiss_paths(&["c:/code/a".into(), "c:/code/b".into()])
            .unwrap();
        db.dismiss_paths(&["c:/code/a".into()]).unwrap();
        assert_eq!(db.dismissed_keys().unwrap().len(), 2);
        assert_eq!(db.clear_dismissed().unwrap(), 2);
        assert!(db.dismissed_keys().unwrap().is_empty());
    }

    #[test]
    fn rename_group_moves_nested_groups_and_merges() {
        let mut db = Database::open_in_memory().unwrap();
        for (name, group) in [
            ("a", Some("Rust/Tinkerng")),
            ("b", Some("rust/tinkerng/Deep")),
            ("c", Some("Rust/Tinkering")),
            ("d", Some("Rust/Tinkerngs")),
            ("e", None),
        ] {
            let mut d = data(name, &[], &[]);
            d.group = group.map(Into::into);
            db.create_project(&d).unwrap();
        }
        let before = db.list_projects(&all()).unwrap();
        assert_eq!(
            db.rename_group("Rust/Tinkerng", "Rust/Tinkering").unwrap(),
            2
        );
        assert_eq!(
            db.list_groups().unwrap(),
            vec!["Rust/Tinkering", "Rust/Tinkering/Deep", "Rust/Tinkerngs"]
        );
        // Not an edit: last-modified times stay.
        let after = db.list_projects(&all()).unwrap();
        for p in &after {
            let old = before.iter().find(|b| b.id == p.id).unwrap();
            assert_eq!(p.updated_at, old.updated_at);
        }
        // A top-level rename carries everything below it.
        assert_eq!(db.rename_group("rust", "Rust Projects").unwrap(), 4);
        assert_eq!(db.rename_group("nothing", "x").unwrap(), 0);
        assert!(
            db.list_groups()
                .unwrap()
                .iter()
                .all(|g| g.starts_with("Rust Projects/"))
        );
    }

    #[test]
    fn rename_tag_renames_or_merges() {
        let mut db = Database::open_in_memory().unwrap();
        let a = db.create_project(&data("a", &["Rsut"], &[])).unwrap();
        let b = db
            .create_project(&data("b", &["Rust", "Rsut"], &[]))
            .unwrap();
        db.create_project(&data("c", &["Godot"], &[])).unwrap();

        // Merging into an existing tag: b keeps a single Rust.
        assert_eq!(
            db.rename_tag(TagKind::Technology, "rsut", "Rust").unwrap(),
            2
        );
        assert_eq!(
            db.get_project(a.id).unwrap().unwrap().technologies,
            vec!["Rust"]
        );
        assert_eq!(
            db.get_project(b.id).unwrap().unwrap().technologies,
            vec!["Rust"]
        );
        assert_eq!(
            db.list_tags(TagKind::Technology).unwrap(),
            vec!["Godot", "Rust"]
        );

        // Capitalization only.
        assert_eq!(
            db.rename_tag(TagKind::Technology, "godot", "GODOT")
                .unwrap(),
            1
        );
        assert_eq!(
            db.list_tags(TagKind::Technology).unwrap(),
            vec!["GODOT", "Rust"]
        );

        // Kinds are separate, and a missing tag is a no-op.
        assert_eq!(db.rename_tag(TagKind::Label, "Rust", "x").unwrap(), 0);
        db.add_tag(&[a.id], TagKind::Label, "jam").unwrap();
        assert_eq!(db.rename_tag(TagKind::Label, "jam", "Game jam").unwrap(), 1);
        assert_eq!(
            db.get_project(a.id).unwrap().unwrap().labels,
            vec!["Game jam"]
        );
    }
}
