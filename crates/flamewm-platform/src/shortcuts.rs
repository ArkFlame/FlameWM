use std::collections::BTreeMap;

use flamewm_api::chord::{canonical_chord, chord_tokens, join_chord};
use flamewm_api::shortcuts::{
    ACTION_CLIPBOARD_HISTORY, ACTION_DOCK_AUTO_HIDE_TOGGLE, ACTION_FOCUS_DOWN, ACTION_FOCUS_LEFT,
    ACTION_FOCUS_RIGHT, ACTION_FOCUS_UP, ACTION_FULLSCREEN_ESCAPE, ACTION_KEYBOARD_MOVE,
    ACTION_KEYBOARD_RESIZE, ACTION_LAUNCHER, ACTION_MOVE_WINDOW_DOWN, ACTION_MOVE_WINDOW_LEFT,
    ACTION_MOVE_WINDOW_RIGHT, ACTION_MOVE_WINDOW_UP, ACTION_SCREENSHOT_FULL,
    ACTION_SCREENSHOT_REGION, ACTION_SCREENSHOT_WINDOW, ACTION_SESSION_LOCK,
    ACTION_SESSION_LOCK_CTRL_ALT, ACTION_SHOW_DESKTOP, ACTION_SHOW_DESKTOP_CTRL_ALT,
    ACTION_TILE_DOWN, ACTION_TILE_LEFT, ACTION_TILE_RIGHT, ACTION_TILE_UP,
    ACTION_TOGGLE_START_MENU, ACTION_WINDOW_CLOSE, ACTION_WINDOW_CLOSE_CTRL_Q,
    ACTION_WINDOW_CYCLE_NEXT, ACTION_WINDOW_CYCLE_PREV, ACTION_WINDOW_FLOAT,
    ACTION_WINDOW_FULLSCREEN, ACTION_WINDOW_MAXIMIZE, ACTION_WINDOW_MINIMIZE,
    ACTION_WINDOW_RESIZE_GROW, ACTION_WINDOW_RESIZE_SHRINK, ACTION_WINDOW_SWITCH,
    ACTION_WINDOW_SWITCH_PREV, ACTION_WORKSPACE_ACTIVATE, ACTION_WORKSPACE_DOWN,
    ACTION_WORKSPACE_LEFT, ACTION_WORKSPACE_MOVE, ACTION_WORKSPACE_RIGHT, ACTION_WORKSPACE_UP,
    ACTION_ZOOM_IN, ACTION_ZOOM_OUT, ACTION_ZOOM_RESET, KeyBinding,
};
use flamewm_api::{ErrorCode, FlameError, FlameResult};

/// Wayland-only true fullscreen toggle on bare `Alt+Return`. It is deliberately NOT a registry
/// binding: X11 passively grabs every registry chord and would swallow Alt+Enter from fullscreen
/// games. The Wayland key filter matches the chord itself and forwards it to fullscreen X11 clients.
pub const ACTION_WINDOW_TRUE_FULLSCREEN: &str = "WindowTrueFullscreen";

/// The `flamewm-screenshot` arguments for a screenshot action. Both window managers spawn the
/// same binary from this one mapping, so the shortcut means the same thing on X11 and Wayland.
#[must_use]
pub fn screenshot_args(action: &str) -> Option<&'static [&'static str]> {
    match action {
        ACTION_SCREENSHOT_FULL => Some(&["--full", "--copy"]),
        ACTION_SCREENSHOT_REGION => Some(&["--region", "--copy"]),
        ACTION_SCREENSHOT_WINDOW => Some(&["--active", "--copy"]),
        _ => None,
    }
}

/// Older installations can contain only the former full-screen Print binding.
/// Restore region selection for Print in that case without overriding other bindings.
pub fn migrate_legacy_screenshot_hotkeys(persisted: &mut BTreeMap<String, String>) {
    let legacy_pair = persisted
        .get(ACTION_SCREENSHOT_FULL)
        .is_some_and(|key| normalized_eq(key, "Print"))
        && persisted
            .get(ACTION_SCREENSHOT_REGION)
            .is_some_and(|key| normalized_eq(key, "Shift+Print"));
    if legacy_pair {
        persisted.insert(ACTION_SCREENSHOT_FULL.to_owned(), "Shift+Print".to_owned());
        persisted.insert(ACTION_SCREENSHOT_REGION.to_owned(), "Print".to_owned());
    } else if persisted
        .get(ACTION_SCREENSHOT_FULL)
        .is_some_and(|key| normalized_eq(key, "Print"))
        && !persisted.contains_key(ACTION_SCREENSHOT_REGION)
    {
        persisted.insert(ACTION_SCREENSHOT_REGION.to_owned(), "Print".to_owned());
        if persisted
            .values()
            .any(|key| normalized_eq(key, "Shift+Print"))
        {
            persisted.remove(ACTION_SCREENSHOT_FULL);
        } else {
            persisted.insert(ACTION_SCREENSHOT_FULL.to_owned(), "Shift+Print".to_owned());
        }
    }
}

/// Media-key actions. Their ids are local to the platform shortcut registry; they
/// are dispatched through `PlatformHost::media_audio_key`.
pub const ACTION_OPEN_FILES_SUPER: &str = "OpenFilesSuper";
pub const ACTION_OPEN_FILES_CTRL_ALT: &str = "OpenFilesCtrlAlt";
pub const ACTION_OPEN_TERMINAL_SUPER: &str = "OpenTerminalSuper";
pub const ACTION_OPEN_TERMINAL_CTRL_ALT: &str = "OpenTerminalCtrlAlt";
pub const ACTION_OPEN_FINDER: &str = "OpenFinder";
pub const ACTION_OPEN_FINDER_CTRL_ALT: &str = "OpenFinderCtrlAlt";
pub const ACTION_OPEN_ASSISTANT_SUPER: &str = "OpenAssistantSuper";
pub const ACTION_OPEN_ASSISTANT_CTRL_ALT: &str = "OpenAssistantCtrlAlt";
/// Assistant chords. Their default is unassigned: the WM grabs them only while `assistant.enabled`
/// is set, via `services::shortcuts::effective_registry`.
pub const ASSISTANT_CHORDS: [(&str, &str); 2] = [
    (ACTION_OPEN_ASSISTANT_SUPER, "Super+C"),
    (ACTION_OPEN_ASSISTANT_CTRL_ALT, "Ctrl+Alt+C"),
];
pub const ACTION_VOLUME_UP: &str = "VolumeUp";
pub const ACTION_VOLUME_DOWN: &str = "VolumeDown";
pub const ACTION_VOLUME_MUTE: &str = "VolumeMute";
/// Mutes or unmutes the default input (microphone) source; the keyboard's mic-mute key.
pub const ACTION_MIC_MUTE: &str = "MicMute";
pub const ACTION_BRIGHTNESS_UP: &str = "BrightnessUp";
pub const ACTION_BRIGHTNESS_DOWN: &str = "BrightnessDown";
/// Monitor cycling. `Super+Alt+arrow` already owns directional focus, so focus-monitor uses the
/// free `Super+Ctrl+Shift+arrow` chord; move-window-to-monitor keeps `Super+Shift+Alt+arrow`.
pub const ACTION_FOCUS_NEXT_MONITOR: &str = "FocusNextMonitor";
pub const ACTION_FOCUS_PREV_MONITOR: &str = "FocusPrevMonitor";
pub const ACTION_MOVE_WINDOW_NEXT_MONITOR: &str = "MoveWindowNextMonitor";
pub const ACTION_MOVE_WINDOW_PREV_MONITOR: &str = "MoveWindowPrevMonitor";

