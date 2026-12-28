//! KWin-style window rule matching: pure typed logic, no backend wiring.
//!
//! Ported from `.vendor/kwin-master/src/rules.cpp` (`Rules::match`, `matchWMClass`, `matchRole`,
//! `matchTitle`, `matchType`, `matchTransientParent`, `RuleBook::find`, `WindowRules::check*`) and
//! `.vendor/kwin-master/src/rules.h` (`StringMatch`, `SetRule`, `ForceRule`).
//!
//! # Matching
//!
//! A rule matches a window when every matcher it sets holds (AND). An unset matcher takes no part,
//! so a rule with no matchers is an explicit catch-all. Text matchers are case-sensitive and use one
//! of three modes:
//!
//! - [`TextMode::Exact`]: the whole text equals the pattern (`KWin` `ExactMatch`).
//! - [`TextMode::Substring`]: the text contains the pattern (`KWin` `SubstringMatch`).
//! - [`TextMode::Glob`]: `*` and `?` wildcards, no regular expressions. This replaces `KWin`'s
//!   `RegExpMatch`, which `FlameWM` does not port (see `flamewm_api::rules::glob_matches`).
//!
//! # Precedence
//!
//! Every matching rule is kept in declaration order (`KWin` `RuleBook::find`). For each action field,
//! the first matching rule that mentions the field decides it (`KWin` `WindowRules::check*`):
//!
//! - [`Set::Force`] sets the value and stops.
//! - [`Set::Apply`] sets the value only when resolving at creation (`init`), and stops either way.
//! - [`Set::DontAffect`] sets nothing and stops, so later rules cannot touch the field.
//!
//! Fields that no matching rule mentions are left as `None`, meaning the window keeps its own value.
//! Rules that mention different fields do not block each other.

use flamewm_api::Size;
use flamewm_api::rules as config;

// The text comparison modes are the settings contract's type; one owner, re-exported here.
pub use flamewm_api::rules::TextMode;

/// A text matcher: one mode plus its pattern. Comparison is case-sensitive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextMatch {
    pub mode: TextMode,
    pub pattern: String,
}

impl TextMatch {
    #[must_use]
    pub fn new(mode: TextMode, pattern: impl Into<String>) -> Self {
        Self {
            mode,
            pattern: pattern.into(),
        }
    }

    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        self.mode.matches(&self.pattern, text)
    }
}

/// Window type, as `KWin`'s `WindowType` names the EWMH `_NET_WM_WINDOW_TYPE_*` atoms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowType {
    Normal,
    Dialog,
    Utility,
    Splash,
    Dock,
    Menu,
    Toolbar,
    Tooltip,
    Notification,
    DropdownMenu,
    PopupMenu,
    Combo,
    Dnd,
    Desktop,
}

impl WindowType {
    /// Maps a `_NET_WM_WINDOW_TYPE_*` atom name. Unknown or absent names become
    /// [`WindowType::Normal`], as `KWin`'s `matchType` treats `Unknown` as `Normal`.
    #[must_use]
    pub fn from_net_atom(atom: &str) -> Self {
        match atom {
            "_NET_WM_WINDOW_TYPE_DIALOG" => Self::Dialog,
            "_NET_WM_WINDOW_TYPE_UTILITY" => Self::Utility,
            "_NET_WM_WINDOW_TYPE_SPLASH" => Self::Splash,
            "_NET_WM_WINDOW_TYPE_DOCK" => Self::Dock,
            "_NET_WM_WINDOW_TYPE_MENU" => Self::Menu,
            "_NET_WM_WINDOW_TYPE_TOOLBAR" => Self::Toolbar,
            "_NET_WM_WINDOW_TYPE_TOOLTIP" => Self::Tooltip,
            "_NET_WM_WINDOW_TYPE_NOTIFICATION" => Self::Notification,
            "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU" => Self::DropdownMenu,
            "_NET_WM_WINDOW_TYPE_POPUP_MENU" => Self::PopupMenu,
            "_NET_WM_WINDOW_TYPE_COMBO" => Self::Combo,
            "_NET_WM_WINDOW_TYPE_DND" => Self::Dnd,
            "_NET_WM_WINDOW_TYPE_DESKTOP" => Self::Desktop,
            _ => Self::Normal,
        }
    }
}

