//! `wp_tearing_control_v1`: per-surface presentation hint and the pure policy that decides whether a
//! fullscreen direct-scanout frame may use a DRM asynchronous page flip.
//!
//! Protocol facts (`protocols/staging/tearing-control/tearing-control-v1.xml` in wayland-protocols
//! 0.32): `vsync` is the default, `async` asks for tearing, and an unknown value is a client bug that
//! this module treats as `vsync` so no frame is ever torn by accident. The hint is double buffered and
//! takes effect at the surface commit, so it lives in smithay's cached surface state.
//!
//! Reference behaviour: `.vendor/mangowm/src/ext-protocol/tearing.c` `check_tearing_frame_allow`
//! (tearing only for the active fullscreen client on its output, `tearing_hint` honoured or forced)
//! and `.vendor/sway/sway/desktop/tearing.c` (the hint is copied from the surface on `set_hint`).
//! wlroots keeps the same hint in `wlr_tearing_control_v1.current`, updated on surface commit.
//!
//! No display, seat or GPU is touched here. The DRM side and the dispatch glue are separate hunks;
//! see `docs/fusion/hunks/tearing-control.md`.

use smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::wp_tearing_control_v1::PresentationHint;
use smithay::reexports::wayland_server::{DisplayHandle, WEnum};
use smithay::wayland::compositor::Cacheable;

/// The presentation hint a client set on its surface, after mapping unknown wire values to `Vsync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TearingHint {
    /// Pageflips wait for vblank. The protocol default.
    #[default]
    Vsync,
    /// The client accepts tearing in exchange for latency.
    Async,
}

/// Maps the wire value from `set_presentation_hint` to a hint. Unknown values fall back to `Vsync`.
#[must_use]
pub fn hint_from_wire(hint: WEnum<PresentationHint>) -> TearingHint {
    match hint {
        WEnum::Value(PresentationHint::Async) => TearingHint::Async,
        // The generated enum is non-exhaustive: any other value is treated as the vsync default.
        _ => TearingHint::Vsync,
    }
}

/// Double-buffered per-surface state: the hint the client committed last.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TearingCachedState {
    pub hint: TearingHint,
}

impl Cacheable for TearingCachedState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// Marker in a surface's data map: the surface already has a `wp_tearing_control_v1` object.
/// `get_tearing_control` on a marked surface is the `tearing_control_exists` protocol error.
#[derive(Debug, Default)]
pub struct TearingLive;

/// Which tearing policy the user configured for this session.
///
/// `Disabled` never tears. `Hinted` tears only when the client asked for `async`. `Forced` tears on
/// every eligible fullscreen frame whatever the client hinted, like mangowm's fullscreen-only mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TearingPolicy {
    #[default]
    Disabled,
    Hinted,
    Forced,
}

impl TearingPolicy {
    /// Reads the session policy from `FLAMEWM_TEARING` (`off`, `hinted` or `forced`, case-insensitive).
    /// Unset, empty or unknown values stay `Disabled`: tearing is always an explicit opt-in.
    #[must_use]
    pub fn from_env_value(value: Option<&str>) -> Self {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("hinted") => Self::Hinted,
            Some("forced") => Self::Forced,
            _ => Self::Disabled,
        }
    }
}

/// Everything the policy needs about one frame. The caller fills it from compositor state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TearingQuery {
    pub policy: TearingPolicy,
    /// The hint the scanned-out surface committed.
    pub hint: TearingHint,
    /// The surface is the fullscreen window of its output.
    pub fullscreen: bool,
    /// The frame goes straight from the client buffer to the primary plane (no compositor composite).
    pub unredirected: bool,
    /// Exactly one output is enabled. Async flips on a multi-output commit would tear every head.
    pub single_output: bool,
    /// The DRM driver reports asynchronous page-flip support for this device.
    pub async_flip_supported: bool,
}