pub const ACTIONS: [&str; 86] = [
    ACTION_TOGGLE_START_MENU,
    ACTION_LAUNCHER,
    ACTION_CLIPBOARD_HISTORY,
    ACTION_WORKSPACE_LEFT,
    ACTION_WORKSPACE_RIGHT,
    ACTION_WORKSPACE_UP,
    ACTION_WORKSPACE_DOWN,
    "Workspace1",
    "Workspace2",
    "Workspace3",
    "Workspace4",
    "Workspace5",
    "Workspace6",
    "Workspace7",
    "Workspace8",
    "Workspace9",
    "MoveToWorkspace1",
    "MoveToWorkspace2",
    "MoveToWorkspace3",
    "MoveToWorkspace4",
    "MoveToWorkspace5",
    "MoveToWorkspace6",
    "MoveToWorkspace7",
    "MoveToWorkspace8",
    "MoveToWorkspace9",
    ACTION_TILE_LEFT,
    ACTION_TILE_RIGHT,
    ACTION_TILE_UP,
    ACTION_TILE_DOWN,
    flamewm_api::shortcuts::ACTION_TILE_RESIZE_LEFT,
    flamewm_api::shortcuts::ACTION_TILE_RESIZE_RIGHT,
    flamewm_api::shortcuts::ACTION_TILE_RESIZE_UP,
    flamewm_api::shortcuts::ACTION_TILE_RESIZE_DOWN,
    flamewm_api::shortcuts::ACTION_TILE_WORKSPACE,
    ACTION_KEYBOARD_MOVE,
    ACTION_KEYBOARD_RESIZE,
    ACTION_FOCUS_LEFT,
    ACTION_FOCUS_RIGHT,
    ACTION_FOCUS_UP,
    ACTION_FOCUS_DOWN,
    ACTION_MOVE_WINDOW_LEFT,
    ACTION_MOVE_WINDOW_RIGHT,
    ACTION_MOVE_WINDOW_UP,
    ACTION_MOVE_WINDOW_DOWN,
    ACTION_MOVE_WINDOW_NEXT_MONITOR,
    ACTION_MOVE_WINDOW_PREV_MONITOR,
    ACTION_FOCUS_NEXT_MONITOR,
    ACTION_FOCUS_PREV_MONITOR,
    ACTION_WINDOW_CLOSE,
    ACTION_WINDOW_CLOSE_CTRL_Q,
    ACTION_WINDOW_MINIMIZE,
    ACTION_WINDOW_MAXIMIZE,
    ACTION_WINDOW_FULLSCREEN,
    ACTION_WINDOW_FLOAT,
    ACTION_WINDOW_RESIZE_GROW,
    ACTION_WINDOW_RESIZE_SHRINK,
    ACTION_WINDOW_CYCLE_NEXT,
    ACTION_WINDOW_CYCLE_PREV,
    ACTION_WINDOW_SWITCH,
    ACTION_WINDOW_SWITCH_PREV,
    ACTION_SHOW_DESKTOP,
    ACTION_SHOW_DESKTOP_CTRL_ALT,
    ACTION_DOCK_AUTO_HIDE_TOGGLE,
    ACTION_FULLSCREEN_ESCAPE,
    ACTION_SESSION_LOCK,
    ACTION_SESSION_LOCK_CTRL_ALT,
    ACTION_SCREENSHOT_FULL,
    ACTION_SCREENSHOT_REGION,
    ACTION_SCREENSHOT_WINDOW,
    ACTION_ZOOM_IN,
    ACTION_ZOOM_OUT,
    ACTION_ZOOM_RESET,
    ACTION_VOLUME_UP,
    ACTION_VOLUME_DOWN,
    ACTION_VOLUME_MUTE,
    ACTION_MIC_MUTE,
    ACTION_BRIGHTNESS_UP,
    ACTION_BRIGHTNESS_DOWN,
    ACTION_OPEN_FILES_SUPER,
    ACTION_OPEN_FILES_CTRL_ALT,
    ACTION_OPEN_TERMINAL_SUPER,
    ACTION_OPEN_TERMINAL_CTRL_ALT,
    ACTION_OPEN_FINDER,
    ACTION_OPEN_FINDER_CTRL_ALT,
    ACTION_OPEN_ASSISTANT_SUPER,
    ACTION_OPEN_ASSISTANT_CTRL_ALT,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutRegistry {
    bindings: BTreeMap<String, KeyBinding>,
    defaults: BTreeMap<String, KeyBinding>,
}

impl Default for ShortcutRegistry {
    fn default() -> Self {
        let defaults = BTreeMap::from([
            (
                ACTION_TOGGLE_START_MENU.to_owned(),
                KeyBinding::assigned("Super_L"),
            ),
            (
                ACTION_WORKSPACE_LEFT.to_owned(),
                KeyBinding::assigned("Ctrl+Super+Left"),
            ),
            (
                ACTION_WORKSPACE_RIGHT.to_owned(),
                KeyBinding::assigned("Ctrl+Super+Right"),
            ),
            (
                ACTION_WORKSPACE_UP.to_owned(),
                KeyBinding::assigned("Ctrl+Super+Up"),
            ),
            (
                ACTION_WORKSPACE_DOWN.to_owned(),
                KeyBinding::assigned("Ctrl+Super+Down"),
            ),
            // Hyprland workspace binds: Super+N activates, Super+Shift+N moves the window.
            (
                ACTION_WORKSPACE_ACTIVATE[0].to_owned(),
                KeyBinding::assigned("Super+1"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[1].to_owned(),
                KeyBinding::assigned("Super+2"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[2].to_owned(),
                KeyBinding::assigned("Super+3"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[3].to_owned(),
                KeyBinding::assigned("Super+4"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[4].to_owned(),
                KeyBinding::assigned("Super+5"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[5].to_owned(),
                KeyBinding::assigned("Super+6"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[6].to_owned(),
                KeyBinding::assigned("Super+7"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[7].to_owned(),
                KeyBinding::assigned("Super+8"),
            ),
            (
                ACTION_WORKSPACE_ACTIVATE[8].to_owned(),
                KeyBinding::assigned("Super+9"),
            ),
            (
                ACTION_WORKSPACE_MOVE[0].to_owned(),
                KeyBinding::assigned("Super+Shift+1"),
            ),
            (
                ACTION_WORKSPACE_MOVE[1].to_owned(),
                KeyBinding::assigned("Super+Shift+2"),
            ),
            (
                ACTION_WORKSPACE_MOVE[2].to_owned(),
                KeyBinding::assigned("Super+Shift+3"),
            ),
            (
                ACTION_WORKSPACE_MOVE[3].to_owned(),
                KeyBinding::assigned("Super+Shift+4"),
            ),
            (
                ACTION_WORKSPACE_MOVE[4].to_owned(),
                KeyBinding::assigned("Super+Shift+5"),
            ),
            (
                ACTION_WORKSPACE_MOVE[5].to_owned(),
                KeyBinding::assigned("Super+Shift+6"),
            ),
            (
                ACTION_WORKSPACE_MOVE[6].to_owned(),
                KeyBinding::assigned("Super+Shift+7"),
            ),
            (
                ACTION_WORKSPACE_MOVE[7].to_owned(),
                KeyBinding::assigned("Super+Shift+8"),
            ),
            (
                ACTION_WORKSPACE_MOVE[8].to_owned(),
                KeyBinding::assigned("Super+Shift+9"),
            ),
            // Super+arrow tiles the active window; directional focus moves to Super+Alt+arrow.
            (
                ACTION_TILE_LEFT.to_owned(),
                KeyBinding::assigned("Super+Left"),
            ),
            (
                ACTION_TILE_RIGHT.to_owned(),
                KeyBinding::assigned("Super+Right"),
            ),
            (ACTION_TILE_UP.to_owned(), KeyBinding::assigned("Super+Up")),
            (
                ACTION_KEYBOARD_MOVE.to_owned(),
                KeyBinding::assigned("Alt+F7"),
            ),
            (
                ACTION_KEYBOARD_RESIZE.to_owned(),
                KeyBinding::assigned("Alt+F8"),
            ),
            (
                ACTION_TILE_DOWN.to_owned(),
                KeyBinding::assigned("Super+Down"),
            ),
            (
                flamewm_api::shortcuts::ACTION_TILE_WORKSPACE.to_owned(),
                KeyBinding::assigned("Super+Shift+T"),
            ),
            (
                flamewm_api::shortcuts::ACTION_TILE_RESIZE_LEFT.to_owned(),
                KeyBinding::assigned("Super+Ctrl+Alt+Left"),
            ),
            (
                flamewm_api::shortcuts::ACTION_TILE_RESIZE_RIGHT.to_owned(),
                KeyBinding::assigned("Super+Ctrl+Alt+Right"),
            ),
            (
                flamewm_api::shortcuts::ACTION_TILE_RESIZE_UP.to_owned(),
                KeyBinding::assigned("Super+Ctrl+Alt+Up"),
            ),
            (
                flamewm_api::shortcuts::ACTION_TILE_RESIZE_DOWN.to_owned(),
                KeyBinding::assigned("Super+Ctrl+Alt+Down"),
            ),
            (
                ACTION_FOCUS_LEFT.to_owned(),
                KeyBinding::assigned("Super+Alt+Left"),
            ),
            (
                ACTION_FOCUS_RIGHT.to_owned(),
                KeyBinding::assigned("Super+Alt+Right"),
            ),
            (
                ACTION_FOCUS_UP.to_owned(),
                KeyBinding::assigned("Super+Alt+Up"),
            ),
            (
                ACTION_FOCUS_DOWN.to_owned(),
                KeyBinding::assigned("Super+Alt+Down"),
            ),
            (
                ACTION_MOVE_WINDOW_LEFT.to_owned(),
                KeyBinding::assigned("Super+Shift+Left"),
            ),
            (
                ACTION_MOVE_WINDOW_RIGHT.to_owned(),
                KeyBinding::assigned("Super+Shift+Right"),
            ),
            (
                ACTION_MOVE_WINDOW_UP.to_owned(),
                KeyBinding::assigned("Super+Shift+Up"),
            ),
            (
                ACTION_MOVE_WINDOW_DOWN.to_owned(),
                KeyBinding::assigned("Super+Shift+Down"),
            ),
            // `Super+Alt+arrow` is owned by directional focus, so focus-monitor uses the free
            // `Super+Ctrl+Shift+arrow` chord while move-window-to-monitor uses Shift+Alt.
            (
                ACTION_MOVE_WINDOW_NEXT_MONITOR.to_owned(),
                KeyBinding::assigned("Super+Shift+Alt+Right"),
            ),
            (
                ACTION_MOVE_WINDOW_PREV_MONITOR.to_owned(),
                KeyBinding::assigned("Super+Shift+Alt+Left"),
            ),
            (
                ACTION_FOCUS_NEXT_MONITOR.to_owned(),
                KeyBinding::assigned("Super+Ctrl+Shift+Right"),
            ),
            (
                ACTION_FOCUS_PREV_MONITOR.to_owned(),
                KeyBinding::assigned("Super+Ctrl+Shift+Left"),
            ),
            (
                ACTION_WINDOW_CLOSE.to_owned(),
                KeyBinding::assigned("Super+Q"),
            ),
            (
                ACTION_WINDOW_CLOSE_CTRL_Q.to_owned(),
                KeyBinding::assigned("Ctrl+Q"),
            ),
            (
                ACTION_WINDOW_FULLSCREEN.to_owned(),
                KeyBinding::assigned("Super+Shift+F"),
            ),
            (
                ACTION_WINDOW_FLOAT.to_owned(),
                KeyBinding::assigned("Super+V"),
            ),
            (
                ACTION_WINDOW_RESIZE_GROW.to_owned(),
                KeyBinding::assigned("Super+equal"),
            ),
            (
                ACTION_WINDOW_RESIZE_SHRINK.to_owned(),
                KeyBinding::assigned("Super+minus"),
            ),
            (
                ACTION_WINDOW_CYCLE_NEXT.to_owned(),
                KeyBinding::assigned("Super+J"),
            ),
            (
                ACTION_WINDOW_CYCLE_PREV.to_owned(),
                KeyBinding::assigned("Super+K"),
            ),
            (
                ACTION_ZOOM_IN.to_owned(),
                KeyBinding::assigned("Super+Alt+equal"),
            ),
            (
                ACTION_ZOOM_OUT.to_owned(),
                KeyBinding::assigned("Super+Alt+minus"),
            ),
            (
                ACTION_ZOOM_RESET.to_owned(),
                KeyBinding::assigned("Super+Alt+0"),
            ),
            (
                ACTION_SCREENSHOT_FULL.to_owned(),
                KeyBinding::assigned("Shift+Print"),
            ),
            (
                ACTION_SCREENSHOT_REGION.to_owned(),
                KeyBinding::assigned("Print"),
            ),
            (
                ACTION_SCREENSHOT_WINDOW.to_owned(),
                KeyBinding::assigned("Ctrl+Print"),
            ),
            (
                ACTION_WINDOW_MINIMIZE.to_owned(),
                KeyBinding::assigned("Super+M"),
            ),
            (ACTION_WINDOW_MAXIMIZE.to_owned(), KeyBinding::unassigned()),
            (
                ACTION_WINDOW_SWITCH.to_owned(),
                KeyBinding::assigned("Alt+Tab"),
            ),
            (
                ACTION_WINDOW_SWITCH_PREV.to_owned(),
                KeyBinding::assigned("Alt+Shift+Tab"),
            ),
            (
                ACTION_SHOW_DESKTOP.to_owned(),
                KeyBinding::assigned("Super+d"),
            ),
            (
                ACTION_SHOW_DESKTOP_CTRL_ALT.to_owned(),
                KeyBinding::assigned("Ctrl+Alt+d"),
            ),
            (
                ACTION_DOCK_AUTO_HIDE_TOGGLE.to_owned(),
                KeyBinding::assigned("Super+Alt+d"),
            ),
            (
                ACTION_FULLSCREEN_ESCAPE.to_owned(),
                KeyBinding::assigned("Ctrl+Alt+Escape"),
            ),
            (
                ACTION_LAUNCHER.to_owned(),
                KeyBinding::assigned("Super+space"),
            ),
            (
                ACTION_CLIPBOARD_HISTORY.to_owned(),
                KeyBinding::assigned("Super+Shift+V"),
            ),
            (
                ACTION_OPEN_FILES_SUPER.to_owned(),
                KeyBinding::assigned("Super+E"),
            ),
            (
                ACTION_OPEN_FILES_CTRL_ALT.to_owned(),
                KeyBinding::assigned("Ctrl+Alt+E"),
            ),
            (
                ACTION_OPEN_TERMINAL_SUPER.to_owned(),
                KeyBinding::assigned("Super+Return"),
            ),
            (
                ACTION_OPEN_TERMINAL_CTRL_ALT.to_owned(),
                KeyBinding::assigned("Ctrl+Alt+T"),
            ),
            (
                ACTION_OPEN_FINDER.to_owned(),
                KeyBinding::assigned("Super+F"),
            ),
            (
                ACTION_OPEN_FINDER_CTRL_ALT.to_owned(),
                KeyBinding::assigned("Ctrl+Alt+F"),
            ),
            (
                ACTION_OPEN_ASSISTANT_SUPER.to_owned(),
                KeyBinding::unassigned(),
            ),
            (
                ACTION_OPEN_ASSISTANT_CTRL_ALT.to_owned(),
                KeyBinding::unassigned(),
            ),
            (
                ACTION_SESSION_LOCK.to_owned(),
                KeyBinding::assigned("Super+L"),
            ),
            (
                ACTION_SESSION_LOCK_CTRL_ALT.to_owned(),
                KeyBinding::assigned("Ctrl+Alt+L"),
            ),
            (
                ACTION_VOLUME_UP.to_owned(),
                KeyBinding::assigned("XF86AudioRaiseVolume"),
            ),
            (
                ACTION_VOLUME_DOWN.to_owned(),
                KeyBinding::assigned("XF86AudioLowerVolume"),
            ),
            (
                ACTION_VOLUME_MUTE.to_owned(),
                KeyBinding::assigned("XF86AudioMute"),
            ),
            (
                ACTION_MIC_MUTE.to_owned(),
                KeyBinding::assigned("XF86AudioMicMute"),
            ),
            (
                ACTION_BRIGHTNESS_UP.to_owned(),
                KeyBinding::assigned("XF86MonBrightnessUp"),
            ),
            (
                ACTION_BRIGHTNESS_DOWN.to_owned(),
                KeyBinding::assigned("XF86MonBrightnessDown"),
            ),
        ]);
        // Stored form is canonical (see `checked_binding`), so the defaults are canonical too:
        // `effective_registry` over an empty overlay must equal the defaults it started from.
        let defaults: BTreeMap<String, KeyBinding> = defaults
            .into_iter()
            .map(|(action, binding)| {
                let binding = KeyBinding(binding.0.map(|raw| canonical_chord(&raw)));
                (action, binding)
            })
            .collect();
        Self {
            bindings: defaults.clone(),
            defaults,
        }
    }
}

impl ShortcutRegistry {
    #[must_use]
    pub fn bindings(&self) -> &BTreeMap<String, KeyBinding> {
        &self.bindings
    }

    #[must_use]
    pub fn binding(&self, action: &str) -> Option<&KeyBinding> {
        self.bindings.get(action)
    }

    pub fn clear(&mut self, action: &str) -> FlameResult<()> {
        self.require_action(action)?;
        self.bindings
            .insert(action.to_owned(), KeyBinding::unassigned());
        Ok(())
    }

    pub fn reset_one(&mut self, action: &str) -> FlameResult<()> {
        let default = self
            .defaults
            .get(action)
            .cloned()
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "unknown shortcut action"))?;
        if let Some(binding) = default.0.as_deref()
            && let Some(owner) = self.conflict_for(action, binding)
        {
            return Err(FlameError::new(
                ErrorCode::Conflict,
                format!("default shortcut is already assigned to {owner}"),
            ));
        }
        self.bindings.insert(action.to_owned(), default);
        Ok(())
    }

    pub fn set(&mut self, action: &str, raw: &str) -> FlameResult<()> {
        self.require_action(action)?;
        let Some(normalized) = checked_binding(action, raw)? else {
            return self.clear(action);
        };
        // The key moves to `action`: a binding owns one key, so the previous owner is unassigned.
        while let Some(previous) = self.conflict_for(action, &normalized) {
            self.bindings.insert(previous, KeyBinding::unassigned());
        }
        self.bindings
            .insert(action.to_owned(), KeyBinding::assigned(normalized));
        Ok(())
    }

    pub fn replace_all(&mut self, desired: &BTreeMap<String, KeyBinding>) -> FlameResult<()> {
        for action in desired.keys() {
            self.require_action(action)?;
        }

        let mut candidate = BTreeMap::new();
        for action in ACTIONS {
            let binding = match desired.get(action).and_then(|binding| binding.0.as_deref()) {
                Some(raw) => checked_binding(action, raw)?
                    .map_or_else(KeyBinding::unassigned, KeyBinding::assigned),
                None => KeyBinding::unassigned(),
            };
            candidate.insert(action.to_owned(), binding);
        }

        // Duplicates never fail the set: the first action (registry order) keeps the key.
        let mut seen = std::collections::BTreeSet::new();
        for action in ACTIONS {
            let Some(binding) = candidate.get_mut(action) else {
                continue;
            };
            if binding
                .0
                .as_ref()
                .is_some_and(|v| !seen.insert(v.to_ascii_lowercase()))
            {
                *binding = KeyBinding::unassigned();
            }
        }

        self.bindings = candidate;
        Ok(())
    }

    #[must_use]
    pub fn conflict_for(&self, action: &str, normalized: &str) -> Option<String> {
        self.bindings.iter().find_map(|(other_action, binding)| {
            if other_action == action {
                return None;
            }
            binding
                .0
                .as_ref()
                .and_then(|value| normalized_eq(value, normalized).then(|| other_action.clone()))
        })
    }

    fn require_action(&self, action: &str) -> FlameResult<()> {
        if ACTIONS.contains(&action) {
            Ok(())
        } else {
            Err(FlameError::new(
                ErrorCode::NotFound,
                format!("unknown shortcut action: {action}"),
            ))
        }
    }
}

#[must_use]
pub fn normalize(raw: &str) -> String {
    join_chord(raw)
}

/// Whether a raw binding and a stored binding name the same chord, whatever their spelling.
fn normalized_eq(raw: &str, normalized: &str) -> bool {
    canonical_chord(raw).eq_ignore_ascii_case(&canonical_chord(normalized))
}

/// Focus actions whose default moved from `Super+arrow` (now tiling) to `Super+Alt+arrow`, with
/// the superseded default. Only a stored value that still equals the old default is migrated.
const LEGACY_FOCUS_DEFAULTS: [(&str, &str, &str); 4] = [
    (ACTION_FOCUS_LEFT, "Super+Left", "Super+Alt+Left"),
    (ACTION_FOCUS_RIGHT, "Super+Right", "Super+Alt+Right"),
    (ACTION_FOCUS_UP, "Super+Up", "Super+Alt+Up"),
    (ACTION_FOCUS_DOWN, "Super+Down", "Super+Alt+Down"),
];

/// Rewrites persisted `Focus*` bindings that still hold the retired `Super+arrow` default to the
/// new `Super+Alt+arrow` default. Any other stored value is a deliberate choice and is kept.
pub fn migrate_legacy_focus_hotkeys(persisted: &mut BTreeMap<String, String>) {
    for (action, old, new) in LEGACY_FOCUS_DEFAULTS {
        if let Some(value) = persisted.get_mut(action)
            && normalized_eq(value.as_str(), old)
        {
            new.clone_into(value);
        }
    }
}

/// Normalizes and validates a raw binding; `None` means the action is cleared.
fn checked_binding(action: &str, raw: &str) -> FlameResult<Option<String>> {
    let normalized = canonical_chord(raw);
    if normalized.is_empty() || normalized.eq_ignore_ascii_case("Escape") {
        return Ok(None);
    }
    validate_binding(&normalized)?;
    if is_modifier_only(&normalized) && action != ACTION_TOGGLE_START_MENU {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "modifier-only binding is permitted only for ToggleStartMenu",
        ));
    }
    if is_bare_typing_key(&normalized) {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "a single letter or digit needs Ctrl, Alt or Super: bound bare it would fire while typing",
        ));
    }
    Ok(Some(normalized))
}

/// True for a key name that is one printable character (`d`, `5`, `/`).
#[must_use]
pub fn is_typing_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(only) if only.is_ascii_graphic()) && chars.next().is_none()
}

