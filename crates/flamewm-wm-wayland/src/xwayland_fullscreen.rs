//! Pure fullscreen intent for X11 windows (G02/G03). No X or State types, so the rules are tested on
//! the host.
//!
//! Evidence, strongest first:
//! - `Explicit`: `_NET_WM_STATE_FULLSCREEN` is set, initially (before map) or by a later client
//!   message. This is what EWMH clients send, SDL and Source included.
//! - `CoversOutput`: no state was set, but the window is exactly the size of the output it sits on
//!   at the output origin, and it is a plain top-level (not a transient, not a menu). This follows
//!   xwayland-satellite's `create_role_window`, which marks a window fullscreen when its size equals
//!   an output size.
//! - `None`: anything else. An override-redirect window that merely matches an emulated mode
//!   (800x600 on a 1920x1080 output) is `None`: without explicit state it is not forced fullscreen.
//!
//! Menus, tooltips, combo boxes, drag icons and notifications are `None` whatever their size: the
//! window type is the contract for them, so a menu that happens to be output-sized stays a menu.

/// Result of [`classify`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    None,
    /// Fullscreen was asked for explicitly by the client.
    Explicit,
    /// Fullscreen is implied by an exact output cover, with no state set.
    CoversOutput,
}

impl Intent {
    #[must_use]
    pub const fn is_fullscreen(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Everything the classifier reads about one window. Built by the caller from X properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evidence {
    /// `_NET_WM_STATE` contains `_NET_WM_STATE_FULLSCREEN`.
    pub explicit_state: bool,
    /// Window type is one of the menu-like types (menu, dropdown, popup, tooltip, combo, dnd,
    /// notification) or a `WM_TRANSIENT_FOR` child, which is never a fullscreen candidate.
    pub menu_like: bool,
    /// Override-redirect windows have no WM-managed type contract beyond their own type.
    pub override_redirect: bool,
    /// Client size in window pixels.
    pub size: (i32, i32),
    /// Whether the window's origin equals the origin of the output it sits on. Managed windows are
    /// placed by FlameWM, so the caller passes `true` for them; override-redirect windows carry the
    /// X root position and must match exactly.
    pub at_output_origin: bool,
}

/// Classifies one window against the output rect (`output_size`) it is on.
///
/// `output_size` is `None` when no output is known; then only explicit state can make a window
/// fullscreen.
#[must_use]
pub fn classify(evidence: Evidence, output_size: Option<(i32, i32)>) -> Intent {
    if evidence.menu_like {
        return Intent::None;
    }
    if evidence.explicit_state {
        return Intent::Explicit;
    }
    let Some(output) = output_size else {
        return Intent::None;
    };
    if output.0 <= 0 || output.1 <= 0 || evidence.size.0 <= 0 || evidence.size.1 <= 0 {
        return Intent::None;
    }
    // An override-redirect window is only a candidate when its origin is exactly the output
    // origin; a managed window is placed there by us, so the origin test does not apply.
    if evidence.size == output && evidence.at_output_origin {
        return Intent::CoversOutput;
    }
    Intent::None
}

/// Whether a `_NET_WM_WINDOW_TYPE` list contains any menu-like type. The caller passes the
/// interned atoms of the menu-like types and the window's own type values.
#[must_use]
pub fn has_menu_like_type(window_types: &[u32], menu_like_atoms: &[u32]) -> bool {
    window_types
        .iter()
        .any(|value| menu_like_atoms.contains(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: (i32, i32) = (1920, 1080);

    fn managed(size: (i32, i32)) -> Evidence {
        Evidence {
            explicit_state: false,
            menu_like: false,
            override_redirect: false,
            size,
            at_output_origin: true,
        }
    }

    #[test]
    fn explicit_state_is_fullscreen_at_any_size_without_output() {
        let mut ev = managed((800, 600));
        ev.explicit_state = true;
        assert_eq!(classify(ev, None), Intent::Explicit);
        assert_eq!(classify(ev, Some(FHD)), Intent::Explicit);
    }

    #[test]
    fn emulated_mode_without_state_stays_windowed() {
        // TF2-like: 800x600 emulated mode on a 1920x1080 output, no _NET_WM_STATE, override-redirect.
        let ev = Evidence {
            override_redirect: true,
            at_output_origin: true,
            ..managed((800, 600))
        };
        assert_eq!(classify(ev, Some(FHD)), Intent::None);
    }

    #[test]
    fn exact_output_cover_is_implied_fullscreen() {
        assert_eq!(classify(managed(FHD), Some(FHD)), Intent::CoversOutput);
        let or = Evidence {
            override_redirect: true,
            ..managed(FHD)
        };
        assert_eq!(classify(or, Some(FHD)), Intent::CoversOutput);
    }

    #[test]
    fn override_redirect_cover_must_sit_at_the_output_origin() {
        let or = Evidence {
            override_redirect: true,
            at_output_origin: false,
            ..managed(FHD)
        };
        assert_eq!(classify(or, Some(FHD)), Intent::None);
    }

    #[test]
    fn menus_are_never_fullscreen_even_when_explicit_or_output_sized() {
        let menu = Evidence {
            menu_like: true,
            override_redirect: true,
            ..managed(FHD)
        };
        assert_eq!(classify(menu, Some(FHD)), Intent::None);
        let explicit_menu = Evidence {
            menu_like: true,
            explicit_state: true,
            ..managed(FHD)
        };
        assert_eq!(classify(explicit_menu, Some(FHD)), Intent::None);
    }

    #[test]
    fn near_miss_sizes_are_not_covers() {
        assert_eq!(classify(managed((1920, 1079)), Some(FHD)), Intent::None);
        assert_eq!(classify(managed((1280, 720)), Some(FHD)), Intent::None);
    }

    #[test]
    fn zero_sizes_and_zero_outputs_are_none() {
        assert_eq!(classify(managed((0, 0)), Some(FHD)), Intent::None);
        assert_eq!(classify(managed(FHD), Some((0, 0))), Intent::None);
        assert_eq!(classify(managed(FHD), None), Intent::None);
    }

    #[test]
    fn menu_type_match_uses_any_listed_type() {
        assert!(has_menu_like_type(&[7, 9], &[3, 9]));
        assert!(!has_menu_like_type(&[7], &[3, 9]));
        assert!(!has_menu_like_type(&[], &[3, 9]));
    }

    #[test]
    fn intent_reports_fullscreen_only_when_set() {
        assert!(Intent::Explicit.is_fullscreen());
        assert!(Intent::CoversOutput.is_fullscreen());
        assert!(!Intent::None.is_fullscreen());
    }
}
