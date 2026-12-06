# Project Tracker

A small desktop app for keeping track of personal coding projects: what each one is, where it lives, what state it's in, which technologies it uses, which skills it exercises, and what to do next.

It can import projects from your local folders and from your GitHub account, and it keeps your folder layout as a browsable tree.

It is a native GUI built with Rust and [egui/eframe](https://github.com/emilk/egui), and it stores data in a local SQLite database.

## Features

- **Projects** have a name, description, status, group, technologies, skills, next action, repository URL, local directory, and created/last-modified timestamps.
- **Status lifecycle:** Planned, Active, Paused, Complete, Archived, plus **Unset** for projects whose status hasn't been chosen yet. Each status has a colored badge and a short description.
- **Groups** are folder-style paths such as `Rust/Tinkering Projects`. With **Folders** ticked, the project list is a collapsible tree like a file explorer. You can filter by a group, which includes any groups nested inside it, either from the toolbar or by clicking the group in a project's details.
- **Create and edit** projects in a form. Validation reports every problem at once: the name is required (200 characters at most), the repository URL must be `http(s)://` with a host, and each tag can be 60 characters at most.
- **Tags:** technologies and skills are entered as comma-separated lists. Duplicates are removed without regard to case, and whitespace is tidied. The form offers one-click buttons for tags that other projects already use. A tag that no project uses any more is deleted.
- **Archive instead of delete:** after a confirmation dialog, archiving sets the status to Archived and hides the project from the default list. Nothing is deleted, and you can un-archive a project by editing its status.
- **Search, filter and sort** using the toolbar:
  - text search on name and description (case-insensitive, and `%` and `_` match literally)
  - filter by status, or show or hide archived projects
  - filter by group, by one technology, and/or by one skill. Clicking a tag chip in the detail view applies that filter.
  - sort by last modified (the default) or by name
- **Detail view:** the repository link opens in the browser. The local directory has a "Copy" button and shows a warning if the folder doesn't exist on this computer.
- **Status bar:** shows the result of the last action or error, or else the database path.

## Importing projects

### From a folder: **📂 Import folder…**

Pick a folder, and the app searches it and its subfolders (up to 12 levels deep) for git repositories. For each one it records:

- **name:** the repository's folder name
- **local directory:** the repository's full path
- **group:** the path from the chosen folder to the repository's parent. Scanning `C:\code` and finding `C:\code\Rust\Tinkering Projects\my_app` gives the group `Rust/Tinkering Projects`.
- **repository URL:** from the `origin` remote, or else the first remote. SSH remotes are converted to `https://` links.
- **technologies:** guessed from well-known files, for example `Cargo.toml` means Rust, `project.godot` means Godot, and `package.json` means JavaScript.
- **description:** the first paragraph of the README, if there is one
- **last activity:** when git last touched the repository (commit, checkout, pull, and so on). This is only shown to help you choose a status.

The scan reads `.git` files directly and doesn't run `git`. It skips hidden folders, `node_modules`, `target`, `venv` and `__pycache__`, and it doesn't follow symlinks or junctions. It doesn't look inside a repository once it has found one, so submodules and nested repos are not listed separately. The scan runs in the background and shows live progress. The first scan of a large tree on a slow drive can take a few minutes; later scans are much faster.

### From GitHub: **Import from GitHub**

This lists up to 1000 repositories owned by the account the [GitHub CLI](https://cli.github.com) is signed in to. It needs `gh` installed and `gh auth login` run once. It imports the name, URL, description, primary language (as a technology), last push time, and whether the repo is archived or a fork.

### Reviewing and matching

Nothing is saved until you review the list and click **Import N selected**. Each repository is matched against the projects you already track, by local directory or by repository URL. SSH and HTTPS URLs for the same repo count as a match. Each row then shows one of three results:

- **New project:** creates a project with status **Unset**.
- **Add … to "X":** an existing project gains only the fields it has empty (local directory, URL, group, description) and any technologies it lacks. Nothing you've entered is overwritten, and its status is never changed.
- **Already tracked:** there is nothing to add.

Which rows are pre-checked:

- **Folder scan:** everything that is new or adds information.
- **GitHub:** non-forks that either match a tracked project or were pushed in the last year. Forks are listed but not pre-checked, and you can hide them.

After an import, a **Choose a status** dialog goes through each new project one by one. It shows the project's folder, repository and last activity, and you pick a status by clicking or by pressing **1–5**. **Skip** (or **S**) leaves the project Unset. **Stop asking** ends the dialog, and **Assign statuses (N)** in the toolbar picks up the remaining Unset projects later.

A typical first run: import your code folder, which gives local projects and their groups, then import from GitHub. GitHub then fills in descriptions for the clones it recognizes and offers to add the repos you don't have locally.

## Building and running

You need a recent stable Rust toolchain, because the crate uses edition 2024.

```sh
cargo run            # debug build (a console window also appears)
cargo run --release  # release build (no console window on Windows)
cargo test           # library tests (model, db, import, scan, github parsing)
```

SQLite is compiled in through `rusqlite`'s `bundled` feature, so no system SQLite library is needed. The GitHub import needs the `gh` CLI; everything else works without it.

## Where data is stored

By default the database is in the platform data directory, as reported by the `directories` crate. On Windows that is `%APPDATA%\ProjectTracker\data\projects.db`. The current path is shown in the status bar.

To use a different file, for example to try the app without touching real data, set `PROJECT_TRACKER_DB`:

```powershell
$env:PROJECT_TRACKER_DB = "C:\temp\scratch.db"; cargo run
```

If the database can't be opened, the app shows an error window instead and changes nothing. When a new version of the app upgrades the database schema, it first saves a copy next to the database (for example `projects.db.backup-v1`).

## Code layout

```
src/
  lib.rs     library crate `project_tracker`: everything except the GUI
  model.rs   domain types, form validation, group helpers, query description (no I/O)
  db.rs      all SQL: schema migrations and CRUD/query methods on `Database`
  import.rs  import candidates; matching against tracked projects and merge plans (no I/O)
  scan.rs    finding git repos on disk and reading their metadata
  github.rs  `gh repo list` wrapper and JSON parsing
  main.rs    binary: resolves the DB path, opens it, starts eframe
  app.rs     egui UI: `TrackerApp` state, views, and the `Action` loop
```

The package is named `coding_project_tracker`, while both the library and the binary are named `project_tracker`.

### model.rs

- `ProjectStatus` and `TagKind` are enums. They are stored as stable lowercase strings (`as_str` / `parse`). `ProjectStatus::ASSIGNABLE` is every status except `Unset`.
- `Project` is a saved row, with tags loaded.
- `ProjectForm` holds the raw text typed into the form. `ProjectForm::validate()` returns a normalized `ProjectData` or a list of every error.
- `ProjectData` holds validated fields and is the input to `create_project` and `update_project`.
- `normalize_group` and `groups_with_ancestors` are helpers for group paths, which are always stored `/`-separated.
- `ProjectQuery` and `SortOrder` describe a list request. The default lists every non-archived project, most recently modified first.

### db.rs

- **Schema:** `projects` (including a nullable `group_path`), `tags` (`kind` + `name COLLATE NOCASE`, unique together), and the join table `project_tags` (`ON DELETE CASCADE`). Foreign keys are enabled on every connection.
- **Migrations:** `MIGRATIONS` is an append-only list, and its version is tracked in `PRAGMA user_version`. The current version is 2, which added `group_path`. Each step runs in its own transaction. Before migrating an existing database, `Database::open` writes a copy alongside it (`projects.db.backup-v<N>`) with `VACUUM INTO`. A database from a *newer* schema is refused and left untouched.
- **API:** `open`, `open_in_memory`, `create_project`, `get_project`, `update_project`, `set_status`, `archive_project`, `list_projects(&ProjectQuery)`, `list_tags(TagKind)` and `list_groups`.
- Timestamps are stored as UTC through chrono and displayed in local time.

### import.rs, scan.rs and github.rs

`scan::scan_with_progress` and `github::fetch_repos` each produce a list of `import::Candidate`s. `import::plan` then compares each candidate with the existing projects and returns `Plan::New`, `Plan::Update { merged, changes, .. }` or `Plan::UpToDate`. Matching uses `dir_key` and `repo_key`, which normalize paths and URLs. On Windows, `github::quiet_command` runs `gh` without flashing a console window.

### app.rs

Views never touch the database. Each frame, the UI pushes `Action`s (Select, New, Edit, Save, Archive, filters, imports, status choices, and so on) into a list. After layout, `TrackerApp::handle` applies them, and `reload()` re-runs the query. The main view is `View::Empty`, `View::Detail(id)`, `View::Edit { .. }` or `View::Import(..)`. While you are editing or importing, the list and the toolbar actions are disabled, so unsaved input can't be lost.

Imports run on a background thread. The result comes back over an `mpsc` channel, which is checked every frame, and a shared `scan::Progress` provides the live counters and cancellation. The status dialog is a `StatusQueue` of project ids, drawn as an `egui::Window` on top of the main view.

## Tests

There are 31 unit tests across `model.rs`, `db.rs`, `import.rs`, `scan.rs` and `github.rs`. They cover:

- validation, tag parsing and group normalization
- CRUD, tag sharing and cleanup
- search, filtering (including group prefixes) and sorting
- archiving and `set_status`
- persistence across connections, and schema-version handling, including a v1→v2 migration with a backup
- URL and path matching, and merge plans
- repository discovery on a temporary folder tree, including skipped folders, nested repos, worktrees, README summaries, progress and cancellation
- parsing of `gh` JSON

The GUI has no automated tests.