/// Token names that make a chord a command chord (a bare typing key would collide).
const COMMAND_MODIFIERS: [&str; 8] = [
    "ctrl", "control", "alt", "super", "meta", "win", "logo", "hyper",
];
/// Token names that are modifiers on their own.
const MODIFIER_NAMES: [&str; 8] = [
    "ctrl", "shift", "alt", "super", "meta", "hyper", "super_l", "super_r",
];

fn token_is(token: &str, names: &[&str]) -> bool {
    names.iter().any(|name| token.eq_ignore_ascii_case(name))
}

/// True for a binding whose key is one printable character bound without Ctrl, Alt or Super.
/// Such a binding grabs an ordinary typing key: `d` would toggle its action on every keystroke.
/// Shift does not count (Shift+d is how you type `D`), and bare modifier keys ("Super") are
/// not typing keys and are handled by [`is_modifier_only`].
#[must_use]
pub fn is_bare_typing_key(normalized: &str) -> bool {
    let mut tokens = chord_tokens(normalized).peekable();
    let mut command = false;
    while let Some(token) = tokens.next() {
        if tokens.peek().is_none() {
            return is_typing_key(token) && !command;
        }
        command |= token_is(token, &COMMAND_MODIFIERS);
    }
    false
}

pub fn validate_binding(normalized: &str) -> FlameResult<()> {
    if normalized.len() > 64 || normalized.chars().any(char::is_control) {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "shortcut binding is invalid",
        ));
    }
    // A stored chord is canonical: anything `normalize` would change has an empty token.
    if normalize(normalized) != normalized {
        return Err(FlameError::new(
            ErrorCode::InvalidArgument,
            "shortcut contains an empty token",
        ));
    }
    Ok(())
}

