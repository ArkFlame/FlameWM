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

/// Result of the fullscreen classifier ([`transition`] with no previous intent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    None,
    /// Fullscreen was asked for explicitly by the client.
    Explicit,
    /// Fullscreen is implied by an exact output cover, with no state set.
    CoversOutput,
    /// Fullscreen was left by a compositor or client request while the window still covers the
    /// output. Windowed, but an output-sized configure must not re-enter fullscreen until the
    /// client's size actually differs from the output (or fullscreen is requested again).
    Left,
}

impl Intent {
    #[must_use]
    pub const fn is_fullscreen(self) -> bool {
        !matches!(self, Self::None | Self::Left)
    }

    /// Fullscreen placement implied by geometry alone, with no client or user request. Such a
    /// window keeps the fullscreen placement (no decorations) but must not be a scanout candidate.
    #[must_use]
    pub const fn is_inferred(self) -> bool {
        matches!(self, Self::CoversOutput)
    }

    /// A client that asks for maximize at map time is not covering its output to go fullscreen,
    /// even when its remembered size is exactly the output (Firefox on a small screen).
    #[must_use]
    pub const fn at_map(self, wants_maximized: bool) -> Self {
        if wants_maximized && self.is_inferred() {
            Self::Left
        } else {
            self
        }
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
    /// placed by `FlameWM`, so the caller passes `true` for them; override-redirect windows
    /// carry the X root position and must match exactly.
    pub at_output_origin: bool,
}

/// Classifies one window against the output rect (`output_size`) it is on.
///
/// `output_size` is `None` when no output is known; then only explicit state can make a window
/// fullscreen.
/// Test-only: production code always carries the previous intent through [`transition`].
#[cfg(test)]
#[must_use]
pub fn classify(evidence: Evidence, output_size: Option<(i32, i32)>) -> Intent {
    transition(Intent::None, evidence, output_size)
}

/// Classifies a window given its previous intent. This is what the caller must use after the first
/// classification: a client that drops `_NET_WM_STATE_FULLSCREEN` (leave fullscreen) while its
/// window still covers the output must not be re-derived as `CoversOutput`. Without this history
/// the implied cover would silently pull a Wine/SDL game straight back into fullscreen.
#[must_use]
pub fn transition(previous: Intent, evidence: Evidence, output_size: Option<(i32, i32)>) -> Intent {
    if evidence.menu_like {
        return Intent::None;
    }
    if evidence.explicit_state {
        return Intent::Explicit;
    }
    if previous == Intent::Explicit {
        // The client explicitly left fullscreen. Keep the leave latched: an output-sized windowed
        // size observed later must not re-enter through the implied cover.
        return Intent::Left;
    }
    let Some(output) = output_size else {
        return Intent::None;
    };
    if output.0 <= 0 || output.1 <= 0 || evidence.size.0 <= 0 || evidence.size.1 <= 0 {
        return Intent::None;
    }
    if previous == Intent::Left {
        // User left while covering the output: stay windowed while the size still equals the
        // output. Any other size means the client moved on, so the suppression ends.
        return if evidence.size == output {
            Intent::Left
        } else {
            Intent::None
        };
    }
    // An override-redirect window is only a candidate when its origin is exactly the output
    // origin; a managed window is placed there by us, so the origin test does not apply.
    if evidence.size == output && evidence.at_output_origin {
        return Intent::CoversOutput;
    }
    Intent::None
}

/// What a change of intent means for the compositor. The caller acts once per edge, so a rapid
/// enter/leave/enter sequence is applied in order without double-saving or double-restoring the
/// windowed rect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    None,
    /// Windowed -> fullscreen: save the windowed rect, then cover the output.
    Enter,
    /// Fullscreen -> windowed: restore the saved windowed rect.
    Leave,
    /// Still fullscreen but the client size changed (mode switch): re-cover the output, keep the
    /// saved windowed rect untouched.
    Resize,
}

/// Maps a previous and next intent (plus whether the client size changed) to the action edge.
#[must_use]
pub fn edge(previous: Intent, next: Intent, size_changed: bool) -> Edge {
    match (previous.is_fullscreen(), next.is_fullscreen()) {
        (false, true) => Edge::Enter,
        (true, false) => Edge::Leave,
        (true, true) if size_changed => Edge::Resize,
        _ => Edge::None,
    }
}

/// One state-machine step: the intent that results and the compositor edge it implies. Every
/// fullscreen path (EWMH client message, property change, Alt+Enter, override-redirect placement)
/// produces a `Step` from the previously applied intent, so the edge sequence is the same for all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub intent: Intent,
    pub edge: Edge,
}

