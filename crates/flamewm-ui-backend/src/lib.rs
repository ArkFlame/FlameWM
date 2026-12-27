//! Backend-neutral choice between the X11 and Wayland UI backends.
//!
//! This is pure policy. Callers read the environment through `Environment::resolve` and this crate
//! decides which backend an app opens. The only I/O is one connect-and-drop probe of a Wayland
//! socket, which is what proves a compositor is listening: a stale socket file can outlive it.
//! Readiness is an explicit input, so `auto` cannot pick Wayland before its backend exists.

mod backend;
mod events;

pub use backend::{UiBackend, WakeSource, WindowConfig, WindowIdentity, WindowSession};
pub use events::{
    DropPayload, UiActionEvent, UiActionPhase, UiControllerEvent, UiDragAction, UiDragEvent,
    UiKeyEvent, UiKeyPhase, UiWakeDrain, UiWindowRole,
};

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Forces a backend: `auto` (the default), `x11` or `wayland`. Any other value means `auto`.
pub const BACKEND_ENV: &str = "FLAMEWM_UI_BACKEND";
/// Standard Wayland socket name, relative to `XDG_RUNTIME_DIR` or absolute.
pub const WAYLAND_DISPLAY_ENV: &str = "WAYLAND_DISPLAY";
/// Compositor hint with the socket name. Children that run on `XWayland` lose `WAYLAND_DISPLAY`,
/// so this is how they still find the socket. Same value as
/// `flamewm_session_core::WAYLAND_SOCKET_HINT_ENV`; kept literal so this crate has no dependencies.
pub const WAYLAND_HINT_ENV: &str = "FLAMEWM_WAYLAND_DISPLAY";
const RUNTIME_DIR_ENV: &str = "XDG_RUNTIME_DIR";

/// Whether the Wayland UI backend is complete enough for `auto` to pick it. Flip this only in the
/// same change that completes the backend.
pub const WAYLAND_BACKEND_READY: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiBackendKind {
    X11,
    Wayland,
}

impl UiBackendKind {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::X11 => "x11",
            Self::Wayland => "wayland",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackendPreference {
    #[default]
    Auto,
    X11,
    Wayland,
}

impl BackendPreference {
    /// Reads `FLAMEWM_UI_BACKEND`. Unset, empty and unknown values all mean `Auto`.
    #[must_use]
    pub fn parse(raw: Option<&OsStr>) -> Self {
        match raw
            .and_then(OsStr::to_str)
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("x11") => Self::X11,
            Some("wayland") => Self::Wayland,
            _ => Self::Auto,
        }
    }
}

/// What the process can see: the requested preference and a Wayland socket that accepts a
/// connection, if one exists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    pub preference: BackendPreference,
    pub wayland_socket: Option<PathBuf>,
}

impl Environment {
    /// Builds the environment from `var` lookups and a socket probe. Both are injected so tests
    /// run without a real session.
    pub fn resolve(
        var: impl Fn(&str) -> Option<OsString>,
        accepts: impl Fn(&Path) -> bool,
    ) -> Self {
        Self {
            preference: BackendPreference::parse(var(BACKEND_ENV).as_deref()),
            wayland_socket: find_wayland_socket(&var, &accepts),
        }
    }
}

/// Why a backend was chosen. Callers log it so a fallback is never silent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// `x11` was requested.
    RequestedX11,
    /// `wayland` was requested and a live socket exists.
    RequestedWayland,
    /// `auto` found a live socket and the Wayland backend is ready.
    AutoWayland,
    /// Wayland was wanted and a live socket exists, but the Wayland backend is not ready.
    WaylandNotReady,
    /// `wayland` was requested but no live socket exists.
    NoWaylandSocket,
    /// `auto` without a live Wayland socket: X11, as before.
    AutoX11,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub kind: UiBackendKind,
    pub reason: Reason,
}

