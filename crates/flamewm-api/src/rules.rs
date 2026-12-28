//! Window and monitor rules, parsed from settings TOML.
//!
//! This module is a pure contract: it owns the rule types, their matchers, first-match-wins
//! resolution, and no backend wiring. The WM reads the resolved rules; it never lets a rule
//! become an authority of its own.
//!
//! # TOML shape
//!
//! Rules are plain TOML array-of-tables. Field names match the struct fields; every matcher and
//! action is optional, so an omitted field simply does not take part in the decision.
//!
//! ```toml
//! [[window_rule]]
//! app_id = "org.gnome.Terminal*"
//! class = "gnome-terminal*"
//! is_floating = true
//! width = 900
//! height = 600
//!
//! [[window_rule]]
//! title = "Picture-in-Picture"
//! text_mode = "glob"
//! window_types = ["normal", "dialog"]
//! transient = false
//! is_floating = true
//! policy = "apply"
//! open_maximized = false
//!
//! [[monitor_rule]]
//! name = "eDP-1"
//! make = "Chimei Innolux Corporation"
//! x = 0
//! y = 0
//! scale = 1.25
//! rotation = "normal"
//! primary = true
//! disabled = false
//! ```
//!
//! Deserialize the whole document into [`RulesConfig`]:
//!
//! ```ignore
//! let rules: flamewm_api::rules::RulesConfig = toml::from_str(&settings_text)?;
//! ```
//!
//! # Matching order
//!
//! Rules are evaluated in declaration order and the **first** rule that matches wins
//! ([`resolve_monitor_rule`]; window rules resolve in `flamewm_window_core::rules`, which `KWin`'s
//! precedence per field). Put the most specific rules first and any
//! catch-all last. A rule with no matchers matches every candidate, which makes it an explicit
//! default.
//!
//! Patterns are regex-free globs, not regular expressions: `*` matches any run of characters and
//! `?` matches exactly one character. Every other character, including `.`, `[` and `]`, is
//! literal. Matching is case-sensitive and operates on Unicode scalar values. Set matchers are
//! combined with AND: when both `app_id` and `title` are set, both must match.

use serde::Deserialize;

use crate::display::Rotation;

/// Regex-free glob matcher: `*` matches any run of characters, `?` matches one character, and all
/// other characters are matched literally.
#[must_use]
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut retry = 0usize;

    while ti < text.len() {
        if let Some(&token) = pattern.get(pi) {
            // The wildcard is tested first so a literal `*` in the text cannot consume it.
            if token == '*' {
                star = Some(pi);
                retry = ti;
                pi += 1;
                continue;
            }
            if token == '?' || token == text[ti] {
                pi += 1;
                ti += 1;
                continue;
            }
        }
        if let Some(start) = star {
            pi = start + 1;
            retry += 1;
            ti = retry;
            continue;
        }
        return false;
    }

    while pattern.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == pattern.len()
}

/// How a text matcher compares a window's text with its pattern. Case-sensitive in every mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextMode {
    /// The whole text equals the pattern (`KWin` `ExactMatch`).
    Exact,
    /// The text contains the pattern, wildcards are literal (`KWin` `SubstringMatch`).
    Substring,
    /// `*` and `?` wildcards, see [`glob_matches`] (replaces `KWin`'s `RegExpMatch`).
    #[default]
    Glob,
}

impl TextMode {
    /// Whether `text` matches `pattern` in this mode.
    #[must_use]
    pub fn matches(self, pattern: &str, text: &str) -> bool {
        match self {
            Self::Exact => text == pattern,
            Self::Substring => text.contains(pattern),
            Self::Glob => glob_matches(pattern, text),
        }
    }
}

/// Window types a `window_types` list may name: the EWMH `_NET_WM_WINDOW_TYPE_*` atoms in snake
/// case, with `normal` standing for both an absent hint and `_NET_WM_WINDOW_TYPE_NORMAL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowTypeSpec {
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

/// How a rule's actions take effect (`KWin` `Force`, `Apply`, `DontAffect`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetPolicy {
    /// Set the actions on every match, and stop looking at later rules for these fields.
    #[default]
    Force,
    /// Set the actions only when the window is created, and stop as well.
    Apply,
    /// Set nothing, and stop, so later rules cannot change these fields.
    DontAffect,
}