/// Step for an explicit request (`_NET_WM_STATE` add/remove/toggle, or a compositor toggle). An
/// explicit `off` always lands on `Left`: an implied output cover must not survive a client or user
/// leave, even when the windowed size equals the output, so the cover cannot re-enter by itself.
#[must_use]
pub fn explicit_request(previous: Intent, on: bool) -> Step {
    let intent = if on { Intent::Explicit } else { Intent::Left };
    Step {
        intent,
        edge: edge(previous, intent, false),
    }
}

/// Windowed size to remember after a step. Only `Enter` captures a size: on `Leave`, `None` or
/// `Resize` the model already holds the fullscreen rect, so the stored windowed size is kept.
/// `CoversOutput` -> `Explicit` (`None` edge) keeps it too: the model saved the restore rect when
/// the implied cover was entered, and re-saving would store the output rect.
#[must_use]
pub fn remembered_size(edge: Edge, stored: Option<(i32, i32)>, current: (i32, i32)) -> (i32, i32) {
    match (edge, stored) {
        (Edge::Enter, _) | (_, None) => current,
        (_, Some(size)) => size,
    }
}

/// Step for an observed window (state property plus geometry), through [`transition`].
/// Test-only: the production path builds its [`Step`] from [`explicit_request`] or `transition`.
#[cfg(test)]
#[must_use]
pub fn observed_step(
    previous: Intent,
    evidence: Evidence,
    output_size: Option<(i32, i32)>,
    size_changed: bool,
) -> Step {
    let intent = transition(previous, evidence, output_size);
    Step {
        intent,
        edge: edge(previous, intent, size_changed),
    }
}