#[must_use]
pub fn is_modifier_only(normalized: &str) -> bool {
    chord_tokens(normalized).next().is_some()
        && chord_tokens(normalized).all(|token| token_is(token, &MODIFIER_NAMES))
}

#[cfg(test)]
mod tests {

    #[test]
    fn launcher_is_a_registered_action_with_super_space_default() {
        assert_eq!(ACTIONS.len(), 86);
        assert!(ACTIONS.contains(&ACTION_LAUNCHER));
        assert_eq!(
            ShortcutRegistry::default().binding(ACTION_WINDOW_SWITCH_PREV),
            Some(&KeyBinding::assigned("Alt+Shift+Tab")),
        );
        let defaults = ShortcutRegistry::default();
        assert_eq!(
            defaults.binding(ACTION_LAUNCHER),
            Some(&KeyBinding::assigned("Super+space"))
        );
    }
    use super::*;

    #[test]
    fn escape_clears_binding_instead_of_becoming_a_binding() {
        let mut registry = ShortcutRegistry::default();
        registry
            .set(ACTION_WINDOW_CLOSE, "Escape")
            .expect("Escape means clear");
        assert_eq!(
            registry.binding(ACTION_WINDOW_CLOSE),
            Some(&KeyBinding::unassigned())
        );
    }