/// Chooses the backend. Pure: `wayland_ready` is an argument, so both states are testable.
#[must_use]
pub fn select(env: &Environment, wayland_ready: bool) -> Selection {
    let x11 = |reason| Selection {
        kind: UiBackendKind::X11,
        reason,
    };
    match env.preference {
        BackendPreference::X11 => x11(Reason::RequestedX11),
        BackendPreference::Auto | BackendPreference::Wayland => {
            let explicit = env.preference == BackendPreference::Wayland;
            if env.wayland_socket.is_none() {
                return x11(if explicit {
                    Reason::NoWaylandSocket
                } else {
                    Reason::AutoX11
                });
            }
            if !wayland_ready {
                return x11(Reason::WaylandNotReady);
            }
            Selection {
                kind: UiBackendKind::Wayland,
                reason: if explicit {
                    Reason::RequestedWayland
                } else {
                    Reason::AutoWayland
                },
            }
        }
    }
}

/// The backend this process should open now, from the real environment and the real socket.
#[must_use]
pub fn select_from_process() -> Selection {
    let env = Environment::resolve(|name| std::env::var_os(name), socket_accepts);
    select(&env, WAYLAND_BACKEND_READY)
}

/// Finds the Wayland socket a child should use. `WAYLAND_DISPLAY` is tried first, then the
/// compositor hint. A relative name is taken under `XDG_RUNTIME_DIR`. A candidate counts only when
/// `accepts` says a connection succeeds.
pub fn find_wayland_socket(
    var: impl Fn(&str) -> Option<OsString>,
    accepts: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let runtime_dir = var(RUNTIME_DIR_ENV).map(PathBuf::from);
    [WAYLAND_DISPLAY_ENV, WAYLAND_HINT_ENV]
        .into_iter()
        .find_map(|name| {
            let raw = PathBuf::from(var(name)?);
            if raw.as_os_str().is_empty() {
                return None;
            }
            let path = if raw.is_absolute() {
                raw
            } else {
                runtime_dir.as_ref()?.join(raw)
            };
            accepts(&path).then_some(path)
        })
}

