//! Split from `lib.rs` (`nav`); see crate docs.

/// Brand block height above the first sidebar row; must match `.settings-brand` in ui/settings.css.
pub(crate) const NAV_BRAND_HEIGHT_PX: f32 = 72.0;
/// Sidebar row pitch (no gap between rows); must match `.nav-row` height in ui/settings.css.
pub(crate) const NAV_ROW_PITCH_PX: f32 = 30.0;
/// Search field block (30 px field plus 6 px bottom margin) between the brand and the rows.
pub(crate) const NAV_SEARCH_BLOCK_PX: f32 = 36.0;
/// Sidebar pages in row order: slug, the title the search matches, and per-page keywords it also matches.
/// Each keyword is matched on its own, so a query never matches across two keywords.
pub(crate) const NAV_PAGES: [(&str, &str, &[&str]); 20] = [
    (
        "theme",
        "Theme",
        &[
            "appearance",
            "colors",
            "color scheme",
            "dark",
            "light",
            "look",
        ],
    ),
    (
        "start-menu",
        "Start Menu",
        &["launcher", "apps", "menu", "icon"],
    ),
    (
        "surfaces",
        "Surfaces",
        &[
            "glass", "opacity", "radius", "corners", "padding", "windows", "blur", "panels",
        ],
    ),
    (
        "animations",
        "Animations",
        &["motion", "speed", "transitions", "effects"],
    ),
    (
        "lock-screen",
        "Lock Screen",
        &["lock", "login", "password", "locking"],
    ),
    (
        "screensaver",
        "Screensaver",
        &["idle", "sleep", "timeout", "screen saver", "blank"],
    ),
    ("desktop", "Desktop", &["wallpaper", "background", "icons"]),
    (
        "taskbar",
        "Taskbar",
        &["panel", "bar", "tray", "clock", "task"],
    ),
    ("dock", "Dock", &["pinned", "launcher", "bottom", "icons"]),
    (
        "displays",
        "Displays",
        &[
            "monitor",
            "screen",
            "resolution",
            "scale",
            "rotation",
            "output",
            "layout",
        ],
    ),
    (
        "mouse",
        "Mouse & Touchpad",
        &[
            "pointer",
            "cursor size",
            "acceleration",
            "scroll",
            "touchpad",
            "tap to click",
            "double-click",
            "left-handed",
        ],
    ),
    (
        "fonts",
        "Fonts",
        &["typography", "font family", "text", "size"],
    ),
    (
        "accessibility",
        "Accessibility",
        &[
            "access",
            "contrast",
            "reduce motion",
            "zoom",
            "screen reader",
            "key repeat",
            "repeat delay",
        ],
    ),
    (
        "hotkeys",
        "Hotkeys",
        &["shortcuts", "keyboard", "keys", "bindings"],
    ),
    (
        "startup",
        "Startup Applications",
        &["autostart", "login", "launch", "session", "boot"],
    ),
    (
        "defaults",
        "Default Applications",
        &[
            "default apps",
            "browser",
            "terminal",
            "file manager",
            "mime",
        ],
    ),
    (
        "assistant",
        "ARK AI",
        &["ai", "assistant", "api key", "model", "chat"],
    ),
    (
        "usage",
        "AI usage",
        &["ai", "tokens", "quota", "cost", "limits"],
    ),
    (
        "performance",
        "Performance",
        &[
            "cpu",
            "priority",
            "quota",
            "game mode",
            "scheduler",
            "fullscreen",
            "resources",
        ],
    ),
    ("about", "About", &["version", "info", "system", "hardware"]),
];

/// Lowercased title and keywords of `NAV_PAGES`, folded once. The nav search re-runs on every
/// keystroke (once per row and again for the empty state), and each check used to fold every label
/// and keyword into fresh strings.
static NAV_FOLDED: std::sync::LazyLock<Vec<(String, Vec<String>)>> =
    std::sync::LazyLock::new(|| {
        NAV_PAGES
            .iter()
            .map(|(_, title, keywords)| {
                (
                    title.to_lowercase(),
                    keywords
                        .iter()
                        .map(|keyword| keyword.to_lowercase())
                        .collect(),
                )
            })
            .collect()
    });

/// Node ids of each `NAV_PAGES` row, formatted once. A nav-search projection used to build
/// three `String`s per page (`nav-`, `nav-group-`, `nav-group-count-`) on every key press.
pub(crate) struct NavIds {
    pub(crate) nav: String,
    pub(crate) group: String,
    pub(crate) count: String,
}