    #[test]
    fn duplicate_binding_moves_the_key_to_the_new_action() {
        let mut registry = ShortcutRegistry::default();
        registry
            .set(ACTION_WORKSPACE_RIGHT, "Ctrl+Super+Left")
            .expect("duplicate takes the key over");
        assert_eq!(
            registry.binding(ACTION_WORKSPACE_RIGHT),
            Some(&KeyBinding::assigned("Ctrl+Super+Left"))
        );
        assert_eq!(
            registry.binding(ACTION_WORKSPACE_LEFT),
            Some(&KeyBinding::unassigned())
        );
    }

    #[test]
    fn canonical_chord_orders_modifiers_and_resolves_aliases() {
        assert_eq!(canonical_chord("Shift+Super+Left"), "Shift+Super+Left");
        assert_eq!(canonical_chord("Super+Shift+Left"), "Shift+Super+Left");
        assert_eq!(canonical_chord("Control+Left"), "Ctrl+Left");
        assert_eq!(canonical_chord("Left+Control"), "Ctrl+Left");
        assert_eq!(canonical_chord("Ctrl+Ctrl+Left"), "Ctrl+Left");
        assert_eq!(canonical_chord("Super+Ctrl++"), "Ctrl+Super++");
        assert_eq!(canonical_chord("Ctrl++"), "Ctrl++");
        assert_eq!(canonical_chord("Super"), "Super");
        assert_eq!(canonical_chord(""), "");
    }

    #[test]
    fn alias_and_order_variants_of_one_chord_are_duplicates() {
        let mut registry = ShortcutRegistry::default();
        registry
            .set(ACTION_WORKSPACE_RIGHT, "Super+Shift+Left")
            .expect("first spelling");
        registry
            .set(ACTION_WORKSPACE_LEFT, "Shift+Super+Left")
            .expect("same chord, other order");
        assert_eq!(
            registry.binding(ACTION_WORKSPACE_LEFT),
            Some(&KeyBinding::assigned("Shift+Super+Left"))
        );
        assert_eq!(
            registry.binding(ACTION_WORKSPACE_RIGHT),
            Some(&KeyBinding::unassigned())
        );
    }

    #[test]
    fn replace_all_keeps_one_alias_variant_and_stores_it_canonical() {
        let mut registry = ShortcutRegistry::default();
        let desired = BTreeMap::from([
            (
                ACTION_WORKSPACE_LEFT.to_owned(),
                KeyBinding::assigned("Control+Shift+Left"),
            ),
            (
                ACTION_WORKSPACE_RIGHT.to_owned(),
                KeyBinding::assigned("Shift+Ctrl+Left"),
            ),
        ]);
        registry
            .replace_all(&desired)
            .expect("duplicates never fail the load");
        let owners = [ACTION_WORKSPACE_LEFT, ACTION_WORKSPACE_RIGHT]
            .into_iter()
            .filter(|action| {
                registry.binding(action) == Some(&KeyBinding::assigned("Ctrl+Shift+Left"))
            })
            .count();
        assert_eq!(owners, 1, "exactly one action keeps the chord");
    }

    #[test]
    fn reset_rejects_a_default_owned_by_another_action() {
        let mut registry = ShortcutRegistry::default();
        registry
            .set(ACTION_WORKSPACE_RIGHT, "Ctrl+Super+Left")
            .expect("move the default to another action");
        let before = registry.clone();
        let error = registry
            .reset_one(ACTION_WORKSPACE_LEFT)
            .expect_err("reset must not steal another action's binding");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(registry, before);

        registry.clear(ACTION_WORKSPACE_RIGHT).unwrap();
        registry.reset_one(ACTION_WORKSPACE_LEFT).unwrap();
        assert_eq!(
            registry.binding(ACTION_WORKSPACE_LEFT),
            Some(&KeyBinding::assigned("Ctrl+Super+Left"))
        );
    }

