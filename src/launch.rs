//! Opening and running projects: file explorer, editor, terminal, and the
//! project's run command.
//!
//! Everything here starts a separate process and returns immediately; nothing
//! waits for the launched program to finish.

use crate::model::Project;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Folders used as `CARGO_TARGET_DIR` when the tracker runs *itself*, so the
/// new build doesn't try to overwrite the executable that is currently running
/// (Windows locks it, and `cargo run` fails with "Access is denied"). Two are
/// needed so a copy launched from a launched copy also avoids its parent.
pub const SELF_TARGET_DIRS: [&str; 2] = ["target/hub-launch", "target/hub-launch-alt"];

/// The build folder for running the tracker's own source in `dir`: whichever
/// of [`SELF_TARGET_DIRS`] does not hold the running executable.
pub fn self_target_dir(dir: &Path) -> PathBuf {
    let exe = std::env::current_exe()
        .and_then(|e| e.canonicalize())
        .unwrap_or_default();
    let [a, b] = SELF_TARGET_DIRS.map(|d| dir.join(d));
    let inside = |d: &Path| d.canonicalize().is_ok_and(|d| exe.starts_with(d));
    if inside(&a) { b } else { a }
}

/// A `Command` that won't flash a console window when run from the GUI on Windows.
pub fn quiet_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// The project's local directory, if it is set and exists on this computer.
pub fn project_dir(p: &Project) -> Result<PathBuf, String> {
    let dir = p
        .local_dir
        .as_deref()
        .ok_or("This project has no local directory.")?;
    let path = PathBuf::from(dir);
    if path.is_dir() {
        Ok(path)
    } else {
        Err(format!("{dir} does not exist on this computer."))
    }
}

/// A default run command guessed from the project's technologies, used when
/// the project has none of its own.
pub fn suggested_command(technologies: &[String]) -> Option<&'static str> {
    let has = |t: &str| technologies.iter().any(|x| x.eq_ignore_ascii_case(t));
    let open = |file: &'static str| -> &'static str {
        if cfg!(windows) {
            match file {
                "project.godot" => "start \"\" project.godot",
                _ => "start \"\" index.html",
            }
        } else {
            match file {
                "project.godot" => "xdg-open project.godot",
                _ => "xdg-open index.html",
            }
        }
    };
    if has("Rust") {
        Some("cargo run")
    } else if has("Godot") {
        Some(open("project.godot"))
    } else if has("Go") {
        Some("go run .")
    } else if has("C#") {
        Some("dotnet run")
    } else if has("TypeScript") || has("JavaScript") {
        Some("npm start")
    } else if has("HTML") {
        Some(open("index.html"))
    } else {
        None
    }
}

/// The command "Run" would execute: the project's own, else the suggestion.
pub fn effective_command(p: &Project) -> Option<String> {
    p.run_command
        .clone()
        .or_else(|| suggested_command(&p.technologies).map(str::to_string))
}

/// Whether `dir` is the source folder of this running tracker (its
/// executable lives somewhere inside `dir`, e.g. `dir/target/debug`).
pub fn is_this_app(dir: &Path) -> bool {
    let (Ok(exe), Ok(dir)) = (
        std::env::current_exe().and_then(|e| e.canonicalize()),
        dir.canonicalize(),
    ) else {
        return false;
    };
    exe.starts_with(dir)
}

fn spawn_error(what: &str, e: io::Error) -> String {
    if e.kind() == io::ErrorKind::NotFound {
        format!("Could not {what}: program not found.")
    } else {
        format!("Could not {what}: {e}")
    }
}

/// Show the folder in the system file manager.
pub fn open_folder(dir: &Path) -> Result<(), String> {
    let program = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(program)
        .arg(dir)
        .spawn()
        .map(drop)
        .map_err(|e| spawn_error("open the folder", e))
}