/// What the window looks like to the matcher. `role` is empty when the window has none, the same
/// as `KWin`'s empty `windowRole()` `QString`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFacts<'a> {
    pub app_id: &'a str,
    /// `WM_CLASS` class on X11; empty on Wayland, where no class exists.
    pub class: &'a str,
    pub title: &'a str,
    pub role: &'a str,
    pub window_type: WindowType,
    pub transient: bool,
}

/// The conditions a rule checks. Each `None` or empty field does not take part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowMatcher {
    pub app_id: Option<TextMatch>,
    pub class: Option<TextMatch>,
    pub title: Option<TextMatch>,
    pub role: Option<TextMatch>,
    /// Empty means any type. Otherwise the window type must be one of these (`KWin`'s `types` mask).
    pub window_types: Vec<WindowType>,
    /// `Some(true)` requires a transient parent, `Some(false)` requires none (`KWin` `ExactBoolMatch`).
    pub transient: Option<bool>,
}

impl WindowMatcher {
    #[must_use]
    pub fn matches(&self, facts: &WindowFacts<'_>) -> bool {
        // An empty pattern is an unset field: it takes no part, even when set to `Some`.
        let text_holds = |field: &Option<TextMatch>, text: &str| {
            field
                .as_ref()
                .is_none_or(|text_match| text_match.pattern.is_empty() || text_match.matches(text))
        };
        text_holds(&self.app_id, facts.app_id)
            && text_holds(&self.class, facts.class)
            && text_holds(&self.title, facts.title)
            && text_holds(&self.role, facts.role)
            && (self.window_types.is_empty() || self.window_types.contains(&facts.window_type))
            && self
                .transient
                .is_none_or(|transient| transient == facts.transient)
    }
}

/// One action setting, with its policy (`KWin` `SetRule` / `ForceRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Set<T> {
    Force(T),
    Apply(T),
    DontAffect,
}

/// Action fields a rule can set. Extend alongside the TOML shape when a new field is wired.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleActions {
    pub floating: Option<Set<bool>>,
    pub workspace: Option<Set<u32>>,
    pub size: Option<Set<Size>>,
    /// `true` maximizes the window once it is mapped (`open_maximized`).
    pub maximize: Option<Set<bool>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowRule {
    pub matcher: WindowMatcher,
    pub actions: RuleActions,
}

/// The values the matching rules decided. `None` means no rule decided the field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub floating: Option<bool>,
    pub workspace: Option<u32>,
    pub size: Option<Size>,
    pub maximize: Option<bool>,
}

/// Every rule whose matcher holds, in declaration order (`KWin` `RuleBook::find`).
pub fn find_matching<'a>(
    rules: &'a [WindowRule],
    facts: WindowFacts<'a>,
) -> impl Iterator<Item = &'a WindowRule> + 'a {
    rules
        .iter()
        .filter(move |rule| rule.matcher.matches(&facts))
}

/// Why a settings entry cannot become a [`WindowRule`] as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleError {
    /// `width` or `height` was given without the other; a size needs both.
    PartialSize,
    /// `width` or `height` is zero or negative.
    NonPositiveSize,
    /// `workspace` is not a workspace number from 1 up. Carries the text as written.
    BadWorkspace(String),
}

impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PartialSize => write!(f, "window_rule sets width or height without both"),
            Self::NonPositiveSize => write!(f, "window_rule width and height must be positive"),
            Self::BadWorkspace(text) => {
                write!(
                    f,
                    "window_rule workspace {text:?} is not a workspace number from 1 up"
                )
            }
        }
    }
}

impl std::error::Error for RuleError {}

