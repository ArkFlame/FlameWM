//! The property reads a newly managed window needs, pipelined: every request is sent before the
//! first reply is awaited, so the whole set costs one round trip (plus further pages of a property
//! longer than one page).

use super::client_state::{finish_hints, finish_net_wm_icon, native_frame_icon, wm_name_bytes};
use super::events::{finish_net_wm_state, typed_cardinal_first};
use super::window_state::finish_decoration_hints;
use super::*;
use x11rb::protocol::xproto::QueryPointerReply;

/// Everything `manage` reads from a client before it builds the frame. Each field keeps the error
/// behaviour of its single reader; the two `Result`s are left for `manage` to propagate.
pub(super) struct LaunchReads {
    pub(super) title: String,
    pub(super) wm_instance: String,
    pub(super) wm_class: String,
    pub(super) icon: Option<chrome::IconImage>,
    pub(super) icon_fallback: Option<String>,
    pub(super) transient_for: Result<Option<Window>, ReplyError>,
    /// `None` when the per-client cache already holds `_NET_WM_STATE`.
    pub(super) net_wm_state: Option<Result<Vec<Atom>, ReplyError>>,
    pub(super) user_time: Option<u32>,
    pub(super) startup_time: Option<u32>,
    pub(super) saved_desktop: Option<u32>,
    pub(super) hints: ClientSizeHints,
    pub(super) motif: Option<Vec<u32>>,
    pub(super) gtk: Option<Vec<u32>>,
    pub(super) pointer: Option<QueryPointerReply>,
}

impl<C: Connection> Wm<'_, C> {
    /// Every reply is consumed here, including on a vanished window: a dropped cookie would
    /// deliver its X error to the event loop instead.
    pub(super) fn read_launch_properties(
        &self,
        window: Window,
        adopt: bool,
        kind: WindowKind,
    ) -> LaunchReads {
        let net_wm_name = self.request_net_wm_name(window);
        let wm_name = self.request_wm_name(window);
        let wm_class = self.request_wm_class(window);
        let icon = self.request_net_wm_icon(window);
        let transient_for = self.request_transient_for(window);
        let net_wm_state = (!self.net_wm_state_cache.borrow().contains_key(&window))
            .then(|| self.request_net_wm_state(window));
        // Focus-on-map hints: `_NET_WM_USER_TIME` veto and the startup-notification launch time.
        // Each keeps the semantics of its helper (`read_first_cardinal`, `read_startup_id`): a
        // failed request reads as absent, and a startup id must be format 8 and UTF-8.
        let user_time = self.conn.get_property(
            false,
            window,
            self.atoms.net_wm_user_time,
            AtomEnum::ANY,
            0,
            1,
        );
        let startup_id = self.conn.get_property(
            false,
            window,
            self.atoms.net_startup_id,
            AtomEnum::ANY,
            0,
            256,
        );
        // Adoption only: the desktop the previous instance published. It is requested here, before
        // `set_client_workspace` overwrites `_NET_WM_DESKTOP` with this session's desktop.
        let desktop = adopt.then(|| {
            self.conn.get_property(
                false,
                window,
                self.atoms.net_wm_desktop,
                AtomEnum::CARDINAL,
                0,
                1,
            )
        });
        let hints = self.request_hints(window);
        let decoration = self.request_decoration_hints(window);
        // Only a new normal or utility window can be placed near the pointer; `manage` applies
        // the rest of the policy once the hints are known.
        let pointer = (!adopt && matches!(kind, WindowKind::Normal | WindowKind::Utility))
            .then(|| self.conn.query_pointer(self.screen().root));

        let wm_name = wm_name_bytes(wm_name);
        let title = self
            .finish_title(window, net_wm_name, || wm_name)
            .unwrap_or_else(|_| "Application".to_owned());
        let (wm_instance, wm_class) = self.finish_wm_identity(window, wm_class);
        let (icon, icon_fallback) = native_frame_icon(finish_net_wm_icon(icon));
        let transient_for = self.finish_transient_for(transient_for);
        let net_wm_state = net_wm_state.map(finish_net_wm_state);
        let user_time = user_time
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().and_then(|mut values| values.next()));
        let startup_time = startup_id
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .filter(|reply| reply.format == 8)
            .and_then(|reply| String::from_utf8(reply.value).ok())
            .and_then(|id| focus_guard::startup_id_time(&id));
        let saved_desktop = desktop
            .and_then(Result::ok)
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| typed_cardinal_first(&reply));
        let hints = finish_hints(hints);
        let (motif, gtk) = finish_decoration_hints(decoration);
        let pointer = pointer
            .and_then(Result::ok)
            .and_then(|cookie| cookie.reply().ok());
        LaunchReads {
            title,
            wm_instance,
            wm_class,
            icon,
            icon_fallback,
            transient_for,
            net_wm_state,
            user_time,
            startup_time,
            saved_desktop,
            hints,
            motif,
            gtk,
            pointer,
        }
    }
}
