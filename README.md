# Project Tracker

A small desktop app for keeping track of personal coding projects: what each one is, where it lives, what state it's in, which technologies it uses, which skills it exercises, and what to do next.

It is a native GUI built with Rust and [egui/eframe](https://github.com/emilk/egui), and it stores data in a local SQLite database.

## Features

- **Projects** have a name, description, status, technologies, skills, next action, repository URL, local directory, and created/last-modified timestamps.
- **Status lifecycle:** Planned, Active, Paused, Complete, Archived. Each status has a colored badge and a short description.
- **Create and edit** projects in a form. Validation reports every problem at once: the name is required (200 characters at most), the repository URL must be `http(s)://` with a host, and each tag can be 60 characters at most.
- **Tags:** technologies and skills are entered as comma-separated lists. Duplicates are removed without regard to case, and whitespace is tidied. The form offers one-click buttons for tags that other projects already use. A tag that no project uses any more is deleted.
- **Archive instead of delete:** after a confirmation dialog, archiving sets the status to Archived and hides the project from the default list. Nothing is deleted, and you can un-archive a project by editing its status.
- **Search, filter and sort** using the toolbar:
  - text search on name and description (case-insensitive, and `%` and `_` match literally)
  - filter by status, or show or hide archived projects
  - filter by one technology and/or one skill. Clicking a tag chip in the detail view applies that filter.
  - sort by last modified (the default) or by name
- **Detail view:** the repository link opens in the browser. The local directory has a "Copy" button and shows a warning if the folder doesn't exist on this computer.
- **Status bar:** shows the result of the last action or error, or else the database path.

## Building and running

You need a recent stable Rust toolchain, because the crate uses edition 2024.

```sh
cargo run            # debug build (a console window also appears)
cargo run --release  # release build (no console window on Windows)
cargo test           # model and database tests
```

SQLite is compiled in through `rusqlite`'s `bundled` feature, so no system SQLite library is needed.

## Where data is stored

By default the database is in the platform data directory, as reported by the `directories` crate. On Windows that is `%APPDATA%\ProjectTracker\data\projects.db`. The current path is shown in the status bar.

To use a different file, for example to try the app without touching real data, set `PROJECT_TRACKER_DB`:

```powershell
$env:PROJECT_TRACKER_DB = "C:\temp\scratch.db"; cargo run
```

If the database can't be opened, the app shows an error window instead and changes nothing.

## Code layout

```
src/
  lib.rs    library crate `project_tracker`: exposes `model` and `db`, with no GUI
  model.rs  domain types, form validation, query description (no I/O)
  db.rs     all SQL: schema migrations and CRUD/query methods on `Database`
  main.rs   binary: resolves the DB path, opens it, starts eframe
  app.rs    egui UI: `TrackerApp` state, views, and the `Action` loop
```

The package is named `coding_project_tracker_2`, while both the library and the binary are named `project_tracker`.

### model.rs

- `ProjectStatus` and `TagKind` are enums. They are stored as stable lowercase strings (`as_str` / `parse`).
- `Project` is a saved row, with tags loaded.
- `ProjectForm` holds the raw text typed into the form. `ProjectForm::validate()` returns a normalized `ProjectData` or a list of every error.
- `ProjectData` holds validated fields and is the input to `create_project` and `update_project`.
- `ProjectQuery` and `SortOrder` describe a list request. The default lists every non-archived project, most recently modified first.

### db.rs

- **Schema:** `projects`, `tags` (`kind` + `name COLLATE NOCASE`, unique together), and the join table `project_tags` (`ON DELETE CASCADE`). Foreign keys are enabled on every connection.
- **Migrations:** `MIGRATIONS` is an append-only list, and its version is tracked in `PRAGMA user_version`. Each step runs in its own transaction. Before migrating an existing database, `Database::open` writes a copy alongside it (`projects.db.backup-v<N>`) with `VACUUM INTO`. A database from a *newer* schema is refused and left untouched.
- **API:** `open`, `open_in_memory`, `create_project`, `get_project`, `update_project`, `archive_project`, `list_projects(&ProjectQuery)`, and `list_tags(TagKind)`.
- Timestamps are stored as UTC through chrono and displayed in local time.

### app.rs

Views never touch the database. Each frame, the UI pushes `Action`s (Select, New, Edit, Save, Archive, filters, and so on) into a list. After layout, `TrackerApp::handle` applies them, and `reload()` re-runs the query. The UI is in one of three states: `View::Empty`, `View::Detail(id)` or `View::Edit { .. }`. While you are editing, the list and the "New project" button are disabled, so unsaved input can't be lost.

## Tests

There are 15 unit tests: 6 in `model.rs` and 9 in `db.rs`. They cover validation, tag parsing, CRUD, tag sharing and cleanup, search, filtering and sorting, archiving, persistence across connections, and schema-version handling. The GUI has no automated tests.
