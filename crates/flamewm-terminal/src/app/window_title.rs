//! The window title, following Konsole's caption: `<tab title> — FlameWM Terminal`.
//!
//! The tab title is the name the user set, else the title the program set with OSC 0/2, else Konsole's
//! default tab format `%d : %n` (short directory, then the foreground program). `~` stands for the home
//! directory, as in Konsole.

use std::path::Path;
use std::path::PathBuf;

use super::App;

/// Application part of the window title, after the em dash (Konsole's `— Konsole`).
pub(super) const APP_NAME: &str = "FlameWM Terminal";

/// The window title for the focused pane of the active tab.
///
/// `renamed` is the tab name set by the user and `program_title` the OSC title; a blank value counts as unset.
/// `dir` and `program` describe the foreground job; a missing one shows as `-`, as Konsole does.
pub(super) fn window_title(
    renamed: Option<&str>,
    program_title: Option<&str>,
    dir: Option<&Path>,
    program: Option<&str>,
    home: Option<&Path>,
) -> String {
    let body = if let Some(title) = renamed
        .or(program_title)
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        title.to_owned()
    } else {
        let dir = dir.map_or_else(|| "-".to_owned(), |dir| short_dir(dir, home));
        format!("{dir} : {}", program.unwrap_or("-"))
    };
    format!("{body} — {APP_NAME}")
}

/// Konsole's `%d`: `~` for the home directory, else the last path component (the whole path for `/`).
fn short_dir(dir: &Path, home: Option<&Path>) -> String {
    if home == Some(dir) {
        return "~".to_owned();
    }
    match dir.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => dir.display().to_string(),
    }
}

impl App {
    /// The title to show when it changed since the last call, else `None`, so the caller writes the
    /// window property only on a real change. Reads the focused pane's foreground job from `/proc`, and only when
    /// the focus moved or a key press or focused-pane output made the title's sources possibly change.
    pub(crate) fn take_window_title(&mut self) -> Option<String> {
        let focus = self
            .tabs
            .get(self.active)
            .map(|tab| (self.active, tab.focused));
        if !self.window_title_due && focus == self.window_title_focus {
            return None;
        }
        self.window_title_due = false;
        self.window_title_focus = focus;
        let title = self.current_window_title();
        if title == self.window_title {
            return None;
        }
        self.window_title.clone_from(&title);
        Some(title)
    }

    fn current_window_title(&self) -> String {
        let Some(tab) = self.tabs.get(self.active) else {
            return APP_NAME.to_owned();
        };
        let pane = tab.root.pane(tab.focused).or_else(|| tab.root.leaf());
        let program_title = pane.and_then(|pane| pane.session.screen.title.as_deref());
        let foreground = pane.and_then(|pane| pane.session.foreground_process());
        let home = std::env::var_os("HOME").map(PathBuf::from);
        window_title(
            tab.title.as_deref(),
            program_title,
            foreground.as_ref().map(|(dir, _)| dir.as_path()),
            foreground.as_ref().map(|(_, name)| name.as_str()),
            home.as_deref(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Placeholder home directory: the tests must not depend on the machine they run on.
    const HOME: &str = "/data/person";

    fn default_title(dir: Option<&str>, program: Option<&str>) -> String {
        window_title(
            None,
            None,
            dir.map(Path::new),
            program,
            Some(Path::new(HOME)),
        )
    }

    #[test]
    fn default_format_is_directory_then_program() {
        assert_eq!(
            default_title(Some("/data/person/src/app"), Some("vim")),
            "app : vim — FlameWM Terminal"
        );
    }

    #[test]
    fn home_directory_shows_as_tilde() {
        assert_eq!(
            default_title(Some(HOME), Some("bash")),
            "~ : bash — FlameWM Terminal"
        );
    }

    #[test]
    fn root_directory_shows_whole_path() {
        assert_eq!(
            default_title(Some("/"), Some("zsh")),
            "/ : zsh — FlameWM Terminal"
        );
    }

    #[test]
    fn unknown_directory_and_program_show_dashes() {
        assert_eq!(default_title(None, None), "- : - — FlameWM Terminal");
    }

    #[test]
    fn program_title_replaces_the_default_format() {
        let title = window_title(
            None,
            Some("  user@host: ~/work  "),
            Some(Path::new("/data/person/work")),
            Some("bash"),
            Some(Path::new(HOME)),
        );
        assert_eq!(title, "user@host: ~/work — FlameWM Terminal");
    }

    #[test]
    fn user_rename_beats_the_program_title() {
        let title = window_title(
            Some("Build"),
            Some("make: 3 jobs"),
            Some(Path::new("/data/person/work")),
            Some("make"),
            Some(Path::new(HOME)),
        );
        assert_eq!(title, "Build — FlameWM Terminal");
    }

    #[test]
    fn blank_program_title_falls_back_to_the_default_format() {
        let title = window_title(
            None,
            Some("   "),
            Some(Path::new("/data/person/work")),
            Some("bash"),
            Some(Path::new(HOME)),
        );
        assert_eq!(title, "work : bash — FlameWM Terminal");
    }

    #[test]
    fn directory_outside_home_shows_its_last_component() {
        assert_eq!(
            default_title(Some("/srv/projects/data"), Some("cargo")),
            "data : cargo — FlameWM Terminal"
        );
    }
}
