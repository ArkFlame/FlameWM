//! Advertising `ext-session-lock-v1`.
//!
//! The `FlameWM` lock UI is an ordinary Wayland client, so the only way it can paint over a locked
//! session is for the compositor to offer `ext_session_lock_manager_v1`. This module owns that
//! one call so the compositor and its test install the global the same way.

use smithay::reexports::wayland_server::{Client, DisplayHandle};
use smithay::wayland::session_lock::SessionLockManagerState;

/// Creates the session-lock global on `display` for the clients `filter` admits.
///
/// Smithay does not refuse a second lock itself: every request reaches the handler's `lock`, which
/// must drop the newcomer's `SessionLocker` (answered with `finished`) while a live holder owns the
/// session. Only the holder can unlock. A dead holder leaves the lock open to takeover by any client that
/// can bind this global, so the compositor's filter must keep sandboxed clients out.
#[must_use]
pub fn install<D, F>(display: &DisplayHandle, filter: F) -> SessionLockManagerState
where
    F: for<'c> Fn(&'c Client) -> bool + Send + Sync + 'static,
    D: smithay::wayland::session_lock::SessionLockHandler
        + smithay::reexports::wayland_server::Dispatch<
            smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_manager_v1::ExtSessionLockManagerV1,
            (),
        >
        + smithay::reexports::wayland_server::GlobalDispatch<
            smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_manager_v1::ExtSessionLockManagerV1,
            smithay::wayland::session_lock::SessionLockManagerGlobalData,
        >
        + smithay::reexports::wayland_server::Dispatch<
            smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
            smithay::wayland::session_lock::SessionLockState,
        >
        + 'static,
{
    SessionLockManagerState::new::<D, F>(display, filter)
}
