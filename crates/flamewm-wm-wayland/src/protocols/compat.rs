//! Client-compatibility protocols: primary selection, cursor shape, xdg-activation and idle inhibit.
//!
//! Each protocol's handler lives here so the shared `state.rs`/`handlers.rs` files only gain
//! registration lines. Globals that need no per-object state are created in `State::new`.

use std::collections::HashSet;
use std::hash::Hash;
use std::time::Duration;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Resource, Weak};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::{
    delegate_cursor_shape, delegate_idle_inhibit, delegate_primary_selection,
    delegate_xdg_activation,
};

use crate::state::State;

/// A token is honored only this long after the client was given it.
pub const ACTIVATION_TOKEN_MAX_AGE: Duration = Duration::from_secs(10);

/// Issued activation tokens are dropped after this long, whether or not a request used them.
/// Kept above `ACTIVATION_TOKEN_MAX_AGE` so a token is never pruned while still honored.
pub const ACTIVATION_TOKEN_RETENTION: Duration = Duration::from_secs(30);

/// Upper bound on live (unexpired, unused) activation tokens. A client looping
/// `get_activation_token` past this gets tokens that are never stored, so memory stays bounded.
pub const MAX_PENDING_ACTIVATION_TOKENS: usize = 256;

/// Focus-steal policy for `xdg-activation-v1`: focus moves only for a token that was created from
/// a user input event (`has_input_serial`) and is still fresh. Anything else is ignored.
///
/// Known gap: `has_input_serial` only checks that the client supplied a serial. The compositor
/// does not yet keep a ring of the serials it issued to clients (`state::next_serial` is called
/// at each keyboard/pointer send site without recording the value), so a client can fabricate a
/// serial and still pass. Closing it needs that ring plus a seat match at the send sites in
/// `input/keyboard.rs`, `input/buttons.rs` and `input/pointer.rs`; until then the token-age cap
/// and single-use removal are the only limits.
pub fn activation_allowed(has_input_serial: bool, age: Duration) -> bool {
    has_input_serial && age <= ACTIVATION_TOKEN_MAX_AGE
}

/// Whether an issued token is still kept, judged by its age.
pub fn token_retained(age: Duration) -> bool {
    age <= ACTIVATION_TOKEN_RETENTION
}

/// Whether a new token may be issued when `pending` live tokens are already stored.
pub fn admit_new_token(pending: usize) -> bool {
    pending < MAX_PENDING_ACTIVATION_TOKENS
}

/// Set of keys (inhibiting surfaces) that each hold one idle inhibition. Idle is inhibited while
/// any key is present, so repeated `inhibit` calls from one surface count once. Membership is
/// a hash lookup, and keys whose owner died are dropped by `prune` (the caller supplies liveness).
pub struct InhibitSet<K> {
    keys: HashSet<K>,
}

impl<K> Default for InhibitSet<K> {
    fn default() -> Self {
        Self {
            keys: HashSet::new(),
        }
    }
}

impl<K: Eq + Hash> InhibitSet<K> {
    pub fn inhibit(&mut self, key: K) {
        self.keys.insert(key);
    }

    pub fn uninhibit(&mut self, key: &K) {
        self.keys.remove(key);
    }

    /// Drops every key for which `alive` returns false.
    pub fn prune(&mut self, mut alive: impl FnMut(&K) -> bool) {
        self.keys.retain(|key| alive(key));
    }

    /// Prunes dead keys, then reports whether any inhibition remains.
    pub fn is_inhibited(&mut self, alive: impl FnMut(&K) -> bool) -> bool {
        self.prune(alive);
        !self.keys.is_empty()
    }
}

/// Protocol state that must outlive `State::new`: the primary-selection and activation globals
/// keep per-object data, the idle inhibitors are read by the idle timer.
pub struct CompatState {
    pub primary_selection: PrimarySelectionState,
    pub xdg_activation: XdgActivationState,
    /// Keyed by weak handles so an inhibitor never keeps its surface alive; dead ones are pruned.
    pub idle_inhibitors: InhibitSet<Weak<WlSurface>>,
    /// Text kept after its owner exits (see `clipboard`).
    pub clipboard: crate::clipboard::TextPersistence,
}

impl CompatState {
    /// Creates the globals. Cursor-shape and idle-inhibit managers keep no state here, so their
    /// return values are dropped (the global lives in the display).
    pub fn new(display: &smithay::reexports::wayland_server::DisplayHandle) -> Self {
        let _cursor_shape = CursorShapeManagerState::new::<State>(display);
        let _idle_inhibit = IdleInhibitManagerState::new::<State>(display);
        Self {
            primary_selection: PrimarySelectionState::new::<State>(display),
            xdg_activation: XdgActivationState::new::<State>(display),
            idle_inhibitors: InhibitSet::default(),
            clipboard: crate::clipboard::TextPersistence::default(),
        }
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.compat.primary_selection
    }
}