static NAV_IDS: std::sync::LazyLock<Vec<NavIds>> = std::sync::LazyLock::new(|| {
    NAV_PAGES
        .iter()
        .map(|(slug, _, _)| NavIds {
            nav: format!("nav-{slug}"),
            group: format!("nav-group-{slug}"),
            count: format!("nav-group-count-{slug}"),
        })
        .collect()
});

/// Preformatted ids of `NAV_PAGES[index]`.
pub(crate) fn nav_ids_at(index: usize) -> Option<&'static NavIds> {
    NAV_IDS.get(index)
}

/// Match `NAV_PAGES[index]` against an already lowercased `needle`.
pub(crate) fn nav_page_matches_at(index: usize, needle: &str) -> bool {
    NAV_FOLDED.get(index).is_some_and(|(title, keywords)| {
        title.contains(needle) || keywords.iter().any(|keyword| keyword.contains(needle))
    })
}

/// True when at least one sidebar page matches `query`; an empty query matches every page.
/// Test-only: the application search matches rows through `search_field::SearchNeedle`, which
/// folds the query once for the page and control indexes together.
#[cfg(test)]
pub(crate) fn nav_has_matches(query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let needle = query.to_lowercase();
    (0..NAV_PAGES.len()).any(|index| nav_page_matches_at(index, &needle))
}

/// Slug of the first sidebar page, in row order, that matches a non-empty `query`.
/// An empty query has no first match, so Enter on an idle field opens nothing.
#[cfg(test)]
pub(crate) fn nav_first_match(query: &str) -> Option<&'static str> {
    if query.is_empty() {
        return None;
    }
    let needle = query.to_lowercase();
    (0..NAV_PAGES.len())
        .find(|&index| nav_page_matches_at(index, &needle))
        .map(|index| NAV_PAGES[index].0)
}

/// Top of the active-row indicator for sidebar index `index`, from the same layout as the CSS rows.
pub(crate) fn nav_top(index: usize) -> f32 {
    NAV_BRAND_HEIGHT_PX + NAV_SEARCH_BLOCK_PX + index as f32 * NAV_ROW_PITCH_PX
}

#[cfg(test)]
mod tests {
    use super::{NAV_PAGES, nav_first_match, nav_has_matches, nav_page_matches_at};

    fn slugs_matching(query: &str) -> Vec<&'static str> {
        let needle = query.to_lowercase();
        NAV_PAGES
            .iter()
            .enumerate()
            .filter(|(index, _)| query.is_empty() || nav_page_matches_at(*index, &needle))
            .map(|(_, (slug, _, _))| *slug)
            .collect()
    }

    #[test]
    fn assistant_sidebar_label_is_ark_ai() {
        let label = NAV_PAGES
            .iter()
            .find(|(id, _, _)| *id == "assistant")
            .map(|(_, label, _)| *label);
        assert_eq!(label, Some("ARK AI"));
    }

    #[test]
    fn empty_query_matches_every_page() {
        assert_eq!(slugs_matching("").len(), NAV_PAGES.len());
        assert!(nav_has_matches(""));
    }

    #[test]
    fn title_match_is_case_insensitive_substring() {
        assert_eq!(slugs_matching("DISP"), vec!["displays"]);
        assert_eq!(slugs_matching("lock screen"), vec!["lock-screen"]);
    }

    #[test]
    fn keyword_match_finds_a_page_by_its_keywords() {
        assert_eq!(slugs_matching("monitor"), vec!["displays"]);
        assert_eq!(slugs_matching("Wallpaper"), vec!["desktop"]);
        assert_eq!(slugs_matching("mime"), vec!["defaults"]);
    }

    #[test]
    fn a_query_never_spans_two_keywords() {
        assert_eq!(slugs_matching("screen saver"), vec!["screensaver"]);
        assert_eq!(slugs_matching("font family"), vec!["fonts"]);
        assert_eq!(slugs_matching("saver blank"), Vec::<&str>::new());
    }

    #[test]
    fn several_pages_can_match_one_query() {
        assert_eq!(slugs_matching("ai"), vec!["assistant", "usage"]);
    }

    #[test]
    fn query_with_no_match_hides_every_page() {
        assert_eq!(slugs_matching("zzz"), Vec::<&str>::new());
        assert!(!nav_has_matches("zzz"));
    }

    #[test]
    fn first_match_follows_row_order_not_keyword_order() {
        assert_eq!(nav_first_match("start"), Some("start-menu"));
        assert_eq!(nav_first_match("ai"), Some("assistant"));
        assert_eq!(nav_first_match("monitor"), Some("displays"));
    }

    #[test]
    fn empty_or_unmatched_query_has_no_first_match() {
        assert_eq!(nav_first_match(""), None);
        assert_eq!(nav_first_match("zzz"), None);
    }
}
