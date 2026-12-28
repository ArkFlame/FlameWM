//! Client-compatibility protocols: primary selection, cursor shape, xdg-activation and idle inhibit.
//!
//! Each protocol's handler lives here so the shared `state.rs`/`handlers.rs` files only gain
//! registration lines. Globals that need no per-object state are created in `State::new`.

use std::collections::HashSet;
use std::hash::Hash;
use std::time::Duration;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource, Weak};
use smithay::wayland::alpha_modifier::AlphaModifierState;
use smithay::wayland::content_type::ContentTypeState;
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState};
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::selection::ext_data_control::{DataControlHandler, DataControlState};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::tablet_manager::{TabletManagerState, TabletSeatHandler};
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::wayland::xdg_foreign::XdgForeignState;
use smithay::{
    delegate_alpha_modifier, delegate_content_type, delegate_cursor_shape,
    delegate_ext_data_control, delegate_idle_inhibit, delegate_pointer_gestures,
    delegate_primary_selection, delegate_single_pixel_buffer, delegate_tablet_manager,
    delegate_xdg_activation,
};

use crate::session_lock::session_lock_held;
use crate::state::{ClientState, State};
use flamewm_wm_wayland::protocols::security_context::{
    ClientKind, SandboxInfo, data_control_visible, may_see_global,
};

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
    /// `xdg-foreign-unstable-v2` exporter and importer. Handler and delegation: `crate::xdg_foreign`.
    pub xdg_foreign: XdgForeignState,
    /// `ext-data-control-v1`, the clipboard-manager protocol. Shares the primary-selection state.
    pub data_control: DataControlState,
    /// Keyed by weak handles so an inhibitor never keeps its surface alive; dead ones are pruned.
    pub idle_inhibitors: InhibitSet<Weak<WlSurface>>,
    /// Text kept after its owner exits (see `clipboard`).
    pub clipboard: crate::clipboard::TextPersistence,
}

impl CompatState {
    /// Creates the globals. The managers that keep no per-object state here (cursor-shape,
    /// idle-inhibit, content-type, single-pixel-buffer, alpha-modifier, tablet) drop their return
    /// values; the global lives in the display.
    pub fn new(display: &smithay::reexports::wayland_server::DisplayHandle) -> Self {
        let _cursor_shape = CursorShapeManagerState::new::<State>(display);
        let _idle_inhibit = IdleInhibitManagerState::new::<State>(display);
        let _content_type = ContentTypeState::new::<State>(display);
        let _single_pixel = SinglePixelBufferState::new::<State>(display);
        // Surface alpha is applied by smithay's `WaylandSurfaceRenderElement`, which the render
        // path uses for toplevel trees, so advertising the modifier is honest.
        let _alpha_modifier = AlphaModifierState::new::<State>(display);
        let _tablet = TabletManagerState::new::<State>(display);
        // Pointer gestures reach clients only through this global; the input path feeds it.
        let _pointer_gestures = PointerGesturesState::new::<State>(display);
        let primary_selection = PrimarySelectionState::new::<State>(display);
        // Sandboxed clients never see data control, and nobody does while the session is locked. The
        // filter reads the live lock flag, so a bind refused during the lock stays refused.
        let data_control = DataControlState::new::<State, _>(
            display,
            Some(&primary_selection),
            |client: &Client| data_control_visible(&client_kind(client), session_lock_held()),
        );
        Self {
            primary_selection,
            xdg_activation: XdgActivationState::new::<State>(display),
            xdg_foreign: XdgForeignState::new::<State>(display),
            data_control,
            idle_inhibitors: InhibitSet::default(),
            clipboard: crate::clipboard::TextPersistence::default(),
        }
    }
}

/// How a client arrived. Our own clients carry `ClientState`; `XWayland`, which the compositor spawns
/// itself, carries `XWaylandClientData` and is unsandboxed. Any other client without either is
/// treated as sandboxed: the fail-closed default for a filter that gates privileged globals.
pub(crate) fn client_kind(client: &Client) -> ClientKind {
    if let Some(data) = client.get_data::<ClientState>() {
        return data.kind.clone();
    }
    if client
        .get_data::<smithay::xwayland::XWaylandClientData>()
        .is_some()
    {
        return ClientKind::Unsandboxed;
    }
    ClientKind::Sandboxed(SandboxInfo::default())
}

pub(crate) fn global_visible(client: &Client, interface: &str) -> bool {
    may_see_global(&client_kind(client), interface)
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
        // Single use, whether or not this request is honored: the token is spent on first presentation.
        self.compat.xdg_activation.remove_token(&token);
        if !activation_allowed(token_data.serial.is_some(), age) {
            // A refused request asks for attention instead of focus. A window that already holds
            // focus has nothing to ask for.
            if let Some(id) = self.window_for_surface(&surface)
                && self.focused != Some(id)
            {
                self.model.set_urgent(id, true);
            }
            return;
        }
        if let Some(id) = self.window_for_surface(&surface) {
            // An activation request brings the window on screen, as `Command::Activate` does; a
            // minimised or other-workspace window would otherwise take keys while staying hidden.
            self.model.reveal(id);
            self.set_focus(Some(id));
            // The hand-off this serves is a launch that completed: its child exits 0 without a new
            // window, so the launch watch must hear that the request was honoured.
            flamewm_applications::launch_watch::note_honoured_activation();
        }
    }
}

delegate_xdg_activation!(State);

impl DataControlHandler for State {
    fn data_control_state(&self) -> &DataControlState {
        &self.compat.data_control
    }
}

delegate_ext_data_control!(State);
delegate_content_type!(State);
delegate_single_pixel_buffer!(State);
delegate_alpha_modifier!(State);
delegate_tablet_manager!(State);
delegate_pointer_gestures!(State);

impl State {
    /// Whether an idle inhibition holds: a live surface inhibitor, or a session-bus inhibition
    /// (`flamewm-inhibit`). Prunes dead surfaces as it reads them.
    fn any_idle_inhibition(&mut self) -> bool {
        let surfaces = self.compat.idle_inhibitors.is_inhibited(Weak::is_alive);
        surfaces || flamewm_inhibit::is_inhibited()
    }

    /// Publishes the inhibitor set to the power registry and to ext-idle-notify, so both idle
    /// timers see it. smithay ignores repeated identical values, so every publish may call it.
    pub(crate) fn publish_idle_inhibition(&mut self) {
        let any = self.any_idle_inhibition();
        let was = self.output_power.idle_inhibited();
        self.output_power.set_idle_inhibited(any);
        crate::idle_notify::set_inhibited(self, any);
        crate::idle_notify::on_inhibit_changed(self, was, any);
    }
}

impl State {
    /// Prunes inhibitors whose surface died and returns whether a live one remains. Unlike
    /// `publish_idle_inhibition` it never touches the idle timer, so the idle-off timer can call it
    /// from its own callback: a client killed mid-inhibit must not leave a stale level that makes
    /// the timer drop and never blank the outputs.
    pub(crate) fn sync_idle_inhibition_liveness(&mut self) -> bool {
        let any = self.any_idle_inhibition();
        if any != self.output_power.idle_inhibited() {
            self.output_power.set_idle_inhibited(any);
            crate::idle_notify::set_inhibited(self, any);
        }
        any
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        let set = &mut self.compat.idle_inhibitors;
        set.prune(Weak::is_alive);
        set.inhibit(surface.downgrade());
        self.publish_idle_inhibition();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        let set = &mut self.compat.idle_inhibitors;
        set.prune(Weak::is_alive);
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
