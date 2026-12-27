//! Session-scoped `default` cursor theme.
//!
//! Cursor loaders (libXcursor, libwayland-cursor, Qt, Chromium) fall back to the theme named
//! `default` when a request names no theme or one that is not installed. `/usr/share/icons/default`
//! inherits Adwaita, so that fallback shows Adwaita. This module writes a tiny theme under
//! `$XDG_RUNTIME_DIR` whose `Inherits` names the selected theme, and the session prepends its root
//! to `XCURSOR_PATH`. The file lives only for this login and is never user configuration.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Directory under `$XDG_RUNTIME_DIR/flamewm` that holds the fallback theme root.
pub const CURSOR_FALLBACK_DIR: &str = "cursors";

/// Root of the fallback theme for this login, or `None` without a usable `XDG_RUNTIME_DIR`.
#[must_use]
pub fn cursor_fallback_root(runtime_dir: Option<&str>) -> Option<PathBuf> {
    runtime_dir
        .filter(|dir| Path::new(dir).is_absolute())
        .map(|dir| Path::new(dir).join("flamewm").join(CURSOR_FALLBACK_DIR))
}

/// True when `theme` can be named in an `Inherits=` line and is not `default` itself, which would
/// make the fallback inherit from itself.
#[must_use]
pub fn fallback_theme_valid(theme: &str) -> bool {
    !theme.is_empty()
        && theme != "default"
        && theme.trim() == theme
        && !theme.contains(['/', '\\', ',', '\n', '\r', '\0'])
}

/// Content of `default/index.theme` for `theme`.
#[must_use]
pub fn cursor_fallback_index(theme: &str) -> String {
    format!("[Icon Theme]\nName=default\nComment=FlameWM session fallback\nInherits={theme}\n")
}

/// Writes `root/default/index.theme` for `theme` (atomic rename, skipped when unchanged).
/// Returns `Ok(true)` when the file was written, `Ok(false)` when nothing changed or `theme` is not
/// a valid fallback target.
pub fn sync_cursor_fallback(root: &Path, theme: &str) -> io::Result<bool> {
    if !fallback_theme_valid(theme) {
        return Ok(false);
    }
    let dir = root.join("default");
    let index = dir.join("index.theme");
    let content = cursor_fallback_index(theme);
    if fs::read_to_string(&index).is_ok_and(|current| current == content) {
        return Ok(false);
    }
    fs::create_dir_all(&dir)?;
    let staged = dir.join(format!("index.theme.{}.tmp", std::process::id()));
    let written = fs::File::create(&staged).and_then(|mut file| file.write_all(content.as_bytes()));
    if let Err(error) = written {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    if let Err(error) = fs::rename(&staged, &index) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    Ok(true)
}

/// Session entry point for the fallback theme, used at startup and on every cursor theme change.
/// Writes the fallback for `theme` under the login's runtime root and returns the `XCURSOR_PATH` a
/// running process must adopt when the root is missing from `cursor_path` (for example when the
/// session started on `default`). `None` means nothing to change. An explicit `FLAMEWM_CURSOR_PATH`
/// (`explicit_path`) keeps the session isolated, so no fallback is written.
pub fn sync_session_fallback(
    runtime_dir: Option<&str>,
    explicit_path: bool,
    theme: &str,
    cursor_path: &str,
) -> io::Result<Option<String>> {
    let Some(root) = cursor_fallback_root(runtime_dir) else {
        return Ok(None);
    };
    if explicit_path || !fallback_theme_valid(theme) {
        return Ok(None);
    }
    sync_cursor_fallback(&root, theme)?;
    let root = root.display().to_string();
    if cursor_path.split(':').next() == Some(root.as_str()) {
        return Ok(None);
    }
    Ok(Some(if cursor_path.is_empty() {
        root
    } else {
        format!("{root}:{cursor_path}")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_needs_an_absolute_runtime_dir() {
        assert_eq!(cursor_fallback_root(None), None);
        assert_eq!(cursor_fallback_root(Some("run/user/1000")), None);
        assert_eq!(
            cursor_fallback_root(Some("/run/user/1000")),
            Some(PathBuf::from("/run/user/1000/flamewm/cursors"))
        );
    }

    #[test]
    fn default_and_malformed_names_are_not_fallback_targets() {
        assert!(fallback_theme_valid("Breeze_Light"));
        assert!(!fallback_theme_valid("default"));
        assert!(!fallback_theme_valid(""));
        assert!(!fallback_theme_valid("../evil"));
        assert!(!fallback_theme_valid("a,b"));
    }

    #[test]
    fn sync_writes_once_and_rewrites_on_change() {
        let root =
            std::env::temp_dir().join(format!("flamewm-cursor-fallback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(sync_cursor_fallback(&root, "Breeze_Light").ok(), Some(true));
        assert_eq!(
            sync_cursor_fallback(&root, "Breeze_Light").ok(),
            Some(false)
        );
        assert_eq!(sync_cursor_fallback(&root, "default").ok(), Some(false));
        assert_eq!(
            sync_cursor_fallback(&root, "MacTahoe-dark-cursors").ok(),
            Some(true)
        );
        let index = fs::read_to_string(root.join("default/index.theme")).unwrap_or_default();
        assert!(index.contains("Inherits=MacTahoe-dark-cursors\n"));
        let _ = fs::remove_dir_all(&root);
    }
}