/// True when a compositor accepts a connection on `path`. The stream is dropped at once.
#[must_use]
pub fn socket_accepts(path: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), OsString::from(value)))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn live(_: &Path) -> bool {
        true
    }

    fn dead(_: &Path) -> bool {
        false
    }

    const SESSION: [(&str, &str); 2] = [
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ("WAYLAND_DISPLAY", "wayland-0"),
    ];

    fn with(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        SESSION
            .iter()
            .copied()
            .chain(extra.iter().copied())
            .collect()
    }

    fn env_of(pairs: &[(&str, &str)], accepts: impl Fn(&Path) -> bool) -> Environment {
        Environment::resolve(vars(pairs), accepts)
    }

    #[test]
    fn auto_stays_on_x11_while_wayland_is_not_ready() {
        let env = env_of(&SESSION, live);
        assert_eq!(
            select(&env, false),
            Selection {
                kind: UiBackendKind::X11,
                reason: Reason::WaylandNotReady,
            }
        );
    }

    #[test]
    fn auto_picks_wayland_once_ready_and_live() {
        let env = env_of(&SESSION, live);
        assert_eq!(
            select(&env, true),
            Selection {
                kind: UiBackendKind::Wayland,
                reason: Reason::AutoWayland,
            }
        );
    }

    #[test]
    fn auto_without_a_live_socket_is_x11_even_when_ready() {
        let env = env_of(&SESSION, dead);
        assert_eq!(select(&env, true).reason, Reason::AutoX11);
        assert_eq!(select(&env, true).kind, UiBackendKind::X11);
    }

    #[test]
    fn x11_request_ignores_a_live_socket_and_readiness() {
        let env = env_of(&with(&[(BACKEND_ENV, "x11")]), live);
        assert_eq!(select(&env, true).kind, UiBackendKind::X11);
        assert_eq!(select(&env, true).reason, Reason::RequestedX11);
    }

    #[test]
    fn wayland_request_falls_back_with_a_reason_when_not_ready() {
        let env = env_of(&with(&[(BACKEND_ENV, "wayland")]), live);
        assert_eq!(select(&env, false).reason, Reason::WaylandNotReady);
        assert_eq!(select(&env, true).kind, UiBackendKind::Wayland);
        assert_eq!(select(&env, true).reason, Reason::RequestedWayland);
    }

    #[test]
    fn wayland_request_without_a_socket_is_x11_with_reason() {
        let env = env_of(&with(&[(BACKEND_ENV, "wayland")]), dead);
        assert_eq!(
            select(&env, true),
            Selection {
                kind: UiBackendKind::X11,
                reason: Reason::NoWaylandSocket,
            }
        );
    }

    #[test]
    fn the_shipped_default_never_selects_wayland() {
        let env = env_of(&SESSION, live);
        assert_eq!(select(&env, WAYLAND_BACKEND_READY).kind, UiBackendKind::X11);
    }

    #[test]
    fn preference_parsing_treats_unknown_values_as_auto() {
        assert_eq!(BackendPreference::parse(None), BackendPreference::Auto);
        assert_eq!(
            BackendPreference::parse(Some(OsStr::new(""))),
            BackendPreference::Auto
        );
        assert_eq!(
            BackendPreference::parse(Some(OsStr::new("bogus"))),
            BackendPreference::Auto
        );
        assert_eq!(
            BackendPreference::parse(Some(OsStr::new(" Wayland "))),
            BackendPreference::Wayland
        );
        assert_eq!(
            BackendPreference::parse(Some(OsStr::new("X11"))),
            BackendPreference::X11
        );
    }

    #[test]
    fn relative_socket_name_is_joined_to_the_runtime_dir() {
        let path = find_wayland_socket(vars(&SESSION), live);
        assert_eq!(path, Some(PathBuf::from("/run/user/1000/wayland-0")));
    }

    #[test]
    fn absolute_socket_name_is_used_as_is() {
        let pairs = [("WAYLAND_DISPLAY", "/srv/wl/wayland-9")];
        let path = find_wayland_socket(vars(&pairs), live);
        assert_eq!(path, Some(PathBuf::from("/srv/wl/wayland-9")));
    }

    #[test]
    fn hint_is_used_when_wayland_display_is_unset_or_empty() {
        let unset = [
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            (WAYLAND_HINT_ENV, "wayland-2"),
        ];
        assert_eq!(
            find_wayland_socket(vars(&unset), live),
            Some(PathBuf::from("/run/user/1000/wayland-2"))
        );
        let empty = [
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("WAYLAND_DISPLAY", ""),
            (WAYLAND_HINT_ENV, "wayland-2"),
        ];
        assert_eq!(
            find_wayland_socket(vars(&empty), live),
            Some(PathBuf::from("/run/user/1000/wayland-2"))
        );
    }

    #[test]
    fn a_dead_primary_socket_falls_through_to_a_live_hint() {
        let accepts = |path: &Path| path.ends_with("wayland-2");
        let pairs = with(&[(WAYLAND_HINT_ENV, "wayland-2")]);
        assert_eq!(
            find_wayland_socket(vars(&pairs), accepts),
            Some(PathBuf::from("/run/user/1000/wayland-2"))
        );
    }

    #[test]
    fn relative_name_without_a_runtime_dir_finds_nothing() {
        let pairs = [("WAYLAND_DISPLAY", "wayland-0")];
        assert_eq!(find_wayland_socket(vars(&pairs), live), None);
    }

    #[test]
    fn no_variables_means_no_socket_and_x11() {
        let env = Environment::resolve(vars(&[]), live);
        assert_eq!(env, Environment::default());
        assert_eq!(select(&env, true).kind, UiBackendKind::X11);
    }
}
