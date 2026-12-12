//! Typed-key editing shared by the single-line search fields: the sidebar search and the font picker filter.

/// Field-level search index: the sidebar page slug (from `nav::NAV_PAGES`) and the lowercased
/// labels and keywords of the controls that page actually shows. The page list only matches page
/// titles, so this lets a query like "dock opacity" or "night shift" find the page that owns the
/// control. Every word of the query must appear on the page, so terms do not need whole phrases.
const FIELD_SEARCH: [(&str, &[&str]); 19] = [
    (
        "theme",
        &[
            "accent color",
            "application appearance",
            "file manager",
            "icon theme",
            "custom cursor",
            "cursor theme",
            "cursor size",
            "pointer speed",
            "pointer acceleration",
            "keyboard layout",
            "install theme",
        ],
    ),
    (
        "start-menu",
        &[
            "start icon",
            "all programs button",
            "open in all programs",
            "search box",
            "launcher",
        ],
    ),
    (
        "surfaces",
        &[
            "custom surface",
            "surface opacity",
            "surface blur",
            "surface saturation",
            "outlines",
            "surface outline",
            "outline opacity",
            "outline thickness",
            "custom window outline",
            "window outline opacity",
            "liquid glass",
            "glass opacity",
            "glass blur",
            "glass preset",
            "reduce transparency",
            "reset glass",
            "taskbar material",
            "taskbar opacity",
            "taskbar tint",
            "accent opacity",
            "corner radius",
            "surface padding",
            "widget opacity",
            "window decoration",
            "titlebar button style",
            "render backend",
        ],
    ),
    (
        "animations",
        &[
            "animation speed",
            "start menu style",
            "start menu animation",
            "window open style",
            "window open animation",
            "window close style",
            "minimize style",
            "minimize animation",
            "maximize style",
            "maximize animation",
        ],
    ),
    (
        "lock-screen",
        &[
            "lock background color",
            "background image",
            "background blur",
            "background darkening",
            "dim",
            "clock format",
            "show date",
            "show username",
            "avatar",
            "idle timeout",
        ],
    ),
    (
        "screensaver",
        &[
            "screensaver mode",
            "start after lock",
            "turn displays off",
            "ribbon count",
            "ribbon width",
        ],
    ),
    (
        "desktop",
        &[
            "wallpaper",
            "wallpaper fit",
            "share wallpaper",
            "sticky notes",
            "organize downloads",
            "desktop entry size",
            "focus follows mouse",
            "titlebars",
            "show content while dragging",
            "window margin",
            "snap preview",
            "selection rectangle opacity",
            "selection opacity",
            "snap opacity",
            "window layout preview opacity",
        ],
    ),
    (
        "taskbar",
        &[
            "custom panel",
            "taskbar edge",
            "taskbar size",
            "taskbar layout",
            "separate taskbar",
            "show taskbar",
            "taskbar surface",
            "gradient edge",
            "custom items",
            "show weather",
            "show volume",
            "show wifi",
            "show battery",
            "show date and time",
            "show seconds",
            "start opens in all programs",
            "show desktop button",
            "workspaces",
            "workspace switch popup",
            "clock format",
            "time zone",
            "enable weather",
            "tint weather icon",
            "detect my location",
            "units",
            "location",
            "floating margin",
            "floating corner radius",
            "taskbar activities",
        ],
    ),
    (
        "dock",
        &[
            "show dock",
            "dock position",
            "corner style",
            "icon size",
            "automatically hide",
            "reserve space",
            "hide only when covered",
            "show running apps",
            "trash",
            "hover magnify",
            "launch bounce",
            "pinned apps",
            "custom surface",
            "surface colour",
            "surface opacity",
            "dock blur",
            "dock outline colour",
            "dock outline opacity",
            "dock outline thickness",
        ],
    ),
    (
        "displays",
        &[
            "night light schedule",
            "fullscreen scaling",
            "display position",
            "primary display",
            "rotation",
            "resolution",
            "display mode",
            "scale",
            "night shift",
            "colour temperature",
            "schedule",
            "starts at",
            "ends at",
        ],
    ),
    (
        "fonts",
        &[
            "custom typography",
            "font family",
            "installed fonts",
            "global bold text",
            "text shadow",
            "size offset",
            "font size",
        ],
    ),
    (
        "accessibility",
        &[
            "high contrast",
            "text scale",
            "reduced motion",
            "sticky keys",
            "slow keys",
            "shake to locate",
        ],
    ),
    ("hotkeys", &["shortcut", "binding", "keyboard"]),
    ("startup", &["autostart", "startup applications", "session"]),
    (
        "defaults",
        &[
            "browser",
            "mail",
            "terminal",
            "image viewer",
            "video",
            "audio",
            "text editor",
            "default applications",
        ],
    ),
    (
        "assistant",
        &[
            "enable ark ai",
            "show ark ai in taskbar",
            "speech to text",
            "text to speech",
            "api key",
            "open ark ai",
        ],
    ),
    (
        "usage",
        &[
            "chatgpt",
            "codex usage",
            "claude usage",
            "opencode go usage",
            "command code usage",
            "opendesign usage",
            "usage refresh",
        ],
    ),
    (
        "performance",
        &[
            "adaptive priority",
            "profile",
            "hard cpu quota",
            "fullscreen boost",
            "excluded applications",
            "game mode",
        ],
    ),
    ("about", &["version", "system info"]),
];