/// Top-left origin that centres a windowed client inside the output. Used when a game switches to
/// a smaller mode and expects letterboxing rather than pinning to the top-left corner. A client
/// larger than the output is pinned to the origin.
/// Test-only: no production placement uses a centred origin yet.
#[cfg(test)]
#[must_use]
pub fn centered_origin(window: (i32, i32), output: (i32, i32)) -> (i32, i32) {
    (
        (output.0 - window.0).max(0) / 2,
        (output.1 - window.1).max(0) / 2,
    )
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
    fn map_time_maximize_beats_an_implied_cover_only() {
        assert_eq!(Intent::CoversOutput.at_map(true), Intent::Left);
        assert_eq!(Intent::CoversOutput.at_map(false), Intent::CoversOutput);
        assert_eq!(Intent::Explicit.at_map(true), Intent::Explicit);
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

    #[test]
    fn leaving_fullscreen_while_output_sized_stays_windowed() {
        // Wine/SDL: alt+enter drops _NET_WM_STATE_FULLSCREEN but the windowed client still covers
        // the output. classify alone would re-derive CoversOutput; transition must not.
        let was_fs = Intent::Explicit;
        assert_eq!(transition(was_fs, managed(FHD), Some(FHD)), Intent::Left);
        assert_eq!(classify(managed(FHD), Some(FHD)), Intent::CoversOutput);
    }

    #[test]
    fn dropped_state_stays_left_across_unchanged_output_sized_observations() {
        // Explicit -> dropped at output size -> Left; later unchanged output-sized configures must
        // not re-enter, and only a size change ends the latch (then a true cover is a new Enter).
        let dropped = observed_step(Intent::Explicit, managed(FHD), Some(FHD), false);
        assert_eq!((dropped.intent, dropped.edge), (Intent::Left, Edge::Leave));
        let again = observed_step(dropped.intent, managed(FHD), Some(FHD), false);
        assert_eq!((again.intent, again.edge), (Intent::Left, Edge::None));
        let other = observed_step(again.intent, managed((1280, 720)), Some(FHD), true);
        assert_eq!((other.intent, other.edge), (Intent::None, Edge::None));
        let cover = observed_step(other.intent, managed(FHD), Some(FHD), true);
        assert_eq!(
            (cover.intent, cover.edge),
            (Intent::CoversOutput, Edge::Enter)
        );
    }

    #[test]
    fn inferred_cover_is_not_explicit_and_explicit_is_not_inferred() {
        assert!(Intent::CoversOutput.is_inferred());
        assert!(!Intent::Explicit.is_inferred());
        assert!(!Intent::Left.is_inferred());
        assert!(!Intent::None.is_inferred());
    }

    #[test]
    fn reenter_after_leave_is_explicit_again() {
        let left = transition(Intent::Explicit, managed(FHD), Some(FHD));
        assert_eq!(left, Intent::Left);
        let mut ev = managed((800, 600));
        ev.explicit_state = true;
        assert_eq!(transition(left, ev, Some(FHD)), Intent::Explicit);
    }

    #[test]
    fn rapid_toggle_sequence_produces_ordered_edges() {
        // enter, leave, enter, leave in quick succession with the same window size.
        let mut prev = Intent::None;
        let mut edges = Vec::new();
        let mut on = managed(FHD);
        on.explicit_state = true;
        let off = managed(FHD);
        for ev in [on, off, on, off] {
            let next = transition(prev, ev, Some(FHD));
            edges.push(edge(prev, next, false));
            prev = next;
        }
        assert_eq!(
            edges,
            vec![Edge::Enter, Edge::Leave, Edge::Enter, Edge::Leave]
        );
    }

    #[test]
    fn size_change_while_fullscreen_is_resize_not_toggle() {
        let prev = Intent::Explicit;
        let mut ev = managed((1280, 720));
        ev.explicit_state = true;
        let next = transition(prev, ev, Some(FHD));
        assert_eq!(next, Intent::Explicit);
        assert_eq!(edge(prev, next, true), Edge::Resize);
        assert_eq!(edge(prev, next, false), Edge::None);
    }

    #[test]
    fn explicit_to_implied_cover_while_fullscreen_is_not_a_leave() {
        // Still fullscreen by implied cover after the state flag changed shape: no restore.
        assert_eq!(
            edge(Intent::Explicit, Intent::CoversOutput, false),
            Edge::None
        );
    }

    #[test]
    fn edges_for_enter_and_leave() {
        assert_eq!(edge(Intent::None, Intent::Explicit, true), Edge::Enter);
        assert_eq!(edge(Intent::CoversOutput, Intent::None, true), Edge::Leave);
        assert_eq!(edge(Intent::None, Intent::None, true), Edge::None);
    }

    #[test]
    fn mode_switch_to_smaller_window_centres() {
        assert_eq!(centered_origin((800, 600), FHD), (560, 240));
        assert_eq!(centered_origin((1280, 720), FHD), (320, 180));
    }

    #[test]
    fn oversized_or_exact_window_pins_to_origin() {
        assert_eq!(centered_origin((1920, 1080), FHD), (0, 0));
        assert_eq!(centered_origin((2560, 1440), FHD), (0, 0));
    }

    #[test]
    fn odd_difference_floors_toward_origin() {
        // 1921 wide client on 1920 output stays at 0; 1919 on 1920 leaves 1px, floored to 0.
        assert_eq!(centered_origin((1919, 1079), FHD), (0, 0));
        assert_eq!(centered_origin((1000, 1), (1001, 4)), (0, 1));
    }

    #[test]
    fn explicit_toggles_in_quick_succession_order_their_edges() {
        // Alt+Enter, EWMH remove, add, toggle-off in one burst: each edge follows the applied intent.
        let mut prev = Intent::None;
        let mut edges = Vec::new();
        for on in [true, false, true, false] {
            let step = explicit_request(prev, on);
            edges.push(step.edge);
            prev = step.intent;
        }
        assert_eq!(
            edges,
            vec![Edge::Enter, Edge::Leave, Edge::Enter, Edge::Leave]
        );
        assert_eq!(prev, Intent::Left);
    }

    #[test]
    fn late_explicit_request_on_covering_window_is_not_a_second_enter() {
        // The window already covers the output (implied). A late client request must not save
        // the windowed rect a second time.
        let step = explicit_request(Intent::CoversOutput, true);
        assert_eq!(step.intent, Intent::Explicit);
        assert_eq!(step.edge, Edge::None);
    }

    #[test]
    fn explicit_leave_from_implied_cover_is_a_leave_even_at_output_size() {
        // A user toggle off on a window sized to the output must restore, not stay implied.
        let step = explicit_request(Intent::CoversOutput, false);
        assert_eq!(step.intent, Intent::Left);
        assert_eq!(step.edge, Edge::Leave);
    }

    #[test]
    fn alt_enter_leave_on_borderless_window_does_not_bounce_back() {
        // Alt+Enter leave on an X11 borderless window whose restored rect equals the output.
        let left = explicit_request(Intent::Explicit, false);
        assert_eq!((left.intent, left.edge), (Intent::Left, Edge::Leave));
        // Next configure at output size: stays windowed, no Enter, no placement.
        let configure = observed_step(left.intent, managed(FHD), Some(FHD), false);
        assert_eq!(
            (configure.intent, configure.edge),
            (Intent::Left, Edge::None)
        );
        assert!(!configure.intent.is_fullscreen());
        // Repeated configures keep suppressing.
        let again = observed_step(configure.intent, managed(FHD), Some(FHD), false);
        assert_eq!((again.intent, again.edge), (Intent::Left, Edge::None));
    }

    #[test]
    fn left_suppression_ends_when_client_size_leaves_output() {
        let left = Intent::Left;
        let shrunk = observed_step(left, managed((1280, 720)), Some(FHD), true);
        assert_eq!((shrunk.intent, shrunk.edge), (Intent::None, Edge::None));
        // After the size changed, a later return to output size is a genuine new cover.
        let back = observed_step(shrunk.intent, managed(FHD), Some(FHD), true);
        assert_eq!(
            (back.intent, back.edge),
            (Intent::CoversOutput, Edge::Enter)
        );
    }

    #[test]
    fn left_suppression_is_not_cleared_by_menus_or_missing_output() {
        let mut menu = managed(FHD);
        menu.menu_like = true;
        assert_eq!(transition(Intent::Left, menu, Some(FHD)), Intent::None);
        // No output known: nothing can imply a cover, so the record drops to None.
        assert_eq!(transition(Intent::Left, managed(FHD), None), Intent::None);
        // A zero-size configure is not a size change from the output, but it is not a cover either:
        // it drops the record to None rather than keeping the suppression on invalid geometry.
        assert_eq!(
            transition(Intent::Left, managed((0, 0)), Some(FHD)),
            Intent::None
        );
    }

    #[test]
    fn explicit_client_request_is_honored_after_user_leave() {
        // Re-request while suppressed: explicit state wins, one Enter, windowed size captured.
        let left = Intent::Left;
        let mut ev = managed(FHD);
        ev.explicit_state = true;
        assert_eq!(transition(left, ev, Some(FHD)), Intent::Explicit);
        let step = explicit_request(left, true);
        assert_eq!((step.intent, step.edge), (Intent::Explicit, Edge::Enter));
        assert_eq!(
            remembered_size(step.edge, Some(FHD), (800, 600)),
            (800, 600)
        );
    }

    #[test]
    fn wine_client_drop_stays_windowed_at_output_size_until_size_changes() {
        // Wine/SDL: explicit state dropped while covering the output, observed via configure.
        let dropped = observed_step(Intent::Explicit, managed(FHD), Some(FHD), false);
        assert_eq!((dropped.intent, dropped.edge), (Intent::Left, Edge::Leave));
    }

    #[test]
    fn override_redirect_wine_fullscreen_then_shrink_is_one_enter_one_leave() {
        let or_cover = Evidence {
            override_redirect: true,
            at_output_origin: true,
            ..managed(FHD)
        };
        let or_small = Evidence {
            override_redirect: true,
            at_output_origin: true,
            ..managed((800, 600))
        };
        let first = observed_step(Intent::None, or_cover, Some(FHD), false);
        assert_eq!(
            (first.intent, first.edge),
            (Intent::CoversOutput, Edge::Enter)
        );
        let second = observed_step(first.intent, or_small, Some(FHD), true);
        assert_eq!((second.intent, second.edge), (Intent::None, Edge::Leave));
    }

    #[test]
    fn explicit_size_change_while_fullscreen_is_resize_only() {
        let mut ev = managed((1280, 720));
        ev.explicit_state = true;
        let step = observed_step(Intent::Explicit, ev, Some(FHD), true);
        assert_eq!(step.intent, Intent::Explicit);
        assert_eq!(step.edge, Edge::Resize);
        let same = observed_step(Intent::Explicit, ev, Some(FHD), false);
        assert_eq!(same.edge, Edge::None);
    }

    #[test]
    fn remembered_size_table() {
        // Enter captures the current windowed size, whatever was stored before.
        assert_eq!(remembered_size(Edge::Enter, Some((800, 600)), FHD), FHD);
        assert_eq!(remembered_size(Edge::Enter, None, (800, 600)), (800, 600));
        // Leave, None and Resize keep the stored windowed size, never the fullscreen rect.
        assert_eq!(
            remembered_size(Edge::Leave, Some((800, 600)), FHD),
            (800, 600)
        );
        assert_eq!(
            remembered_size(Edge::None, Some((800, 600)), FHD),
            (800, 600)
        );
        assert_eq!(
            remembered_size(Edge::Resize, Some((800, 600)), (1280, 720)),
            (800, 600)
        );
        // Nothing stored yet: the current size is the only candidate.
        assert_eq!(remembered_size(Edge::Leave, None, (800, 600)), (800, 600));
    }

    #[test]
    fn covers_to_explicit_keeps_stored_windowed_size() {
        // Implied cover -> explicit: no edge, so the windowed size recorded at entry survives.
        let step = explicit_request(Intent::CoversOutput, true);
        assert_eq!(step.edge, Edge::None);
        assert_eq!(
            remembered_size(step.edge, Some((800, 600)), FHD),
            (800, 600)
        );
    }

    #[test]
    fn menu_stays_none_across_transition_history() {
        let menu = Evidence {
            menu_like: true,
            explicit_state: true,
            ..managed(FHD)
        };
        assert_eq!(transition(Intent::Explicit, menu, Some(FHD)), Intent::None);
    }
}
