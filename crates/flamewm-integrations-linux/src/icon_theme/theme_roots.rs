//! Theme search roots, inheritance chains and configured theme names.

use super::*;

/// Value of `key` inside `[section]` of an INI-style text (KDE `kdeglobals`,
/// GTK `settings.ini`). Empty values count as absent.
#[must_use]
pub fn parse_ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            name.trim().clone_into(&mut current);
            continue;
        }
        if current != section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let value = v.trim();
            if k.trim() == key && !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// Configured icon theme under an XDG config home: KDE `kdeglobals`
/// `[Icons] Theme=` first, then GTK 3 `settings.ini` `gtk-icon-theme-name=`.
#[must_use]
pub fn configured_icon_theme(config_home: &Path) -> Option<String> {
    let kde = config_home.join("kdeglobals");
    let configured = match fs::read_to_string(&kde) {
        Ok(text) => parse_ini_value(&text, "Icons", "Theme"),
        Err(error) => {
            eprintln!(
                "flamewm: icon theme config {} unreadable: {error}; trying GTK settings; blast_radius=works:gtk-settings,ui|degraded:kde-configured-theme",
                kde.display()
            );
            None
        }
    };
    if configured.is_some() {
        return configured;
    }
    let gtk = config_home.join("gtk-3.0/settings.ini");
    match fs::read_to_string(&gtk) {
        Ok(text) => parse_ini_value(&text, "Settings", "gtk-icon-theme-name"),
        Err(error) => {
            eprintln!(
                "flamewm: icon theme config {} unreadable: {error}; using bundled default; blast_radius=works:ui,icon-lookup|degraded:configured-icon-theme",
                gtk.display()
            );
            None
        }
    }
}

/// Cycle-safe recursive `Inherits` expansion. `hicolor` is always the final
/// fallback. `loader` maps a theme name to its parsed index (or `None`).
pub fn inheritance_chain(
    start: &str,
    loader: &dyn Fn(&str) -> Option<IconThemeIndex>,
) -> Vec<String> {
    let mut chain = Vec::new();
    let mut visiting: Vec<String> = Vec::new();
    expand(start, loader, &mut chain, &mut visiting);
    if !chain.iter().any(|name| name == "hicolor") {
        chain.push("hicolor".to_owned());
    }
    chain
}

/// Recursion bound for `Inherits`. A planted chain of theme directories must not exhaust the stack.
const MAX_INHERITS_DEPTH: usize = 64;
/// Bound on the expanded chain. Each entry costs a directory probe per icon root.
const MAX_INHERITS_CHAIN: usize = 256;

pub(super) fn expand(
    name: &str,
    loader: &dyn Fn(&str) -> Option<IconThemeIndex>,
    chain: &mut Vec<String>,
    visiting: &mut Vec<String>,
) {
    if name.is_empty()
        || visiting.len() >= MAX_INHERITS_DEPTH
        || chain.len() >= MAX_INHERITS_CHAIN
        || chain.iter().any(|item| item == name)
        || visiting.iter().any(|item| item == name)
    {
        return;
    }
    visiting.push(name.to_owned());
    chain.push(name.to_owned());
    if let Some(index) = loader(name) {
        for parent in index.inherits {
            expand(&parent, loader, chain, visiting);
        }
    }
    visiting.pop();
}

/// Drop empty paths and later duplicates, keeping first-seen order.
pub(crate) fn unique_paths(values: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut unique = Vec::new();
    for value in values {
        if !value.as_os_str().is_empty() && !unique.contains(&value) {
            unique.push(value);
        }
    }
    unique
}

/// `true` when a theme-provided relative path (a `Directories=` entry such as `16x16/apps`, or a
/// theme name) only descends. An absolute path or a `..` component would make `join` leave the
/// icon root: `join("/x")` discards the base entirely.
pub(super) fn is_relative_subpath(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path).components().all(|part| {
            matches!(
                part,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}

/// Theme directory under one icon root. Exact name first, then a
/// case-insensitive match so `Breeze` finds an installed `breeze`.
pub(super) fn theme_dir(root: &Path, theme: &str) -> Option<PathBuf> {
    #[cfg(test)]
    THEME_DIR_CALLS.with(|c| c.set(c.get() + 1));
    // A theme is one directory name. An absolute or parent-relative name would make `join` escape the
    // icon root (`/` discards it) and turn the index walk into a scan of an arbitrary tree.
    if theme.is_empty() || theme.contains(['/', '\\']) || matches!(theme, "." | "..") {
        return None;
    }
    let exact = root.join(theme);
    if exact.is_dir() {
        return Some(exact);
    }
    fs::read_dir(root).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name();
        let path = entry.path();
        (name.to_string_lossy().eq_ignore_ascii_case(theme) && path.is_dir()).then_some(path)
    })
}

/// `(root, theme dir)` for every root that carries `theme`, in root order. Each root is
/// probed once; callers keep the result instead of calling [`theme_dir`] again.
pub(super) fn locate_theme(roots: &[PathBuf], theme: &str) -> Vec<(PathBuf, PathBuf)> {
    roots
        .iter()
        .filter_map(|root| theme_dir(root, theme).map(|dir| (root.clone(), dir)))
        .collect()
}

/// Search roots: `$HOME/.icons`, `$XDG_DATA_HOME/icons`, each
/// `$XDG_DATA_DIRS/icons`. Returned roots may not exist; callers skip missing.
#[must_use]
pub fn search_roots(data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = flamewm_api::paths::home_dir() {
        roots.push(home.join(".icons"));
    }
    for data_dir in data_dirs {
        roots.push(data_dir.join("icons"));
    }
    // Roots are always non-empty (`join` appends a component), so the
    // empty-path filter in `unique_paths` never drops anything here.
    unique_paths(roots)
}