/// One `[[window_rule]]` entry: text and type matchers plus the actions to apply.
///
/// Matchers are combined with AND, and an omitted matcher takes no part. `text_mode` applies to
/// `app_id`, `class`, `title` and `role`. `policy` applies to every action in the entry.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowRule {
    /// Pattern matched against the client's application id.
    pub app_id: Option<String>,
    /// Pattern matched against the `WM_CLASS` class.
    pub class: Option<String>,
    /// Pattern matched against the current window title.
    pub title: Option<String>,
    /// Pattern matched against the X11 `WM_WINDOW_ROLE`. Wayland toplevels have no role.
    pub role: Option<String>,
    /// Comparison mode for `app_id`, `class`, `title` and `role`.
    #[serde(default)]
    pub text_mode: TextMode,
    /// Window types the window must have. Empty means any type.
    #[serde(default)]
    pub window_types: Vec<WindowTypeSpec>,
    /// `true` requires a transient parent, `false` requires none.
    pub transient: Option<bool>,
    /// How the actions below take effect.
    #[serde(default)]
    pub policy: SetPolicy,
    /// Floating (`true`) or tiled (`false`).
    pub is_floating: Option<bool>,
    /// Width in pixels. Needs `height` as well.
    pub width: Option<i32>,
    /// Height in pixels. Needs `width` as well.
    pub height: Option<i32>,
    /// Workspace number to open the window on, as written in settings.
    pub workspace: Option<String>,
    /// Open the window maximized (the fix for blurry fractional-scaled Chromium apps). The
    /// `flamewm_window_core::rules` resolver applies it as the maximize action.
    pub open_maximized: Option<bool>,
}

/// Identity of the output a [`MonitorRule`] is tested against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorCandidate<'a> {
    /// Connector name, for example `eDP-1`.
    pub name: &'a str,
    /// Manufacturer from EDID.
    pub make: &'a str,
    /// Model from EDID.
    pub model: &'a str,
}

/// Rotation requested by a [`MonitorRule`], in clockwise quarter turns.
///
/// This mirrors [`Rotation`], the canonical display type, but carries its own `Deserialize` impl
/// so `flamewm-api` stays the single owner of settings parsing. Convert with [`Self::to_display`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitorRotation {
    /// Native orientation (mango transform `0`).
    #[default]
    Normal,
    /// Quarter turn counter-clockwise (mango transform `1`).
    Left,
    /// Half turn (mango transform `2`).
    Inverted,
    /// Quarter turn clockwise (mango transform `3`).
    Right,
}

impl MonitorRotation {
    /// Convert into the display owner's rotation type.
    #[must_use]
    pub const fn to_display(self) -> Rotation {
        match self {
            Self::Normal => Rotation::Normal,
            Self::Left => Rotation::Left,
            Self::Right => Rotation::Right,
            Self::Inverted => Rotation::Inverted,
        }
    }
}

/// One `[[monitor_rule]]` entry: matchers plus the output settings to apply.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorRule {
    /// Glob matched against [`MonitorCandidate::name`].
    pub name: Option<String>,
    /// Glob matched against [`MonitorCandidate::make`].
    pub make: Option<String>,
    /// Glob matched against [`MonitorCandidate::model`].
    pub model: Option<String>,
    /// X origin in the shared desktop coordinate space.
    pub x: Option<i32>,
    /// Y origin in the shared desktop coordinate space.
    pub y: Option<i32>,
    /// `HiDPI` scale factor.
    pub scale: Option<f64>,
    /// Requested panel rotation.
    pub rotation: Option<MonitorRotation>,
    /// Mark as the `RandR` primary output for `XWayland` clients.
    pub primary: Option<bool>,
    /// Disable the output.
    pub disabled: Option<bool>,
}

impl MonitorRule {
    /// Whether every matcher set on this rule matches `candidate`.
    ///
    /// A rule with no matchers matches every candidate; set matchers are combined with AND.
    #[must_use]
    pub fn matches(&self, candidate: &MonitorCandidate<'_>) -> bool {
        self.name
            .as_deref()
            .is_none_or(|pattern| glob_matches(pattern, candidate.name))
            && self
                .make
                .as_deref()
                .is_none_or(|pattern| glob_matches(pattern, candidate.make))
            && self
                .model
                .as_deref()
                .is_none_or(|pattern| glob_matches(pattern, candidate.model))
    }
}

/// The `window_rule` and `monitor_rule` arrays of a settings document.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulesConfig {
    /// Deserialized from `[[window_rule]]` tables, in declaration order.
    #[serde(rename = "window_rule", default)]
    pub window_rules: Vec<WindowRule>,
    /// Deserialized from `[[monitor_rule]]` tables, in declaration order.
    #[serde(rename = "monitor_rule", default)]
    pub monitor_rules: Vec<MonitorRule>,
}

impl RulesConfig {
    /// First matching monitor rule, or `None` when the list is empty or nothing matches.
    #[must_use]
    pub fn resolve_monitor(&self, candidate: &MonitorCandidate<'_>) -> Option<&MonitorRule> {
        resolve_monitor_rule(&self.monitor_rules, candidate)
    }
}