fn field_terms(slug: &str) -> Option<&'static [&'static str]> {
    FIELD_SEARCH
        .iter()
        .find(|(page, _)| *page == slug)
        .map(|(_, terms)| *terms)
}

/// True when every word of an already lowercased `needle` appears in a control label or keyword
/// on `slug`. An empty needle never matches here; the page list handles the idle query.
pub(crate) fn field_page_matches(slug: &str, needle: &str) -> bool {
    !needle.is_empty()
        && field_terms(slug).is_some_and(|terms| {
            needle
                .split_whitespace()
                .all(|word| terms.iter().any(|term| term.contains(word)))
        })
}

/// True when any page has a control matching `query`, folded once for the whole check.
pub(crate) fn field_has_matches(query: &str) -> bool {
    let needle = query.to_ascii_lowercase();
    FIELD_SEARCH
        .iter()
        .any(|(slug, _)| field_page_matches(slug, &needle))
}

/// Slug of the first page, in index order, with a control matching `query`.
pub(crate) fn field_first_match(query: &str) -> Option<&'static str> {
    let needle = query.to_ascii_lowercase();
    FIELD_SEARCH
        .iter()
        .find(|(slug, _)| field_page_matches(slug, &needle))
        .map(|(slug, _)| *slug)
}

/// Matching page groups in navigation order, with one compact result count per page.
pub(crate) fn field_match_groups(query: &str) -> Vec<(&'static str, &'static str, usize)> {
    let needle = query.to_ascii_lowercase();
    FIELD_SEARCH
        .iter()
        .filter(|(slug, _)| field_page_matches(slug, &needle))
        .map(|(slug, terms)| {
            let title = crate::nav::NAV_PAGES
                .iter()
                .find(|(page, _, _)| page == slug)
                .map_or(*slug, |(_, title, _)| *title);
            let count = terms
                .iter()
                .filter(|term| needle.split_whitespace().all(|word| term.contains(word)))
                .count()
                .max(1);
            (*slug, title, count)
        })
        .collect()
}

/// Applies typed text to a search query. Printable characters append, backspace deletes, Escape clears the
/// query and leaves the field, and Enter leaves the field with the query kept. Returns true when Enter was typed,
/// so the caller can act on the query; the rest of this text is then not applied.
pub(crate) fn apply_search_keys(query: &mut String, focused: &mut bool, text: &str) -> bool {
    for ch in text.chars() {
        match ch {
            '\u{1b}' => {
                query.clear();
                *focused = false;
            }
            '\n' | '\r' => {
                *focused = false;
                return true;
            }
            '\u{8}' => {
                query.pop();
            }
            ch if !ch.is_control() => query.push(ch),
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::apply_search_keys;

    #[test]
    fn printable_text_appends_and_backspace_deletes() {
        let mut query = String::new();
        let mut focused = true;
        assert!(!apply_search_keys(&mut query, &mut focused, "dis"));
        assert!(!apply_search_keys(&mut query, &mut focused, "\u{8}p"));
        assert_eq!(query, "dip");
        assert!(focused);
    }

    #[test]
    fn escape_clears_the_query_and_leaves_the_field() {
        let mut query = "disp".to_owned();
        let mut focused = true;
        assert!(!apply_search_keys(&mut query, &mut focused, "\u{1b}"));
        assert!(query.is_empty());
        assert!(!focused);
    }

    #[test]
    fn enter_leaves_the_field_keeps_the_query_and_reports_it() {
        let mut query = "disp".to_owned();
        let mut focused = true;
        assert!(apply_search_keys(&mut query, &mut focused, "\n"));
        assert_eq!(query, "disp");
        assert!(!focused);
    }

    #[test]
    fn control_characters_are_ignored() {
        let mut query = String::new();
        let mut focused = true;
        assert!(!apply_search_keys(&mut query, &mut focused, "\u{7}a\t"));
        assert_eq!(query, "a");
    }
}