    #[test]
    fn session_lock_defaults_to_super_l_and_conflicts_with_other_actions() {
        let mut registry = ShortcutRegistry::default();
        assert_eq!(
            registry.binding(ACTION_SESSION_LOCK),
            Some(&KeyBinding::assigned("Super+L"))
        );
        assert!(ACTIONS.contains(&ACTION_SESSION_LOCK));
        registry
            .set(ACTION_WINDOW_CLOSE, "super+l")
            .expect("Super+L moves from the lock action");
        assert_eq!(
            registry.binding(ACTION_SESSION_LOCK),
            Some(&KeyBinding::unassigned())
        );
        registry
            .set(ACTION_SESSION_LOCK, "Ctrl+Super+K")
            .expect("lock can be rebound");
        assert_eq!(
            registry.binding(ACTION_SESSION_LOCK),
            Some(&KeyBinding::assigned("Ctrl+Super+K"))
        );
    }

    #[test]
    fn ctrl_alt_l_is_a_second_configurable_lock_action() {
        let mut registry = ShortcutRegistry::default();
        assert_eq!(
            registry.binding(ACTION_SESSION_LOCK_CTRL_ALT),
            Some(&KeyBinding::assigned("Ctrl+Alt+L"))
        );
        assert!(ACTIONS.contains(&ACTION_SESSION_LOCK_CTRL_ALT));
        assert_eq!(
            registry.conflict_for(ACTION_SESSION_LOCK, "Ctrl+Alt+L"),
            Some(ACTION_SESSION_LOCK_CTRL_ALT.to_owned())
        );
        registry
            .set(ACTION_SESSION_LOCK_CTRL_ALT, "Ctrl+Super+K")
            .expect("the second lock chord can be rebound");
        assert_eq!(
            registry.binding(ACTION_SESSION_LOCK),
            Some(&KeyBinding::assigned("Super+L"))
        );
    }

    #[test]
    fn legacy_config_gains_ctrl_alt_l_unless_the_user_already_bound_it() {
        let fresh = BTreeMap::from([(ACTION_WINDOW_CLOSE.to_owned(), "Ctrl+Super+Q".to_owned())]);
        let effective = crate::services::shortcuts::effective_registry(&fresh, false)
            .expect("legacy config is valid");
        assert_eq!(
            effective.binding(ACTION_SESSION_LOCK_CTRL_ALT),
            Some(&KeyBinding::assigned("Ctrl+Alt+L"))
        );

        let taken = BTreeMap::from([(ACTION_WINDOW_CLOSE.to_owned(), "Ctrl+Alt+L".to_owned())]);
        let effective = crate::services::shortcuts::effective_registry(&taken, false)
            .expect("custom chord is valid");
        assert_eq!(
            effective.binding(ACTION_SESSION_LOCK_CTRL_ALT),
            Some(&KeyBinding::unassigned())
        );
        assert_eq!(
            effective.binding(ACTION_WINDOW_CLOSE),
            Some(&KeyBinding::assigned("Ctrl+Alt+L"))
        );
    }

    #[test]
    fn config_without_session_lock_key_loads_the_default_lock_binding() {
        // A settings file written before SessionLock existed has no hotkey.SessionLock entry.
        let persisted =
            BTreeMap::from([(ACTION_WINDOW_CLOSE.to_owned(), "Ctrl+Super+Q".to_owned())]);
        let effective = crate::services::shortcuts::effective_registry(&persisted, false)
            .expect("legacy config is valid");
        assert_eq!(
            effective.binding(ACTION_SESSION_LOCK),
            Some(&KeyBinding::assigned("Super+L"))
        );
        assert_eq!(
            effective.binding(ACTION_WINDOW_CLOSE),
            Some(&KeyBinding::assigned("Ctrl+Super+Q"))
        );
    }