/// First matching rule wins; earlier entries shadow later ones.
#[must_use]
pub fn resolve_monitor_rule<'a>(
    rules: &'a [MonitorRule],
    candidate: &MonitorCandidate<'_>,
) -> Option<&'a MonitorRule> {
    rules.iter().find(|rule| rule.matches(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_supports_stars_question_marks_and_literals() {
        assert!(glob_matches("*", "anything with spaces"));
        assert!(glob_matches("firefox*", "firefox-developer"));
        assert!(glob_matches("*Terminal*", "org.gnome.Terminal"));
        assert!(glob_matches("a?c", "abc"));
        assert!(!glob_matches("a?c", "ac"));
        assert!(!glob_matches("a?c", "abbc"));
        // Regex metacharacters are literal, not special.
        assert!(glob_matches("a[b", "a[b"));
        assert!(!glob_matches("a[b", "ab"));
        assert!(glob_matches("main.rs", "main.rs"));
        assert!(!glob_matches("main.rs", "mainXrs"));
        // `?` consumes one Unicode scalar value, not one byte.
        assert!(glob_matches("caf?", "café"));
    }

    #[test]
    fn glob_wildcard_is_not_consumed_by_a_literal_star_in_text() {
        assert!(glob_matches("*x", "*yx"));
        assert!(glob_matches("*Editor", "*Untitled - Editor"));
        assert!(glob_matches("a*", "a*"));
        assert!(glob_matches("*", "*"));
        assert!(glob_matches("?", "*"));
        assert!(!glob_matches("*b", "*"));
    }

    /// Plain recursive matcher used as the oracle for the iterative `glob_matches`.
    fn reference_glob(pattern: &[char], text: &[char]) -> bool {
        match pattern.split_first() {
            None => text.is_empty(),
            Some((&'*', rest)) => (0..=text.len()).any(|skip| reference_glob(rest, &text[skip..])),
            Some((&token, rest)) => text.split_first().is_some_and(|(&ch, tail)| {
                (token == '?' || token == ch) && reference_glob(rest, tail)
            }),
        }
    }

    fn strings_up_to(alphabet: &[char], max_len: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut frontier = vec![String::new()];
        for _ in 0..max_len {
            frontier = frontier
                .iter()
                .flat_map(|prefix| alphabet.iter().map(move |ch| format!("{prefix}{ch}")))
                .collect();
            all.extend(frontier.iter().cloned());
        }
        all
    }

    #[test]
    fn glob_agrees_with_reference_matcher_on_short_strings() {
        let patterns = strings_up_to(&['a', '*', '?'], 4);
        let texts = strings_up_to(&['a', 'b', '*'], 5);
        for pattern in &patterns {
            let pattern_chars: Vec<char> = pattern.chars().collect();
            for text in &texts {
                let text_chars: Vec<char> = text.chars().collect();
                assert_eq!(
                    glob_matches(pattern, text),
                    reference_glob(&pattern_chars, &text_chars),
                    "pattern {pattern:?} text {text:?}"
                );
            }
        }
    }

    #[test]
    fn text_mode_selects_exact_substring_or_glob() {
        assert!(TextMode::Exact.matches("Picture", "Picture"));
        assert!(!TextMode::Exact.matches("Picture", "Picture-in-Picture"));
        assert!(TextMode::Substring.matches("Picture", "Picture-in-Picture"));
        assert!(!TextMode::Substring.matches("a*c", "abc"));
        assert!(TextMode::Glob.matches("a*c", "abc"));
        assert!(!TextMode::Glob.matches("a.c", "abc"));
    }

    #[test]
    fn monitor_rule_combines_all_set_matchers_with_and() {
        let rule = MonitorRule {
            name: Some("eDP-*".into()),
            make: Some("Chimei Innolux Corporation".into()),
            ..MonitorRule::default()
        };
        assert!(rule.matches(&MonitorCandidate {
            name: "eDP-1",
            make: "Chimei Innolux Corporation",
            model: "0x15F5",
        }));
        assert!(!rule.matches(&MonitorCandidate {
            name: "eDP-1",
            make: "Some Other Vendor",
            model: "0x15F5",
        }));
        assert!(!rule.matches(&MonitorCandidate {
            name: "HDMI-A-1",
            make: "Chimei Innolux Corporation",
            model: "0x15F5",
        }));
    }

    #[test]
    fn monitor_resolution_is_first_match_wins() {
        let rules = vec![
            MonitorRule {
                name: Some("eDP-1".into()),
                x: Some(0),
                y: Some(0),
                primary: Some(true),
                ..MonitorRule::default()
            },
            MonitorRule {
                make: Some("Chimei Innolux Corporation".into()),
                x: Some(1920),
                y: Some(0),
                ..MonitorRule::default()
            },
            MonitorRule {
                x: Some(0),
                y: Some(0),
                ..MonitorRule::default()
            },
        ];
        let laptop = MonitorCandidate {
            name: "eDP-1",
            make: "Chimei Innolux Corporation",
            model: "0x15F5",
        };
        let resolved = resolve_monitor_rule(&rules, &laptop).expect("name rule matches");
        assert_eq!(resolved.primary, Some(true));
        assert_eq!(resolved.x, Some(0));

        let external = MonitorCandidate {
            name: "HDMI-A-1",
            make: "Chimei Innolux Corporation",
            model: "0x15F5",
        };
        let resolved = resolve_monitor_rule(&rules, &external).expect("make rule matches");
        assert_eq!(resolved.x, Some(1920));
    }

    #[test]
    fn rules_config_parses_toml_and_preserves_rule_order() {
        let toml_text = r#"
            [[window_rule]]
            app_id = "org.gnome.Terminal*"
            class = "gnome-terminal*"
            is_floating = true
            width = 900
            height = 600

            [[window_rule]]
            title = "Picture-in-Picture"
            is_floating = true
            open_maximized = false

            [[monitor_rule]]
            name = "eDP-1"
            make = "Chimei Innolux Corporation"
            x = 0
            y = 0
            scale = 1.25
            rotation = "normal"
            primary = true
            disabled = false
        "#;

        let config: RulesConfig = toml::from_str(toml_text).expect("valid rules TOML");
        assert_eq!(config.window_rules.len(), 2);
        assert_eq!(config.monitor_rules.len(), 1);

        let first = &config.window_rules[0];
        assert_eq!(first.app_id.as_deref(), Some("org.gnome.Terminal*"));
        assert_eq!(first.is_floating, Some(true));
        assert_eq!(first.width, Some(900));
        assert_eq!(first.workspace, None);

        let monitor = &config.monitor_rules[0];
        assert_eq!(monitor.name.as_deref(), Some("eDP-1"));
        assert_eq!(monitor.scale, Some(1.25));
        assert_eq!(monitor.rotation, Some(MonitorRotation::Normal));
        assert_eq!(
            monitor.rotation.map(MonitorRotation::to_display),
            Some(Rotation::Normal)
        );
        assert_eq!(monitor.primary, Some(true));
        assert_eq!(monitor.disabled, Some(false));

        let laptop = MonitorCandidate {
            name: "eDP-1",
            make: "Chimei Innolux Corporation",
            model: "0x15F5",
        };
        assert_eq!(config.resolve_monitor(&laptop), Some(monitor));
    }

    #[test]
    fn window_rule_parses_text_type_and_policy_fields() {
        let config: RulesConfig = toml::from_str(
            r#"
            [[window_rule]]
            role = "pop-up"
            text_mode = "substring"
            window_types = ["dialog", "dropdown_menu"]
            transient = true
            policy = "apply"
            width = 640
            height = 480
            workspace = "3"

            [[window_rule]]
            app_id = "firefox"
            text_mode = "exact"
            policy = "dont_affect"
            "#,
        )
        .expect("new window rule fields are valid");

        let first = &config.window_rules[0];
        assert_eq!(first.role.as_deref(), Some("pop-up"));
        assert_eq!(first.text_mode, TextMode::Substring);
        assert_eq!(
            first.window_types,
            [WindowTypeSpec::Dialog, WindowTypeSpec::DropdownMenu]
        );
        assert_eq!(first.transient, Some(true));
        assert_eq!(first.policy, SetPolicy::Apply);
        assert_eq!((first.width, first.height), (Some(640), Some(480)));

        let second = &config.window_rules[1];
        assert_eq!(second.text_mode, TextMode::Exact);
        assert_eq!(second.policy, SetPolicy::DontAffect);
        assert_eq!(second.window_types, Vec::<WindowTypeSpec>::new());
    }

    #[test]
    fn window_rule_rejects_unknown_fields_and_window_types() {
        assert!(toml::from_str::<RulesConfig>("[[window_rule]]\ncolour = 1\n").is_err());
        assert!(
            toml::from_str::<RulesConfig>("[[window_rule]]\nwindow_types = [\"banana\"]\n")
                .is_err()
        );
    }

    #[test]
    fn empty_rules_config_resolves_to_nothing() {
        let config: RulesConfig = toml::from_str("").expect("empty document is valid");
        assert_eq!(config.window_rules, []);
        assert_eq!(config.monitor_rules, []);
        assert!(
            config
                .resolve_monitor(&MonitorCandidate {
                    name: "x",
                    make: "x",
                    model: "x",
                })
                .is_none()
        );
    }
}