fn set<T>(policy: config::SetPolicy, value: T) -> Set<T> {
    match policy {
        config::SetPolicy::Force => Set::Force(value),
        config::SetPolicy::Apply => Set::Apply(value),
        config::SetPolicy::DontAffect => Set::DontAffect,
    }
}

fn window_type(spec: config::WindowTypeSpec) -> WindowType {
    match spec {
        config::WindowTypeSpec::Normal => WindowType::Normal,
        config::WindowTypeSpec::Dialog => WindowType::Dialog,
        config::WindowTypeSpec::Utility => WindowType::Utility,
        config::WindowTypeSpec::Splash => WindowType::Splash,
        config::WindowTypeSpec::Dock => WindowType::Dock,
        config::WindowTypeSpec::Menu => WindowType::Menu,
        config::WindowTypeSpec::Toolbar => WindowType::Toolbar,
        config::WindowTypeSpec::Tooltip => WindowType::Tooltip,
        config::WindowTypeSpec::Notification => WindowType::Notification,
        config::WindowTypeSpec::DropdownMenu => WindowType::DropdownMenu,
        config::WindowTypeSpec::PopupMenu => WindowType::PopupMenu,
        config::WindowTypeSpec::Combo => WindowType::Combo,
        config::WindowTypeSpec::Dnd => WindowType::Dnd,
        config::WindowTypeSpec::Desktop => WindowType::Desktop,
    }
}

/// Maps one `[[window_rule]]` entry onto the resolver's types.
///
/// Fails instead of guessing when a value cannot be applied as written, so a broken entry is
/// reported rather than silently matching more windows than intended.
pub fn from_config(rule: &config::WindowRule) -> Result<WindowRule, RuleError> {
    // `app_id = ""` is an empty field, so it becomes no matcher at all (see `WindowMatcher`).
    let text = |pattern: &Option<String>| {
        pattern
            .as_deref()
            .filter(|pattern| !pattern.is_empty())
            .map(|pattern| TextMatch::new(rule.text_mode, pattern))
    };
    let size = match (rule.width, rule.height) {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            Some(set(rule.policy, Size { width, height }))
        }
        (Some(_), Some(_)) => return Err(RuleError::NonPositiveSize),
        (None, None) => None,
        _ => return Err(RuleError::PartialSize),
    };
    let workspace = match rule.workspace.as_deref() {
        None => None,
        Some(written) => {
            // Settings number workspaces from 1, as the user sees them (`window_rules` does too).
            let number = written
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|number| *number >= 1)
                .ok_or_else(|| RuleError::BadWorkspace(written.to_owned()))?;
            Some(set(rule.policy, number))
        }
    };
    Ok(WindowRule {
        matcher: WindowMatcher {
            app_id: text(&rule.app_id),
            class: text(&rule.class),
            title: text(&rule.title),
            role: text(&rule.role),
            window_types: rule.window_types.iter().copied().map(window_type).collect(),
            transient: rule.transient,
        },
        actions: RuleActions {
            floating: rule.is_floating.map(|floating| set(rule.policy, floating)),
            workspace,
            size,
            maximize: rule
                .open_maximized
                .map(|maximized| set(rule.policy, maximized)),
        },
    })
}

/// Maps a whole `[[window_rule]]` list in declaration order. The first broken entry is reported.
pub fn from_config_list(rules: &[config::WindowRule]) -> Result<Vec<WindowRule>, RuleError> {
    rules.iter().map(from_config).collect()
}

/// Resolves the actions for one window. `init` is true when the window is being created, the only
/// time an [`Set::Apply`] value takes effect.
#[must_use]
pub fn resolve(rules: &[WindowRule], facts: &WindowFacts<'_>, init: bool) -> Resolved {
    let matching: Vec<&WindowRule> = find_matching(rules, *facts).collect();
    Resolved {
        floating: first_decision(
            matching
                .iter()
                .copied()
                .map(|rule| rule.actions.floating.as_ref()),
            init,
        ),
        workspace: first_decision(
            matching
                .iter()
                .copied()
                .map(|rule| rule.actions.workspace.as_ref()),
            init,
        ),
        size: first_decision(
            matching
                .iter()
                .copied()
                .map(|rule| rule.actions.size.as_ref()),
            init,
        ),
        maximize: first_decision(
            matching
                .iter()
                .copied()
                .map(|rule| rule.actions.maximize.as_ref()),
            init,
        ),
    }
}