/// How the frame is flipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlipMode {
    /// Wait for vblank (the normal path).
    Vsync,
    /// Asynchronous page flip (`DRM_MODE_PAGE_FLIP_ASYNC`).
    Async,
}

/// Why a frame must stay on vsync, in the order the checks run. `None` means the frame may tear.
///
/// Returns `Some("tearing_disabled")` before anything else so a disabled config never logs a reason
/// for every frame. `Some("hint_vsync")` only applies under `Hinted`, where the client asked for vsync.
#[must_use]
pub fn refusal(query: TearingQuery) -> Option<&'static str> {
    if query.policy == TearingPolicy::Disabled {
        return Some("tearing_disabled");
    }
    if !query.single_output {
        return Some("multiple_outputs");
    }
    if !query.fullscreen {
        return Some("not_fullscreen");
    }
    if !query.unredirected {
        return Some("composited");
    }
    if !query.async_flip_supported {
        return Some("no_async_flip_capability");
    }
    if query.policy == TearingPolicy::Hinted && query.hint == TearingHint::Vsync {
        return Some("hint_vsync");
    }
    None
}

/// The flip mode for one frame. `Async` only when [`refusal`] finds no reason to stay on vsync.
#[must_use]
pub fn flip_mode(query: TearingQuery) -> FlipMode {
    match refusal(query) {
        None => FlipMode::Async,
        Some(_) => FlipMode::Vsync,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A query that would tear under `Hinted` with an async hint. Each test breaks one field.
    fn eligible() -> TearingQuery {
        TearingQuery {
            policy: TearingPolicy::Hinted,
            hint: TearingHint::Async,
            fullscreen: true,
            unredirected: true,
            single_output: true,
            async_flip_supported: true,
        }
    }

    #[test]
    fn unknown_wire_value_is_vsync() {
        assert_eq!(hint_from_wire(WEnum::Unknown(7)), TearingHint::Vsync);
        assert_eq!(hint_from_wire(WEnum::Unknown(u32::MAX)), TearingHint::Vsync);
    }

    #[test]
    fn wire_values_map_to_hints() {
        assert_eq!(
            hint_from_wire(WEnum::Value(PresentationHint::Vsync)),
            TearingHint::Vsync
        );
        assert_eq!(
            hint_from_wire(WEnum::Value(PresentationHint::Async)),
            TearingHint::Async
        );
    }

    #[test]
    fn default_hint_and_default_policy_are_safe() {
        assert_eq!(TearingHint::default(), TearingHint::Vsync);
        assert_eq!(TearingPolicy::default(), TearingPolicy::Disabled);
        assert_eq!(TearingCachedState::default().hint, TearingHint::Vsync);
    }

    #[test]
    fn hinted_async_fullscreen_unredirected_single_output_tears() {
        assert_eq!(refusal(eligible()), None);
        assert_eq!(flip_mode(eligible()), FlipMode::Async);
    }

    #[test]
    fn disabled_never_tears_even_when_everything_else_holds() {
        let query = TearingQuery {
            policy: TearingPolicy::Disabled,
            ..eligible()
        };
        assert_eq!(refusal(query), Some("tearing_disabled"));
        assert_eq!(flip_mode(query), FlipMode::Vsync);
    }

    #[test]
    fn disabled_wins_over_forced_hint_and_other_failures() {
        // The first check answers, so a disabled config is never reported as another reason.
        let query = TearingQuery {
            policy: TearingPolicy::Disabled,
            hint: TearingHint::Async,
            fullscreen: false,
            unredirected: false,
            single_output: false,
            async_flip_supported: false,
        };
        assert_eq!(refusal(query), Some("tearing_disabled"));
    }

    #[test]
    fn multiple_outputs_refuse_async() {
        let query = TearingQuery {
            single_output: false,
            ..eligible()
        };
        assert_eq!(refusal(query), Some("multiple_outputs"));
        assert_eq!(flip_mode(query), FlipMode::Vsync);
    }

    #[test]
    fn windowed_surface_never_tears() {
        let query = TearingQuery {
            fullscreen: false,
            ..eligible()
        };
        assert_eq!(refusal(query), Some("not_fullscreen"));
        assert_eq!(flip_mode(query), FlipMode::Vsync);
    }

    #[test]
    fn composited_frame_never_tears() {
        // A fullscreen window that is composited with a panel or overlay is not unredirected.
        let query = TearingQuery {
            unredirected: false,
            ..eligible()
        };
        assert_eq!(refusal(query), Some("composited"));
        assert_eq!(flip_mode(query), FlipMode::Vsync);
    }

    #[test]
    fn missing_driver_capability_refuses_async() {
        let query = TearingQuery {
            async_flip_supported: false,
            ..eligible()
        };
        assert_eq!(refusal(query), Some("no_async_flip_capability"));
        assert_eq!(flip_mode(query), FlipMode::Vsync);
    }

    #[test]
    fn hinted_vsync_stays_on_vsync() {
        let query = TearingQuery {
            hint: TearingHint::Vsync,
            ..eligible()
        };
        assert_eq!(refusal(query), Some("hint_vsync"));
        assert_eq!(flip_mode(query), FlipMode::Vsync);
    }

    #[test]
    fn forced_ignores_the_client_hint() {
        let query = TearingQuery {
            policy: TearingPolicy::Forced,
            hint: TearingHint::Vsync,
            ..eligible()
        };
        assert_eq!(refusal(query), None);
        assert_eq!(flip_mode(query), FlipMode::Async);
    }

    #[test]
    fn forced_still_respects_every_hard_precondition() {
        let base = TearingQuery {
            policy: TearingPolicy::Forced,
            ..eligible()
        };
        assert_eq!(
            flip_mode(TearingQuery {
                fullscreen: false,
                ..base
            }),
            FlipMode::Vsync
        );
        assert_eq!(
            flip_mode(TearingQuery {
                unredirected: false,
                ..base
            }),
            FlipMode::Vsync
        );
        assert_eq!(
            flip_mode(TearingQuery {
                single_output: false,
                ..base
            }),
            FlipMode::Vsync
        );
        assert_eq!(
            flip_mode(TearingQuery {
                async_flip_supported: false,
                ..base
            }),
            FlipMode::Vsync
        );
    }

    #[test]
    fn check_order_reports_the_first_failing_precondition() {
        // Several failures at once: the reason is the first one in the documented order.
        let query = TearingQuery {
            policy: TearingPolicy::Hinted,
            hint: TearingHint::Vsync,
            fullscreen: false,
            unredirected: false,
            single_output: false,
            async_flip_supported: false,
        };
        assert_eq!(refusal(query), Some("multiple_outputs"));
        let query = TearingQuery {
            single_output: true,
            ..query
        };
        assert_eq!(refusal(query), Some("not_fullscreen"));
    }

    #[test]
    fn env_policy_defaults_to_disabled() {
        assert_eq!(TearingPolicy::from_env_value(None), TearingPolicy::Disabled);
        assert_eq!(
            TearingPolicy::from_env_value(Some("")),
            TearingPolicy::Disabled
        );
        assert_eq!(
            TearingPolicy::from_env_value(Some("off")),
            TearingPolicy::Disabled
        );
        assert_eq!(
            TearingPolicy::from_env_value(Some("maybe")),
            TearingPolicy::Disabled
        );
    }

    #[test]
    fn env_policy_parses_hinted_and_forced() {
        assert_eq!(
            TearingPolicy::from_env_value(Some("hinted")),
            TearingPolicy::Hinted
        );
        assert_eq!(
            TearingPolicy::from_env_value(Some(" Forced ")),
            TearingPolicy::Forced
        );
        assert_eq!(
            TearingPolicy::from_env_value(Some("FORCED")),
            TearingPolicy::Forced
        );
    }
}
