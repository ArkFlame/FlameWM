//! Typed-key editing shared by the single-line search fields: the sidebar search and the font picker filter.

/// Field-level search index: the sidebar page slug (from `nav::NAV_PAGES`) and the lowercased
/// labels and keywords of the controls that page actually shows. The page list only matches page
/// titles, so this lets a query like "dock opacity" or "night shift" find the page that owns the
/// control. Every word of the query must appear on the page, so terms do not need whole phrases.
const FIELD_SEARCH: [(&str, &[&str]); 20] = [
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
            "window shadows",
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
        "mouse",
        &[
            "pointer speed",
            "acceleration profile",
            "cursor size",
            "scroll speed",
            "natural scrolling",
            "left-handed mode",
            "middle-click emulation",
            "double-click time",
            "tap to click",
            "two-finger scrolling",
            "disable while typing",
            "launch feedback",
            "launch icon animation",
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

/// One sidebar query, folded and split once. Every matcher below reuses it, so a keystroke
/// allocates one needle instead of folding the query again per check, and the static page and
/// field labels stay the only other input.
pub(crate) struct SearchNeedle {
    folded: String,
    words: Vec<String>,
}

/// One sidebar row's search result: whether it is shown and its group-heading count.
pub(crate) struct NavMatch {
    pub(crate) visible: bool,
    pub(crate) count: usize,
}

impl SearchNeedle {
    pub(crate) fn new(query: &str) -> Self {
        let folded = query.trim().to_lowercase();
        let words = folded.split_whitespace().map(str::to_owned).collect();
        Self { folded, words }
    }

    fn is_empty(&self) -> bool {
        self.folded.is_empty()
    }

    /// Match every sidebar row in one pass, in row order. The projection used to scan the
    /// catalog four times per keystroke (counts, visibility, first match, any match); all four
    /// now read this one result. Every query word must appear in one indexed control term, so
    /// terms do not need whole phrases.
    pub(crate) fn nav_matches(&self) -> Vec<NavMatch> {
        crate::nav::NAV_PAGES
            .iter()
            .enumerate()
            .map(|(index, (slug, _, _))| {
                let fields = self.field_match_count(slug);
                let nav = self.nav_matches_at(index);
                NavMatch {
                    visible: nav || fields > 0,
                    count: fields.max(usize::from(nav)),
                }
            })
            .collect()
    }

    /// All-words nav match, mirroring `field_match_count`: every query word must appear in the
    /// page title or one of its keywords, in any order ("screen lock" finds "Lock Screen").
    /// A single word is exactly the old whole-needle substring check; an empty query matches
    /// every page, as the empty needle did.
    fn nav_matches_at(&self, index: usize) -> bool {
        self.words
            .iter()
            .all(|word| crate::nav::nav_page_matches_at(index, word))
    }

    /// First matching page in sidebar row order: the row Enter opens.
    pub(crate) fn first_match(&self) -> Option<&'static str> {
        if self.is_empty() {
            return None;
        }
        self.nav_matches()
            .iter()
            .position(|row| row.visible)
            .map(|index| crate::nav::NAV_PAGES[index].0)
    }

    fn field_match_count(&self, slug: &str) -> usize {
        if self.words.is_empty() {
            return 0;
        }
        field_terms(slug).map_or(0, |terms| {
            terms
                .iter()
                .filter(|term| self.words.iter().all(|word| term.contains(word.as_str())))
                .count()
        })
    }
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
            // Characters past the cap are dropped: every later key re-scans the page names or the
            // font list against the whole query, so a pasted megabyte must not grow it.
            ch if !ch.is_control() && query.chars().count() < SEARCH_QUERY_MAX_CHARS => {
                query.push(ch);
            }
            _ => {}
        }
    }
    false
}

/// Longest search query either search field keeps: far longer than a page name or a family name
/// anyone types in full.
const SEARCH_QUERY_MAX_CHARS: usize = 64;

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
        assert_eq!(query, "");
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