delegate_primary_selection!(State);

// cursor-shape requires the tablet seat hook; the compositor has no tablet tool cursors yet, so the
// trait's default (ignore tool images) is the intended behavior.
impl TabletSeatHandler for State {}
delegate_cursor_shape!(State);

/// Drops issued tokens older than `ACTIVATION_TOKEN_RETENTION`. smithay never expires them itself.
fn prune_activation_tokens(state: &mut XdgActivationState) {
    state.retain_tokens(|_, data| token_retained(data.timestamp.elapsed()));
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.compat.xdg_activation
    }

    fn token_created(&mut self, _token: XdgActivationToken, _data: XdgActivationTokenData) -> bool {
        // Returning false leaves the token unstored; the client still gets a string back, which
        // simply never activates anything.
        prune_activation_tokens(&mut self.compat.xdg_activation);
        admit_new_token(self.compat.xdg_activation.tokens().count())
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        prune_activation_tokens(&mut self.compat.xdg_activation);
        let age = token_data.timestamp.elapsed();
        if !activation_allowed(token_data.serial.is_some(), age) {
            return;
        }
        // Single use: a token that focused a window cannot be replayed.
        self.compat.xdg_activation.remove_token(&token);
        if let Some(id) = self.window_for_surface(&surface) {
            self.set_focus(Some(id));
        }
    }
}

delegate_xdg_activation!(State);

impl State {
    /// Publishes the inhibitor set to the power registry, so the idle timer sees it.
    fn publish_idle_inhibition(&mut self) {
        let set = &mut self.compat.idle_inhibitors;
        let any = set.is_inhibited(|held| held.is_alive());
        self.output_power.set_idle_inhibited(any);
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        let set = &mut self.compat.idle_inhibitors;
        set.prune(|held| held.is_alive());
        set.inhibit(surface.downgrade());
        self.publish_idle_inhibition();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        let set = &mut self.compat.idle_inhibitors;
        set.prune(|held| held.is_alive());
        set.uninhibit(&surface.downgrade());
        self.publish_idle_inhibition();
    }
}

delegate_idle_inhibit!(State);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_needs_input_serial_and_freshness() {
        assert!(activation_allowed(true, Duration::ZERO));
        assert!(activation_allowed(true, ACTIVATION_TOKEN_MAX_AGE));
        assert!(!activation_allowed(false, Duration::ZERO));
        assert!(!activation_allowed(
            true,
            ACTIVATION_TOKEN_MAX_AGE + Duration::from_millis(1)
        ));
    }

    #[test]
    fn idle_inhibit_counts_surfaces_not_calls() {
        let mut set = InhibitSet::<u32>::default();
        assert!(!set.is_inhibited(|_| true));
        set.inhibit(1);
        set.inhibit(1);
        set.inhibit(2);
        set.uninhibit(&1);
        assert!(set.is_inhibited(|_| true), "surface 2 still inhibits");
        set.uninhibit(&2);
        assert!(!set.is_inhibited(|_| true));
        set.uninhibit(&9);
        assert!(!set.is_inhibited(|_| true), "unknown key is a no-op");
    }

    #[test]
    fn dropped_surface_stops_inhibiting() {
        let mut set = InhibitSet::<u32>::default();
        set.inhibit(1);
        set.inhibit(2);
        // Surface 1 died; only surface 2 is still alive.
        assert!(set.is_inhibited(|id| *id == 2));
        // Surface 2 died too: no inhibition remains, and the dead keys are gone for good.
        assert!(!set.is_inhibited(|_| false));
        assert!(!set.is_inhibited(|_| true), "pruned keys do not come back");
    }

    #[test]
    fn prune_on_inhibit_drops_dead_keys_before_growing() {
        let mut set = InhibitSet::<u32>::default();
        for id in 0..1000 {
            set.inhibit(id);
        }
        set.prune(|id| *id >= 999);
        set.inhibit(2000);
        assert!(set.is_inhibited(|id| *id == 999 || *id == 2000));
        set.prune(|_| false);
        assert!(!set.is_inhibited(|_| true));
    }

    #[test]
    fn issued_tokens_expire_after_retention() {
        assert!(token_retained(Duration::ZERO));
        assert!(token_retained(ACTIVATION_TOKEN_RETENTION));
        assert!(!token_retained(
            ACTIVATION_TOKEN_RETENTION + Duration::from_millis(1)
        ));
        assert!(ACTIVATION_TOKEN_RETENTION > ACTIVATION_TOKEN_MAX_AGE);
    }

    #[test]
    fn token_issue_is_capped() {
        assert!(admit_new_token(0));
        assert!(admit_new_token(MAX_PENDING_ACTIVATION_TOKENS - 1));
        assert!(!admit_new_token(MAX_PENDING_ACTIVATION_TOKENS));
    }
}
