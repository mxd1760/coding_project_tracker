# Project Tracker

A small desktop app for keeping track of personal coding projects: what each one is, where it lives, what state it's in, which technologies it uses, which skills it exercises, and what to do next.

It can import projects from your local folders and from your GitHub account, and it keeps your folder layout as a browsable tree.

It is a native GUI built with Rust and [egui/eframe](https://github.com/emilk/egui), and it stores data in a local SQLite database.

## Features

- **Projects** have a name, description, status, group, technologies, skills, next action, run command, repository URL, local directory, and created/last-modified timestamps.
- **Launch projects** from the detail view, or by right-clicking a project in the list:
  - **▶ Run** runs the project's run command in its local directory, in a new console window that stays open so you can read the output. If no run command is set, one is suggested from the technologies, for example `cargo run` for Rust, opening `project.godot` for Godot, `go run .`, `dotnet run` or `npm start`.
  - **📂 Open folder**, **Open in <editor>**, and **Terminal** (Windows Terminal if it's installed, otherwise cmd). The editor button follows the project's **Editor** field: VS Code (needs the `code` command on PATH), Android Studio (found in its usual install folders, the JetBrains Toolbox script, or PATH), or a custom command line, where the folder goes at the end or wherever you write `{dir}`. Left on Automatic, Android projects (an `AndroidManifest.xml`, or the Android or Kotlin technology) open in Android Studio and everything else in VS Code.
  - **Running the tracker from itself:** when a project's folder is the tracker's own source, Run builds into `target/hub-launch` (or `target/hub-launch-alt`) instead of `target/debug`. On Windows the running exe is locked, so a normal `cargo run` would fail with "Access is denied". Both copies use the same database.
- **Statuses:** each project has exactly one: **Planned**, **Active**, **Paused**, **Complete**, **Archived** (put away and kept for reference), **Abandoned** (stopped for good), **Unknown** (looked at, but you can't tell where it stands) and **Unset** (not looked at yet). Each status has a colored badge and a short description. Set a status with the numbered buttons in the detail view, by right-clicking a project, or by pressing **1–7** with projects selected. What kind of project something is, such as a tutorial or an experiment, is a label rather than a status.
- **Purpose** is a second, separate judgment: what you want out of a project. **Showcase** is worth investing in: a portfolio piece, or something to publish or monetize. **Workshop** is kept but isn't where your effort goes: practice, experiments, small tools, other people's code. **Undecided** is the default. A Complete project can be Showcase (polish and publish it), and an Active one can be Workshop. Showcase projects get a ◆ after their name in the list. Set a purpose with the buttons in the detail view, by right-clicking a project, or with **S**, **W** or **U** when projects are selected. To decide a whole collection at once, right-click a folder in the tree or a section heading and choose **Set purpose of all N**. **Appraise (N)** in the toolbar then walks through the Undecided projects in the current list one at a time: **S** Showcase, **W** Workshop, **Space** skip, **1–7** fix the status, **Esc** stop.
- **Show or hide statuses and purposes:** the **Show:** row under the toolbar has a chip per status with its project count. Click a chip to show or hide that status, or right-click it to show only that status. **All** shows everything, and **Default** hides Archived and Abandoned again, which is how the list starts. The **Purpose:** chips on the same row work the same way.
- **Favorites** are for programs you use regularly. Add or remove one with the star button in the detail view, or by right-clicking a project in the list. Favorites are pinned in a section at the top of the list, with a **▶** button to run them straight away, and they also stay in their usual place below. Being a favorite is separate from status, so a Complete project can be one too. The pinned section follows the current filters.
- **Groups** are folder-style paths such as `Rust/Tinkering Projects`, one per project. In the **Folders** layout, the project list is a collapsible tree like a file explorer. You can filter by a group, which includes any groups nested inside it, either from the toolbar or by clicking the group in a project's details.
- **Labels** are your own collections, such as "game jam", "portfolio" or "maybe duplicate". A project can have any number of them, so it can be in several collections at once alongside its folder group. Add labels in the edit form or in bulk (see below), filter by one from the toolbar, or switch the list to the **Labels** layout to see one section per label.
- **Select several projects** in the list like in a file explorer: **Ctrl-click** adds or removes one, **Shift-click** selects a range, **Ctrl+A** selects everything listed, **↑/↓** move the selection, and **Esc** clears it. With two or more selected, the main view changes to a bulk panel:
  - set the status of all of them
  - add them to or remove them from favorites
  - move them to a group, or take them out of their group
  - add or remove labels and technologies
  - compare them side by side: status, group, labels, technologies, last modified, folder and repository
- **Find duplicates** lists groups of projects that look like copies of each other. These are projects with similar names (ignoring case, punctuation and endings like "old", "copy" or "v2"; by default numbered versions such as "game2" count too), the same repository, or the same local folder. **Compare and merge…** selects a group and opens the side-by-side view. There, **Keep** merges the others into the chosen project. It gains any fields it's missing and all of their technologies, skills and labels. The others are set to Archived and labeled `duplicate`, so they disappear from the duplicate list but nothing is deleted. **Merge and delete the others** does the same merge and then deletes the others, for entries that are really one project.
- **Rename** a group, label, technology or skill everywhere at once, for example to fix a typo. Right-click a folder in the tree, a heading in the Labels layout (or the technology headings in Flat), or a group or tag in a project's details, and choose **Rename…**. Renaming a group also renames the groups inside it. Renaming to a name that already exists merges the two.
- **Suggestions while typing:** group and tag fields (in the edit form, the bulk panel and the rename dialog) drop down the existing names that match what you've typed. Matches that start with your text come first. **↑/↓** pick one, **Enter** or **Tab** accepts it, and **Esc** closes the list, or you can click one. In tag lists the dropdown completes the entry you're typing and leaves out tags already in the list. With an empty entry it shows every tag you haven't used yet.
- **Create and edit** projects in a form. Validation reports every problem at once: the name is required (200 characters at most), the repository URL must be `http(s)://` with a host, and each tag can be 60 characters at most.
- **Tags:** technologies, skills and labels are entered as comma-separated lists. Duplicates are removed without regard to case, and whitespace is tidied. A tag that no project uses any more is deleted.
- **Archive or delete:** putting a project away (Archived or Abandoned) hides it from the default list, and you can bring it back by changing its status. **🗑 Delete…** (in the details, the right-click menu, the bulk view, or the **Del** key) removes projects from the tracker for good after asking. Folders on disk and GitHub repositories are never touched.
- **Search, filter and sort** using the toolbar:
  - text search on name and description (case-insensitive, and `%` and `_` match literally)
  - show or hide each status and each purpose, or show favorites only
  - filter by group, by one label, by one technology, and/or by one skill. Clicking a tag chip in the detail view applies that filter.
  - sort by **status** (the default: Active first, then Planned, Paused, Unset, Unknown, Complete, Abandoned, Archived), last modified, name, or **technology**
  - The list has three layouts: **Labels** (the default: one collapsible section per label, plus "No label"), **Folders** (a tree; the sort applies inside each folder), and **Flat**. **Clear filters** switches to Flat, so every project is listed exactly once. In Flat, the status and technology sorts split the list under headings. Under a technology or label heading, a project with several appears under each one.
- **Detail view:** the repository link opens in the browser. The local directory has a "Copy" button and shows a warning if the folder doesn't exist on this computer.
- **Icon:** the app icon is drawn in code. It's used for the window and is also embedded in the Windows `.exe` at build time, so Explorer and desktop shortcuts show it.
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

If the GitHub CLI is signed in, the scan also checks each GitHub remote against your account. Repos owned by someone else are marked as **someone else's**, for example a clone of another person's project, and repos that are forks on GitHub are marked as **forks**.

The scan reads `.git` files directly and doesn't run `git`. It skips hidden folders, `node_modules`, `target`, `venv` and `__pycache__`, and it doesn't follow symlinks or junctions. It doesn't look inside a repository once it has found one, so submodules and nested repos are not listed separately. The scan runs in the background and shows live progress. The first scan of a large tree on a slow drive can take a few minutes; later scans are much faster.

### From GitHub: **Import from GitHub**

This lists up to 1000 repositories owned by the account the [GitHub CLI](https://cli.github.com) is signed in to. It needs `gh` installed and `gh auth login` run once. It imports the name, URL, description, primary language (as a technology), last push time, and whether the repo is archived or a fork.

### Reviewing and matching

Nothing is saved until you review the list and click **Import N selected**. Each repository is matched against the projects you already track, by local directory or by repository URL. SSH and HTTPS URLs for the same repo count as a match. Each row then shows one of three results:

- **New project:** creates a project with status **Unset**.
- **Add … to "X":** an existing project gains only the fields it has empty (local directory, URL, group, description) and any technologies it lacks. Nothing you've entered is overwritten, and its status is never changed.
- **Already tracked:** there is nothing to add.

Which rows are pre-checked:

- every repo that adds information to a project you already track
- new repos that are your own work. For GitHub, that means repos pushed in the last year.
- Forks and other people's repos are listed but not pre-checked.

**Select all mine** checks every repo that isn't a fork or someone else's and unchecks the rest, so it imports all your own work in one click. **Show forks and others' repos** hides or shows the rest.

After an import, a **Choose a status** dialog goes through each new project one by one. It shows the project's folder, repository and last activity, and you pick a status by clicking or by pressing **1–7**. **Skip** (or **S**) leaves the project Unset. **Stop** (or **Esc**) ends the dialog, and **Assign statuses (N)** in the toolbar picks up the remaining Unset projects later.

A typical first run: import your code folder, which gives local projects and their groups, then import from GitHub. GitHub then fills in descriptions for the clones it recognizes and offers to add the repos you don't have locally.

### Watched folders and the 📥 Inbox

New projects are usually made outside the tracker (`cargo new`, `uv init`, Android Studio, Godot). To pick them up without another manual import, add the folders you work in under **👁 Watched folders…** (or click **👁 Watch this folder** after importing a folder). For each folder:

- **Scan at startup:** the folder is checked in the background each time the app starts. In these folders, direct subfolders that have a project file (`Cargo.toml`, `pyproject.toml`, `project.godot`, `build.gradle`, …) but no git repository yet also count. Keep this to the few folders you create projects in, because a large folder on a slow drive takes a while.
- **Group prefix:** the group of the folder itself. It's put in front of the groups found inside it, so watching a subfolder still gives full group paths. When you add a folder inside another watched folder, the prefix is filled in for you.

**Check now** checks every watched folder, with progress and Cancel. Projects you don't track yet show up in **📥 Inbox (N)** in the toolbar. Nothing is added automatically: import the ones worth tracking (with the usual status dialog), or **Dismiss** the rest. Dismissed folders stay out of the inbox until you **Clear** them in the Watched folders window.

## Building and running

You need a recent stable Rust toolchain, because the crate uses edition 2024.

```sh
cargo run            # debug build (a console window also appears)
cargo run --release  # release build (no console window on Windows)
cargo test           # library tests (model, db, import, dupes, selection, scan, github parsing, icon)
```

SQLite is compiled in through `rusqlite`'s `bundled` feature, so no system SQLite library is needed. On Windows, `build.rs` embeds the icon with `winresource`, which uses the Windows SDK's resource compiler. If that's missing, the build still succeeds with a warning and the `.exe` keeps the default icon. The GitHub import needs the `gh` CLI; everything else works without it.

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
  lib.rs       library crate `project_tracker`: everything except the GUI
  model.rs     domain types, form validation, group helpers, query description (no I/O)
  db.rs        all SQL: schema migrations, CRUD, bulk changes and queries on `Database`
  import.rs    import candidates; matching against tracked projects and merge plans (no I/O)
  dupes.rs     finding likely duplicate projects and merging them (no I/O)
  selection.rs list selection: click, Ctrl/Shift-click and arrow-key rules (no I/O)
  scan.rs      finding git repos (and project folders without git) on disk and reading their metadata
  watch.rs     watched folders and the new-projects inbox: what counts as new (no SQL)
  github.rs    `gh repo list` / `gh api user` wrappers and JSON parsing
  launch.rs    opening folders, editor and terminal; running projects; self-launch detection
  icon.rs      the app icon, drawn in code, plus a .ico writer (no dependencies)
  main.rs      binary: resolves the DB path, opens it, starts eframe
  app.rs       egui UI: `TrackerApp` state, views, and the `Action` loop
build.rs       embeds the icon from icon.rs in the Windows .exe
```

The package is named `coding_project_tracker`, while both the library and the binary are named `project_tracker`.

### model.rs

- `ProjectStatus`, `Purpose` (showcase, workshop, undecided) and `TagKind` (technology, skill, label) are enums. They are stored as stable lowercase strings (`as_str` / `parse`). `ProjectStatus::ASSIGNABLE` is every status except `Unset`, in the order of the 1–7 keys. `ProjectStatus::SHELVED` lists the put-away statuses that are hidden by default.
- `Project` is a saved row, with tags loaded.
- `ProjectForm` holds the raw text typed into the form. `ProjectForm::validate()` returns a normalized `ProjectData` or a list of every error.
- `ProjectData` holds validated fields and is the input to `create_project` and `update_project`.
- `normalize_group` and `groups_with_ancestors` are helpers for group paths, which are always stored `/`-separated.
- `ProjectQuery` and `SortOrder` describe a list request. `hidden_statuses` and `hidden_purposes` list the statuses and purposes to leave out. The default hides the shelved statuses and sorts by status (Active first, via `ProjectStatus::sort_rank`), with the most recently modified first within each status. `ProjectQuery::all()` and `ProjectQuery::only(status)` are shortcuts.

### db.rs

- **Schema:** `projects` (including the nullable `group_path`, `run_command` and `editor`, the `favorite` flag and `purpose`), `tags` (`kind` + `name COLLATE NOCASE`, unique together; technologies, skills and labels), and the join table `project_tags` (`ON DELETE CASCADE`). Foreign keys are enabled on every connection, except while migrating.
- **Migrations:** `MIGRATIONS` is an append-only list, and its version is tracked in `PRAGMA user_version`. The current version is 9: v2 added `group_path`, v3 added `run_command`, v4 added `favorite`, v5 rebuilt `tags` without its technology/skill-only CHECK so that labels fit, v6 added `purpose` and turned the old Tutorial and Experiment statuses into labels (those projects became Archived and Workshop), v7 added `editor`, v8 added `ownership`, and v9 added the `watched_folders` and `dismissed_paths` tables. Each step runs in its own transaction, with foreign keys off (rebuilding a table means dropping it, which would otherwise cascade) and a `PRAGMA foreign_key_check` before it commits. Before migrating an existing database, `Database::open` writes a copy alongside it (`projects.db.backup-v<N>`) with `VACUUM INTO`. A database from a *newer* schema is refused and left untouched.
- **API:** `open`, `open_in_memory`, `create_project`, `get_project`, `update_project`, `set_status`, `set_favorite`, `archive_project`, `list_projects(&ProjectQuery)`, `list_tags(TagKind)`, `list_groups`, `status_counts`, `purpose_counts`, `rename_group` and `rename_tag`. The bulk methods `set_status_many`, `set_group_many`, `set_favorite_many`, `set_purpose_many`, `add_tag` and `remove_tag` each run in one transaction. `delete_projects` removes projects and their tag links. `merge_projects` saves the merged keeper and archives and labels the others, all or nothing; an Undecided keeper takes the others' purpose. `list_projects` loads every listed project's tags with a single query.
- Timestamps are stored as UTC through chrono and displayed in local time.

### import.rs, scan.rs and github.rs

`scan::scan_with_progress` and `github::fetch_repos` each produce a list of `import::Candidate`s. `import::plan` then compares each candidate with the existing projects and returns `Plan::New`, `Plan::Update { merged, changes, .. }` or `Plan::UpToDate`. Matching uses `dir_key` and `repo_key`, which normalize paths and URLs. `import::mark_foreign` and `import::apply_github_info` flag forks and other people's repos in a local scan; `github::flag_ownership` runs both. `watch::run` checks the watched folders on a background thread (`scan::find_git_repos`, plus `scan::find_marker_projects` for Scan-at-startup folders), and `watch::new_candidates` keeps only what isn't tracked, dismissed, or a folder containing a tracked project. On Windows, `launch::quiet_command` runs helper processes such as `gh` without flashing a console window.

### launch.rs

`project_dir`, `effective_command` (the project's own command, else `suggested_command`), `open_folder`, `open_in_editor`, `open_terminal` and `run`. `is_this_app` checks whether the running exe lives inside a project's folder. `self_target_dir` then picks a `CARGO_TARGET_DIR` that doesn't contain the running exe.

### app.rs

Views never touch the database. Each frame, the UI pushes `Action`s (clicks, New, Edit, Save, bulk changes, filters, imports, status choices, merges, and so on) into a list. After layout, `TrackerApp::handle` applies them, and `reload()` re-runs the query. The main view is `View::Empty`, `View::Detail(id)`, `View::Edit { .. }`, `View::Import(..)`, `View::Bulk` (two or more selected) or `View::Duplicates(..)`. The list records the order it drew projects in (`list_order`), which Shift-click ranges and the arrow keys use; see `selection.rs`. While you are editing or importing, the list and the toolbar actions are disabled, so unsaved input can't be lost.

Imports run on a background thread. The result comes back over an `mpsc` channel, which is checked every frame, and a shared `scan::Progress` provides the live counters and cancellation. The status dialog is a `StatusQueue` of project ids, drawn as an `egui::Window` on top of the main view.

## Tests

There are 59 unit tests across `model.rs`, `db.rs`, `import.rs`, `dupes.rs`, `selection.rs`, `scan.rs`, `github.rs`, `launch.rs` and `icon.rs`. They cover:

- validation, tag parsing and group normalization
- CRUD, tag sharing and cleanup
- search, filtering (including group prefixes) and sorting (including by status and by technology)
- fork and someone-else's detection
- run-command suggestions and self-launch detection
- archiving, `set_status`, favorites, status visibility and status counts
- bulk status, group, favorite, purpose and tag changes, and labels
- renaming groups (with nested groups) and tags (including merging into an existing one)
- type-ahead suggestions for single values and tag lists
- duplicate detection (name keys, repositories, folders, numbered versions) and merging
- click, Ctrl/Shift-click and arrow-key selection
- the .ico file layout
- persistence across connections, and schema-version handling, including a v1 migration with a backup and the v4→v5 tags rebuild
- URL and path matching, and merge plans
- repository discovery on a temporary folder tree, including skipped folders, nested repos, worktrees, README summaries, progress and cancellation
- parsing of `gh` JSON

The GUI has no automated tests.