/// The first rule that mentions the field decides it; rules that do not mention it are skipped.
fn first_decision<'a, T: Clone + 'a>(
    settings: impl Iterator<Item = Option<&'a Set<T>>>,
    init: bool,
) -> Option<T> {
    settings.flatten().next().and_then(|setting| match setting {
        Set::Force(value) => Some(value.clone()),
        Set::Apply(value) => init.then(|| value.clone()),
        Set::DontAffect => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts<'a>(app_id: &'a str, title: &'a str, role: &'a str) -> WindowFacts<'a> {
        WindowFacts {
            app_id,
            class: "",
            title,
            role,
            window_type: WindowType::Normal,
            transient: false,
        }
    }

    fn app(mode: TextMode, pattern: &str) -> WindowMatcher {
        WindowMatcher {
            app_id: Some(TextMatch::new(mode, pattern)),
            ..WindowMatcher::default()
        }
    }

    fn with_floating(matcher: WindowMatcher, floating: Set<bool>) -> WindowRule {
        WindowRule {
            matcher,
            actions: RuleActions {
                floating: Some(floating),
                ..RuleActions::default()
            },
        }
    }

    #[test]
    fn text_modes_are_exact_substring_or_glob_and_case_sensitive() {
        assert!(TextMatch::new(TextMode::Exact, "Picture").matches("Picture"));
        assert!(!TextMatch::new(TextMode::Exact, "Picture").matches("Picture-in-Picture"));
        assert!(!TextMatch::new(TextMode::Exact, "Picture").matches("picture"));
        assert!(TextMatch::new(TextMode::Substring, "Picture").matches("Picture-in-Picture"));
        assert!(!TextMatch::new(TextMode::Substring, "picture").matches("Picture-in-Picture"));
        assert!(TextMatch::new(TextMode::Glob, "Picture*").matches("Picture-in-Picture"));
        assert!(TextMatch::new(TextMode::Glob, "Doc?ment").matches("Document"));
        assert!(!TextMatch::new(TextMode::Glob, "Doc?ment").matches("Docuument"));
        // A glob is not a regex: dots and brackets are literal.
        assert!(!TextMatch::new(TextMode::Glob, "a.c").matches("abc"));
        assert!(TextMatch::new(TextMode::Glob, "a.c").matches("a.c"));
    }

    #[test]
    fn unset_matchers_take_no_part_so_an_empty_rule_matches_everything() {
        let rule = WindowRule::default();
        assert!(rule.matcher.matches(&facts("", "", "")));
        assert!(rule.matcher.matches(&facts("firefox", "Mail", "main")));
    }

    #[test]
    fn set_matchers_are_anded() {
        let matcher = WindowMatcher {
            app_id: Some(TextMatch::new(TextMode::Exact, "firefox")),
            title: Some(TextMatch::new(TextMode::Substring, "Picture")),
            ..WindowMatcher::default()
        };
        assert!(matcher.matches(&facts("firefox", "Picture-in-Picture", "")));
        assert!(!matcher.matches(&facts("firefox", "Downloads", "")));
        assert!(!matcher.matches(&facts("chromium", "Picture-in-Picture", "")));
    }

    #[test]
    fn empty_text_pattern_takes_no_part_in_matching() {
        // A hand-built `Some("")` is an unset field in every mode, not an empty-string test.
        for mode in [TextMode::Exact, TextMode::Substring, TextMode::Glob] {
            let matcher = WindowMatcher {
                app_id: Some(TextMatch::new(mode, "")),
                ..WindowMatcher::default()
            };
            assert!(matcher.matches(&facts("firefox", "", "")));
            assert!(matcher.matches(&facts("", "", "")));
        }
    }

    #[test]
    fn empty_config_text_field_is_no_matcher() {
        let mapped = from_config(&config::WindowRule {
            app_id: Some(String::new()),
            title: Some("Mail".into()),
            ..config::WindowRule::default()
        })
        .expect("an empty text field maps");
        assert_eq!(mapped.matcher.app_id, None);
        // `text_mode` defaults to Glob, as the settings type does.
        assert_eq!(
            mapped.matcher.title,
            Some(TextMatch::new(TextMode::Glob, "Mail"))
        );

        // The rule ignores app_id entirely and still requires the title.
        let rules = [mapped];
        assert!(
            find_matching(&rules, facts("firefox", "Mail", ""))
                .next()
                .is_some()
        );
        assert!(
            find_matching(&rules, facts("", "Mail", ""))
                .next()
                .is_some()
        );
        assert!(
            find_matching(&rules, facts("firefox", "Inbox", ""))
                .next()
                .is_none()
        );
    }

    #[test]
    fn role_is_matched_and_an_absent_role_is_the_empty_string() {
        let matcher = WindowMatcher {
            role: Some(TextMatch::new(TextMode::Exact, "pop-up")),
            ..WindowMatcher::default()
        };
        assert!(matcher.matches(&facts("", "", "pop-up")));
        assert!(!matcher.matches(&facts("", "", "")));
        assert!(!matcher.matches(&facts("", "", "pop-up-2")));
    }

    #[test]
    fn open_maximized_resolves_to_the_maximize_action_at_init_only_for_apply() {
        let rule = from_config(&config::WindowRule {
            app_id: Some("chromium".into()),
            open_maximized: Some(true),
            policy: config::SetPolicy::Apply,
            ..config::WindowRule::default()
        })
        .expect("a maximize-only rule is valid");
        let rules = std::slice::from_ref(&rule);
        let window = facts("chromium", "", "");
        assert_eq!(resolve(rules, &window, true).maximize, Some(true));
        assert_eq!(resolve(rules, &window, false).maximize, None);
        assert_eq!(
            resolve(rules, &facts("firefox", "", ""), true).maximize,
            None
        );
    }

    #[test]
    fn window_type_filter_uses_any_of_the_listed_types() {
        let matcher = WindowMatcher {
            window_types: vec![WindowType::Dialog, WindowType::Utility],
            ..WindowMatcher::default()
        };
        let mut window = facts("app", "", "");
        window.window_type = WindowType::Utility;
        assert!(matcher.matches(&window));
        window.window_type = WindowType::Normal;
        assert!(!matcher.matches(&window));
    }

    #[test]
    fn unknown_or_missing_net_atom_is_normal() {
        assert_eq!(
            WindowType::from_net_atom("_NET_WM_WINDOW_TYPE_DIALOG"),
            WindowType::Dialog
        );
        assert_eq!(
            WindowType::from_net_atom("_NET_WM_WINDOW_TYPE_SOMETHING_NEW"),
            WindowType::Normal
        );
        assert_eq!(WindowType::from_net_atom(""), WindowType::Normal);
    }

    #[test]
    fn transient_matcher_is_exact_when_set() {
        let needs_parent = WindowMatcher {
            transient: Some(true),
            ..WindowMatcher::default()
        };
        let mut window = facts("app", "", "");
        assert!(!needs_parent.matches(&window));
        window.transient = true;
        assert!(needs_parent.matches(&window));

        let no_parent = WindowMatcher {
            transient: Some(false),
            ..WindowMatcher::default()
        };
        assert!(no_parent.matches(&facts("app", "", "")));
        assert!(!no_parent.matches(&window));
    }

    #[test]
    fn find_matching_keeps_declaration_order() {
        let rules = vec![
            with_floating(app(TextMode::Glob, "org.gnome.*"), Set::Force(true)),
            with_floating(app(TextMode::Exact, "xterm"), Set::Force(false)),
            with_floating(app(TextMode::Substring, "gnome"), Set::Force(false)),
        ];
        let window = facts("org.gnome.Calculator", "", "");
        let found: Vec<usize> = find_matching(&rules, window)
            .map(|rule| {
                rules
                    .iter()
                    .position(|candidate| candidate == rule)
                    .expect("in list")
            })
            .collect();
        assert_eq!(found, vec![0, 2]);
    }

    #[test]
    fn first_force_rule_wins_and_later_rules_cannot_override_it() {
        let rules = vec![
            with_floating(app(TextMode::Exact, "calc"), Set::Force(true)),
            with_floating(app(TextMode::Glob, "*"), Set::Force(false)),
        ];
        let resolved = resolve(&rules, &facts("calc", "", ""), false);
        assert_eq!(resolved.floating, Some(true));
        assert_eq!(resolved.workspace, None);
    }

    #[test]
    fn apply_takes_effect_only_at_creation_and_still_stops_later_rules() {
        let rules = vec![
            with_floating(app(TextMode::Exact, "calc"), Set::Apply(true)),
            with_floating(app(TextMode::Glob, "*"), Set::Force(false)),
        ];
        let window = facts("calc", "", "");
        assert_eq!(resolve(&rules, &window, true).floating, Some(true));
        assert_eq!(resolve(&rules, &window, false).floating, None);
    }

    #[test]
    fn dont_affect_blocks_later_rules_for_that_field() {
        let rules = vec![
            with_floating(app(TextMode::Exact, "calc"), Set::DontAffect),
            with_floating(app(TextMode::Glob, "*"), Set::Force(true)),
        ];
        let resolved = resolve(&rules, &facts("calc", "", ""), true);
        assert_eq!(resolved.floating, None);
        assert_eq!(
            resolve(&rules, &facts("other", "", ""), true).floating,
            Some(true)
        );
    }

    #[test]
    fn rules_touching_different_fields_do_not_block_each_other() {
        let rules = vec![
            with_floating(app(TextMode::Glob, "org.gnome.*"), Set::Force(true)),
            WindowRule {
                matcher: app(TextMode::Glob, "*"),
                actions: RuleActions {
                    workspace: Some(Set::Force(3)),
                    size: Some(Set::Force(Size::new(800, 600))),
                    ..RuleActions::default()
                },
            },
        ];
        let resolved = resolve(&rules, &facts("org.gnome.Maps", "", ""), true);
        assert_eq!(resolved.floating, Some(true));
        assert_eq!(resolved.workspace, Some(3));
        assert_eq!(resolved.size, Some(Size::new(800, 600)));
    }

    #[test]
    fn title_rule_matches_only_the_window_with_that_title() {
        let rules = vec![WindowRule {
            matcher: WindowMatcher {
                title: Some(TextMatch::new(TextMode::Substring, "Picture-in-Picture")),
                ..WindowMatcher::default()
            },
            actions: RuleActions {
                floating: Some(Set::Force(true)),
                ..RuleActions::default()
            },
        }];
        assert_eq!(
            resolve(&rules, &facts("firefox", "Picture-in-Picture", ""), true).floating,
            Some(true)
        );
        assert_eq!(
            resolve(&rules, &facts("firefox", "Downloads", ""), true).floating,
            None
        );
    }

    #[test]
    fn config_entry_maps_matchers_and_policy_onto_resolver_types() {
        let mapped = from_config(&config::WindowRule {
            title: Some("Picture*".into()),
            text_mode: TextMode::Glob,
            window_types: vec![config::WindowTypeSpec::Dialog],
            transient: Some(true),
            policy: config::SetPolicy::Apply,
            is_floating: Some(true),
            width: Some(640),
            height: Some(480),
            workspace: Some(" 3 ".into()),
            ..config::WindowRule::default()
        })
        .expect("valid entry maps");

        assert_eq!(
            mapped.matcher.title,
            Some(TextMatch::new(TextMode::Glob, "Picture*"))
        );
        assert_eq!(mapped.matcher.window_types, [WindowType::Dialog]);
        assert_eq!(mapped.matcher.transient, Some(true));
        assert_eq!(mapped.actions.floating, Some(Set::Apply(true)));
        assert_eq!(
            mapped.actions.size,
            Some(Set::Apply(Size {
                width: 640,
                height: 480
            }))
        );
        assert_eq!(mapped.actions.workspace, Some(Set::Apply(3)));
    }

    #[test]
    fn config_entry_rejects_half_a_size_and_a_non_numeric_workspace() {
        let half = config::WindowRule {
            width: Some(640),
            ..config::WindowRule::default()
        };
        assert_eq!(from_config(&half), Err(RuleError::PartialSize));

        let bad = config::WindowRule {
            workspace: Some("main".into()),
            ..config::WindowRule::default()
        };
        assert_eq!(
            from_config(&bad),
            Err(RuleError::BadWorkspace("main".into()))
        );
        assert!(from_config_list(&[half, bad]).is_err());
    }

    #[test]
    fn config_entry_rejects_non_positive_sizes_and_workspace_zero() {
        for (width, height) in [
            (Some(0), Some(600)),
            (Some(900), Some(-1)),
            (Some(-5), Some(-5)),
        ] {
            let entry = config::WindowRule {
                width,
                height,
                ..config::WindowRule::default()
            };
            assert_eq!(from_config(&entry), Err(RuleError::NonPositiveSize));
        }
        let zero = config::WindowRule {
            workspace: Some("0".into()),
            ..config::WindowRule::default()
        };
        assert_eq!(from_config(&zero), Err(RuleError::BadWorkspace("0".into())));
        let first = config::WindowRule {
            workspace: Some("1".into()),
            width: Some(1),
            height: Some(1),
            ..config::WindowRule::default()
        };
        let mapped = from_config(&first).expect("workspace 1 and a 1x1 size are valid");
        assert_eq!(mapped.actions.workspace, Some(Set::Force(1)));
        assert_eq!(mapped.actions.size, Some(Set::Force(Size::new(1, 1))));
    }

    #[test]
    fn mapped_config_drives_the_resolver_with_kwin_precedence() {
        let rules = from_config_list(&[
            config::WindowRule {
                role: Some("pop-up".into()),
                text_mode: TextMode::Exact,
                policy: config::SetPolicy::DontAffect,
                is_floating: Some(true),
                ..config::WindowRule::default()
            },
            config::WindowRule {
                app_id: Some("firefox".into()),
                is_floating: Some(false),
                ..config::WindowRule::default()
            },
            config::WindowRule {
                app_id: Some("firefox".into()),
                is_floating: Some(true),
                workspace: Some("2".into()),
                ..config::WindowRule::default()
            },
        ])
        .expect("valid list maps");

        // The DontAffect role rule matches first, so it blocks the later floating decision.
        let popup = WindowFacts {
            role: "pop-up",
            ..facts("firefox", "Mail", "")
        };
        let resolved = resolve(&rules, &popup, true);
        assert_eq!(resolved.floating, None);
        assert_eq!(resolved.workspace, Some(2));

        let main = resolve(&rules, &facts("firefox", "Mail", "main"), true);
        assert_eq!(main.floating, Some(false));
        assert_eq!(main.workspace, Some(2));
    }

    #[test]
    fn class_matcher_uses_the_wm_class_field() {
        let matcher = WindowMatcher {
            class: Some(TextMatch::new(TextMode::Exact, "Gimp")),
            ..WindowMatcher::default()
        };
        let gimp = WindowFacts {
            class: "Gimp",
            ..facts("gimp", "Untitled", "")
        };
        assert!(matcher.matches(&gimp));
        assert!(!matcher.matches(&facts("gimp", "Untitled", "")));
    }
}