    #[test]
    fn ctrl_q_is_a_second_configurable_window_close_action() {
        let registry = ShortcutRegistry::default();
        assert_eq!(
            registry.binding(ACTION_WINDOW_CLOSE),
            Some(&KeyBinding::assigned("Super+Q"))
        );
        assert_eq!(
            registry.binding(ACTION_WINDOW_CLOSE_CTRL_Q),
            Some(&KeyBinding::assigned("Ctrl+Q"))
        );
        assert!(ACTIONS.contains(&ACTION_WINDOW_CLOSE_CTRL_Q));
        assert_eq!(
            registry.conflict_for(ACTION_WINDOW_CLOSE, "Ctrl+Q"),
            Some(ACTION_WINDOW_CLOSE_CTRL_Q.to_owned())
        );
        let ctrl_w_owned = registry.bindings().values().any(|binding| {
            binding
                .0
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case("Ctrl+W"))
        });
        assert!(!ctrl_w_owned, "Ctrl+W stays owned by the focused app");
    }

    #[test]
    fn config_without_ctrl_q_close_loads_the_default_ctrl_q_binding() {
        // A settings file written before WindowCloseCtrlQ existed has no entry for it.
        let persisted = BTreeMap::from([(ACTION_WINDOW_CLOSE.to_owned(), "Super+Q".to_owned())]);
        let effective = crate::services::shortcuts::effective_registry(&persisted, false)
            .expect("legacy config is valid");
        assert_eq!(
            effective.binding(ACTION_WINDOW_CLOSE_CTRL_Q),
            Some(&KeyBinding::assigned("Ctrl+Q"))
        );
    }

    #[test]
    fn screenshot_migration_restores_legacy_defaults_without_overriding_custom_bindings() {
        let mut legacy = BTreeMap::from([
            (ACTION_SCREENSHOT_FULL.to_owned(), "Print".to_owned()),
            (
                ACTION_SCREENSHOT_REGION.to_owned(),
                "Shift+Print".to_owned(),
            ),
            (ACTION_WINDOW_CLOSE.to_owned(), "Super+Q".to_owned()),
        ]);
        migrate_legacy_screenshot_hotkeys(&mut legacy);
        assert_eq!(legacy[ACTION_SCREENSHOT_FULL], "Shift+Print");
        assert_eq!(legacy[ACTION_SCREENSHOT_REGION], "Print");
        assert_eq!(legacy[ACTION_WINDOW_CLOSE], "Super+Q");
        let migrated = legacy.clone();
        migrate_legacy_screenshot_hotkeys(&mut legacy);
        assert_eq!(legacy, migrated);

        let mut spaced = BTreeMap::from([
            (ACTION_SCREENSHOT_FULL.to_owned(), " print ".to_owned()),
            (
                ACTION_SCREENSHOT_REGION.to_owned(),
                "Shift + Print".to_owned(),
            ),
        ]);
        migrate_legacy_screenshot_hotkeys(&mut spaced);
        assert_eq!(spaced[ACTION_SCREENSHOT_FULL], "Shift+Print");
        assert_eq!(spaced[ACTION_SCREENSHOT_REGION], "Print");

        let mut partial = BTreeMap::from([(ACTION_SCREENSHOT_FULL.to_owned(), "Print".to_owned())]);
        migrate_legacy_screenshot_hotkeys(&mut partial);
        assert_eq!(partial[ACTION_SCREENSHOT_FULL], "Shift+Print");
        assert_eq!(partial[ACTION_SCREENSHOT_REGION], "Print");

        let mut conflict = BTreeMap::from([
            (ACTION_SCREENSHOT_FULL.to_owned(), "Print".to_owned()),
            (ACTION_WINDOW_CLOSE.to_owned(), "Shift+Print".to_owned()),
        ]);
        migrate_legacy_screenshot_hotkeys(&mut conflict);
        assert!(!conflict.contains_key(ACTION_SCREENSHOT_FULL));
        assert_eq!(conflict[ACTION_SCREENSHOT_REGION], "Print");
        assert_eq!(conflict[ACTION_WINDOW_CLOSE], "Shift+Print");

        {
            let mut custom = BTreeMap::from([
                (ACTION_SCREENSHOT_FULL.to_owned(), "Print".to_owned()),
                (
                    ACTION_SCREENSHOT_REGION.to_owned(),
                    "Super+Print".to_owned(),
                ),
            ]);
            let original = custom.clone();
            migrate_legacy_screenshot_hotkeys(&mut custom);
            assert_eq!(custom, original);
        }

        for full in ["Ctrl+Print", "Shift+Print"] {
            let mut custom = BTreeMap::from([
                (ACTION_SCREENSHOT_FULL.to_owned(), full.to_owned()),
                (
                    ACTION_SCREENSHOT_REGION.to_owned(),
                    "Shift+Print".to_owned(),
                ),
            ]);
            let original = custom.clone();
            migrate_legacy_screenshot_hotkeys(&mut custom);
            assert_eq!(custom, original);
        }
    }

    #[test]
    fn screenshot_actions_map_to_the_screenshot_binary_arguments() {
        assert_eq!(
            screenshot_args(ACTION_SCREENSHOT_FULL),
            Some(&["--full", "--copy"][..])
        );
        assert_eq!(
            screenshot_args(ACTION_SCREENSHOT_REGION),
            Some(&["--region", "--copy"][..])
        );
        assert_eq!(
            screenshot_args(ACTION_SCREENSHOT_WINDOW),
            Some(&["--active", "--copy"][..])
        );
        assert_eq!(screenshot_args(ACTION_LAUNCHER), None);
    }

    #[test]
    fn screenshot_shortcuts_are_three_independent_configurable_actions() {
        let mut registry = ShortcutRegistry::default();
        for (action, binding) in [
            (ACTION_SCREENSHOT_FULL, "Shift+Print"),
            (ACTION_SCREENSHOT_REGION, "Print"),
            (ACTION_SCREENSHOT_WINDOW, "Ctrl+Print"),
        ] {
            assert_eq!(
                registry.binding(action),
                Some(&KeyBinding::assigned(binding))
            );
            assert!(ACTIONS.contains(&action));
        }
        assert_eq!(
            registry.conflict_for(ACTION_SCREENSHOT_FULL, "Print"),
            Some(ACTION_SCREENSHOT_REGION.to_owned())
        );
        registry.clear(ACTION_SCREENSHOT_REGION).unwrap();
        assert_eq!(
            registry.binding(ACTION_SCREENSHOT_REGION),
            Some(&KeyBinding::unassigned())
        );
        registry.reset_one(ACTION_SCREENSHOT_REGION).unwrap();
        assert_eq!(
            registry.binding(ACTION_SCREENSHOT_REGION),
            Some(&KeyBinding::assigned("Print"))
        );
    }

    #[test]
    fn media_keys_default_to_xf86_bindings_without_changing_existing_defaults() {
        let registry = ShortcutRegistry::default();
        assert_eq!(
            registry.binding(ACTION_VOLUME_UP),
            Some(&KeyBinding::assigned("XF86AudioRaiseVolume"))
        );
        assert_eq!(
            registry.binding(ACTION_VOLUME_DOWN),
            Some(&KeyBinding::assigned("XF86AudioLowerVolume"))
        );
        assert_eq!(
            registry.binding(ACTION_VOLUME_MUTE),
            Some(&KeyBinding::assigned("XF86AudioMute"))
        );
        assert_eq!(
            registry.binding(ACTION_MIC_MUTE),
            Some(&KeyBinding::assigned("XF86AudioMicMute"))
        );
        assert_eq!(
            registry.binding(ACTION_BRIGHTNESS_UP),
            Some(&KeyBinding::assigned("XF86MonBrightnessUp"))
        );
        assert_eq!(
            registry.binding(ACTION_BRIGHTNESS_DOWN),
            Some(&KeyBinding::assigned("XF86MonBrightnessDown"))
        );
        assert!(ACTIONS.contains(&ACTION_BRIGHTNESS_UP));
        assert!(ACTIONS.contains(&ACTION_BRIGHTNESS_DOWN));
        assert_eq!(
            registry.binding(ACTION_SESSION_LOCK),
            Some(&KeyBinding::assigned("Super+L"))
        );
        assert_eq!(
            registry.binding(ACTION_WINDOW_CLOSE),
            Some(&KeyBinding::assigned("Super+Q"))
        );
    }

    #[test]
    fn super_arrows_tile_and_directional_focus_moves_to_super_alt_arrows() {
        let registry = ShortcutRegistry::default();
        for (tile, focus, arrow) in [
            (ACTION_TILE_LEFT, ACTION_FOCUS_LEFT, "Left"),
            (ACTION_TILE_RIGHT, ACTION_FOCUS_RIGHT, "Right"),
            (ACTION_TILE_UP, ACTION_FOCUS_UP, "Up"),
            (ACTION_TILE_DOWN, ACTION_FOCUS_DOWN, "Down"),
        ] {
            assert_eq!(
                registry.binding(tile),
                Some(&KeyBinding::assigned(format!("Super+{arrow}")))
            );
            assert_eq!(
                registry.binding(focus),
                Some(&KeyBinding::assigned(format!("Alt+Super+{arrow}")))
            );
            assert!(ACTIONS.contains(&tile) && ACTIONS.contains(&focus));
        }
        // Every default is distinct, so no grab is shadowed by another action.
        let mut keys: Vec<String> = registry
            .bindings()
            .values()
            .filter_map(|binding| binding.0.as_ref().map(|v| v.to_ascii_lowercase()))
            .collect();
        let total = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), total, "default bindings must not collide");
    }

    #[test]
    fn monitor_actions_have_distinct_non_conflicting_defaults() {
        let registry = ShortcutRegistry::default();
        for (action, key) in [
            (ACTION_MOVE_WINDOW_NEXT_MONITOR, "Alt+Shift+Super+Right"),
            (ACTION_MOVE_WINDOW_PREV_MONITOR, "Alt+Shift+Super+Left"),
            (ACTION_FOCUS_NEXT_MONITOR, "Ctrl+Shift+Super+Right"),
            (ACTION_FOCUS_PREV_MONITOR, "Ctrl+Shift+Super+Left"),
        ] {
            assert!(ACTIONS.contains(&action));
            assert_eq!(registry.binding(action), Some(&KeyBinding::assigned(key)));
            assert_eq!(registry.conflict_for(action, key), None);
        }
        // The requested focus-monitor chord is already owned by directional focus.
        assert_eq!(
            registry.binding(ACTION_FOCUS_RIGHT),
            Some(&KeyBinding::assigned("Alt+Super+Right"))
        );
    }

    #[test]
    fn legacy_focus_on_super_arrow_migrates_but_custom_focus_is_kept() {
        let persisted = BTreeMap::from([
            (ACTION_FOCUS_LEFT.to_owned(), "super+left".to_owned()),
            (ACTION_FOCUS_UP.to_owned(), "Ctrl+Super+K".to_owned()),
        ]);
        let effective = crate::services::shortcuts::effective_registry(&persisted, false)
            .expect("legacy config is valid");
        assert_eq!(
            effective.binding(ACTION_FOCUS_LEFT),
            Some(&KeyBinding::assigned("Alt+Super+Left"))
        );
        assert_eq!(
            effective.binding(ACTION_FOCUS_UP),
            Some(&KeyBinding::assigned("Ctrl+Super+K"))
        );
        // Tiling keeps Super+Left: the migrated focus no longer collides with it.
        assert_eq!(
            effective.binding(ACTION_TILE_LEFT),
            Some(&KeyBinding::assigned("Super+Left"))
        );
    }

    #[test]
    fn plus_key_survives_normalization() {
        assert_eq!(normalize("Ctrl++"), "Ctrl++");
        assert_eq!(normalize("Ctrl + +"), "Ctrl++");
        assert_eq!(normalize("Super+Shift++"), "Super+Shift++");
        assert_eq!(normalize("+"), "+");
        assert_eq!(normalize("Ctrl++Alt"), "Ctrl++Alt");
        // Separator-only edges still drop, as before.
        assert_eq!(normalize("Ctrl+"), "Ctrl");
        assert_eq!(normalize("Ctrl+Shift+d"), "Ctrl+Shift+d");
        assert_eq!(normalize("  Ctrl + Shift  "), "Ctrl+Shift");
        // Normalizing is idempotent, so a stored chord re-validates.
        for raw in ["Ctrl++", "+", "Super+Shift++"] {
            assert_eq!(normalize(&normalize(raw)), normalize(raw));
            assert!(validate_binding(&normalize(raw)).is_ok(), "{raw}");
        }
        assert!(validate_binding("Ctrl+").is_err());
        assert!(normalized_eq("Ctrl++", "ctrl++"));
        assert!(!normalized_eq("Ctrl++", "Ctrl"));
    }

    #[test]
    fn plus_key_chord_is_a_command_chord_and_bare_plus_is_a_typing_key() {
        assert!(is_bare_typing_key(&normalize("+")));
        assert!(!is_bare_typing_key(&normalize("Ctrl++")));
        assert!(!is_bare_typing_key(&normalize("Super++")));
        let mut registry = ShortcutRegistry::default();
        registry
            .set(ACTION_SHOW_DESKTOP, "Ctrl++")
            .expect("Ctrl++ is a valid chord");
        assert_eq!(
            registry.binding(ACTION_SHOW_DESKTOP),
            Some(&KeyBinding::assigned("Ctrl++"))
        );
        assert_eq!(
            registry
                .set(ACTION_SHOW_DESKTOP, "+")
                .expect_err("a bare + must be rejected")
                .code,
            ErrorCode::InvalidArgument
        );
    }

    #[test]
    fn bare_letter_or_digit_binding_is_rejected() {
        let mut registry = ShortcutRegistry::default();
        for binding in ["d", "D", "5", "Shift+q", "Shift+D"] {
            assert!(
                is_bare_typing_key(&normalize(binding)),
                "{binding} must be recognised as a typing key"
            );
            assert_eq!(
                registry
                    .set(ACTION_SHOW_DESKTOP, binding)
                    .expect_err("a bare typing key must be rejected")
                    .code,
                ErrorCode::InvalidArgument,
                "{binding}"
            );
        }
        // The chords and the modifier-only start binding stay valid.
        for binding in ["Super+d", "Ctrl+Alt+d", "Ctrl+Super+Left", "XF86AudioMute"] {
            assert!(!is_bare_typing_key(&normalize(binding)), "{binding}");
        }
        registry
            .set(ACTION_SHOW_DESKTOP, "Super+d")
            .expect("Super+d is valid");
        // A persisted set that lost its modifier is refused as a whole, so the WM grabs the
        // defaults instead of installing a bare-`d` grab.
        let persisted = BTreeMap::from([(ACTION_SHOW_DESKTOP.to_owned(), "d".to_owned())]);
        let error = crate::services::shortcuts::effective_registry(&persisted, false)
            .expect_err("a persisted bare letter must not load");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }

    #[test]
    fn show_desktop_defaults_keep_both_explicit_chords() {
        let registry = ShortcutRegistry::default();
        assert_eq!(
            registry.binding(ACTION_SHOW_DESKTOP),
            Some(&KeyBinding::assigned("Super+d"))
        );
        assert_eq!(
            registry.binding(ACTION_SHOW_DESKTOP_CTRL_ALT),
            Some(&KeyBinding::assigned("Ctrl+Alt+d"))
        );
        assert!(ACTIONS.contains(&ACTION_SHOW_DESKTOP));
        assert!(ACTIONS.contains(&ACTION_SHOW_DESKTOP_CTRL_ALT));
        // Both bindings resolve to their own action, so neither is unassigned by a conflict.
        let effective = crate::services::shortcuts::effective_registry(&BTreeMap::new(), false)
            .expect("defaults are valid");
        assert_eq!(effective, registry);
    }

    #[test]
    fn finder_has_super_f_and_ctrl_alt_f_and_fullscreen_moves_off_super_f() {
        let registry = ShortcutRegistry::default();
        assert_eq!(
            registry.binding(ACTION_OPEN_FINDER),
            Some(&KeyBinding::assigned("Super+F"))
        );
        assert_eq!(
            registry.binding(ACTION_OPEN_FINDER_CTRL_ALT),
            Some(&KeyBinding::assigned("Ctrl+Alt+F"))
        );
        assert_eq!(
            registry.binding(ACTION_WINDOW_FULLSCREEN),
            Some(&KeyBinding::assigned("Shift+Super+F"))
        );
        let effective = crate::services::shortcuts::effective_registry(&BTreeMap::new(), false)
            .expect("defaults are valid");
        assert_eq!(effective, registry);
    }

    #[test]
    fn alt_return_true_fullscreen_is_not_a_registry_grab() {
        // X11 grabs every registry chord passively, which would eat Alt+Enter from games.
        let registry = ShortcutRegistry::default();
        assert_eq!(registry.binding(ACTION_WINDOW_TRUE_FULLSCREEN), None);
        assert!(
            registry
                .bindings()
                .values()
                .all(|binding| binding.0.as_deref() != Some("Alt+Return")),
            "Alt+Return must stay out of the shared registry"
        );
        assert_eq!(
            registry.binding(ACTION_WINDOW_FULLSCREEN),
            Some(&KeyBinding::assigned("Shift+Super+F"))
        );
    }

    #[test]
    fn stored_fullscreen_override_on_super_f_keeps_it_and_finder_keeps_ctrl_alt_f() {
        let mut persisted = BTreeMap::new();
        persisted.insert(ACTION_WINDOW_FULLSCREEN.to_owned(), "Super+F".to_owned());
        let effective = crate::services::shortcuts::effective_registry(&persisted, false)
            .expect("persisted override is valid");
        assert_eq!(
            effective.binding(ACTION_WINDOW_FULLSCREEN),
            Some(&KeyBinding::assigned("Super+F"))
        );
        // Stored user choices win over the new default: registry order keeps fullscreen on Super+F.
        assert_eq!(
            effective.binding(ACTION_OPEN_FINDER),
            Some(&KeyBinding::unassigned())
        );
        assert_eq!(
            effective.binding(ACTION_OPEN_FINDER_CTRL_ALT),
            Some(&KeyBinding::assigned("Ctrl+Alt+F"))
        );
    }
}