/// Open the folder in VS Code (`code` must be on PATH).
pub fn open_in_editor(dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // `code` is a .cmd script on Windows, so it has to go through cmd.exe.
        let found = quiet_command("where.exe")
            .arg("code")
            .output()
            .is_ok_and(|o| o.status.success());
        if !found {
            return Err(
                "VS Code's `code` command was not found. In VS Code, run \"Shell Command: \
                 Install 'code' command in PATH\", or reinstall with the PATH option."
                    .into(),
            );
        }
        quiet_command("cmd.exe")
            .raw_arg(format!("/C code \"{}\"", dir.display()))
            .spawn()
            .map(drop)
            .map_err(|e| spawn_error("start VS Code", e))
    }
    #[cfg(not(windows))]
    {
        Command::new("code")
            .arg(dir)
            .spawn()
            .map(drop)
            .map_err(|e| spawn_error("start VS Code", e))
    }
}

/// Open a terminal in the folder (Windows Terminal if installed, else cmd).
pub fn open_terminal(dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        match Command::new("wt.exe").arg("-d").arg(dir).spawn() {
            Ok(_) => Ok(()),
            Err(_) => Command::new("cmd.exe")
                .current_dir(dir)
                .creation_flags(CREATE_NEW_CONSOLE)
                .spawn()
                .map(drop)
                .map_err(|e| spawn_error("open a terminal", e)),
        }
    }
    #[cfg(not(windows))]
    {
        Command::new("x-terminal-emulator")
            .current_dir(dir)
            .spawn()
            .map(drop)
            .map_err(|e| spawn_error("open a terminal", e))
    }
}

/// Run `command` in `dir`, in its own console window that stays open
/// afterwards so output and errors can be read. When `this_app` is true the
/// build goes to [`self_target_dir`] instead of clashing with the running exe.
pub fn run(dir: &Path, command: &str, this_app: bool) -> Result<(), String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let mut cmd = Command::new("cmd.exe");
        cmd.creation_flags(CREATE_NEW_CONSOLE)
            .raw_arg(format!("/K {command}"));
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    };
    cmd.current_dir(dir);
    if this_app {
        cmd.env("CARGO_TARGET_DIR", self_target_dir(dir));
    }
    cmd.spawn()
        .map(drop)
        .map_err(|e| spawn_error("run the project", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProjectStatus;
    use chrono::Utc;

    fn project(dir: Option<&str>, techs: &[&str], run: Option<&str>) -> Project {
        Project {
            id: 1,
            name: "p".into(),
            description: String::new(),
            repo_url: None,
            local_dir: dir.map(Into::into),
            group: None,
            status: ProjectStatus::Active,
            technologies: techs.iter().map(|s| s.to_string()).collect(),
            skills: vec![],
            labels: vec![],
            next_action: None,
            run_command: run.map(Into::into),
            favorite: false,
            purpose: Default::default(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn run_command_prefers_projects_own() {
        assert_eq!(
            effective_command(&project(None, &["rust"], None)).as_deref(),
            Some("cargo run")
        );
        assert_eq!(
            effective_command(&project(None, &["Rust"], Some("cargo run --release"))).as_deref(),
            Some("cargo run --release")
        );
        assert_eq!(effective_command(&project(None, &["Python"], None)), None);
        assert!(suggested_command(&["Godot".into()]).unwrap().contains("project.godot"));
    }

    #[test]
    fn project_dir_requires_existing_folder() {
        assert!(project_dir(&project(None, &[], None)).is_err());
        assert!(project_dir(&project(Some("Z:/surely/not/here"), &[], None)).is_err());
        let here = env!("CARGO_MANIFEST_DIR");
        assert_eq!(
            project_dir(&project(Some(here), &[], None)).unwrap(),
            PathBuf::from(here)
        );
    }

    #[test]
    fn recognizes_its_own_source_folder() {
        // Test binaries live in <crate>/target/..., just like the app.
        assert!(is_this_app(Path::new(env!("CARGO_MANIFEST_DIR"))));
        assert!(!is_this_app(&std::env::temp_dir()));
        // The test exe is in target/debug, not a hub-launch folder.
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(self_target_dir(here), here.join(SELF_TARGET_DIRS[0]));
    }
}
