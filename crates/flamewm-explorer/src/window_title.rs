//! The Explorer window title: the current folder as a path, then the app name (Dolphin's caption
//! `<folder> — Dolphin`, with the full path and `~` for the home directory).

use std::path::Path;

/// Application part of the window title, after the em dash.
pub const APP_NAME: &str = "FlameWM Explorer";

/// `folder` shown as a path with `~` for `home`, followed by ` — FlameWM Explorer`.
#[must_use]
pub fn window_title(folder: &Path, home: Option<&Path>) -> String {
    let shown = match home.and_then(|home| folder.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => folder.display().to_string(),
    };
    format!("{shown} — {APP_NAME}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Placeholder home directory: the tests must not depend on the machine they run on.
    const HOME: &str = "/data/person";

    #[test]
    fn home_shows_as_tilde() {
        assert_eq!(
            window_title(Path::new(HOME), Some(Path::new(HOME))),
            "~ — FlameWM Explorer"
        );
    }

    #[test]
    fn folder_under_home_shows_tilde_and_relative_path() {
        assert_eq!(
            window_title(
                Path::new("/data/person/Documents/notes"),
                Some(Path::new(HOME))
            ),
            "~/Documents/notes — FlameWM Explorer"
        );
    }

    #[test]
    fn folder_outside_home_shows_the_full_path() {
        assert_eq!(
            window_title(Path::new("/srv/share"), Some(Path::new(HOME))),
            "/srv/share — FlameWM Explorer"
        );
    }

    #[test]
    fn sibling_with_home_as_text_prefix_is_not_under_home() {
        // Component-wise prefix: `/data/person2` is not inside `/data/person`.
        assert_eq!(
            window_title(Path::new("/data/person2/x"), Some(Path::new(HOME))),
            "/data/person2/x — FlameWM Explorer"
        );
    }

    #[test]
    fn unknown_home_shows_the_full_path() {
        assert_eq!(
            window_title(Path::new("/srv"), None),
            "/srv — FlameWM Explorer"
        );
    }
}
