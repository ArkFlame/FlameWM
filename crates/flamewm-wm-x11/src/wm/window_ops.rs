use super::close_policy::{CloseDecision, decide_close};
use super::*;
use crate::client::FrameMap;

/// Why the frame's server-side mapped state changes. Every write to
/// `ManagedClient::frame_map` in the WM modules goes through
/// [`set_frame_mapped`], which keeps the expected-unmap count paired with the
/// request that produced the notify.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameMapReason {
    /// A `MapWindow` request succeeded.
    MapRequested,
    /// An `UnmapWindow` request succeeded: exactly one `UnmapNotify` follows.
    UnmapRequested,
    /// The expected `UnmapNotify` arrived; its count was consumed by the caller.
    ExpectedUnmap,
    /// An `UnmapNotify` arrived with no expected count: the server withdrew the frame.
    ExternalUnmap,
    /// The frame is already unmapped and no request or notify is involved.
    KnownUnmapped,
}

/// Single authority for `ManagedClient::frame_map`.
///
/// `UnmapRequested` adds the one `UnmapNotify` the WM must expect; it is the
/// only place a count is added, so a stale count cannot outlive a request.
/// `MapRequested` is idempotent because a repeat `MapRequest` for an
/// already-mapped frame still issues `MapWindow`.
pub(super) fn set_frame_mapped(state: &mut ManagedClient, mapped: bool, reason: FrameMapReason) {
    if mapped {
        debug_assert_eq!(
            reason,
            FrameMapReason::MapRequested,
            "only a successful map request can mark a frame mapped"
        );
        state.frame_map = FrameMap::Mapped;
        return;
    }
    match reason {
        FrameMapReason::UnmapRequested => {
            debug_assert!(
                state.frame_map.is_mapped(),
                "unmapping an already-unmapped frame would strand an ignore_unmap count"
            );
            state.ignore_unmap = state.ignore_unmap.saturating_add(1);
        }
        FrameMapReason::ExpectedUnmap
        | FrameMapReason::ExternalUnmap
        | FrameMapReason::KnownUnmapped => {}
        FrameMapReason::MapRequested => {
            debug_assert!(mapped, "a map request cannot clear the frame map");
        }
    }
    state.frame_map = FrameMap::Unmapped;
}

/// EWMH `_NET_ACTIVE_WINDOW` source indication for a normal application request.
/// `focus_guard::SOURCE_PAGER` (2) is a pager/taskbar request; 0 means no information.
const SOURCE_APPLICATION: u32 = 1;

/// How an accepted `_NET_ACTIVE_WINDOW` request treats the target desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivationPlan {
    /// Focus and raise, switching to the target's desktop when it is elsewhere.
    Activate,
    /// Focus and raise; the target is already on the current desktop.
    ActivateHere,
    /// Leave the user's desktop alone and flag demands-attention instead.
    Attention,
}

/// EWMH activation policy from the source indication.
///
/// A pager (2) is a direct user action, so it always switches desktops and focuses.
/// Source 0 carries no information and comes from legacy tools that predate the
/// indication; like xfwm4 (`netwm.c`, "pager or an older client"), it keeps the
/// pager behavior. A normal application (1) must not pull the user to another
/// desktop: it activates only when the target is already current and otherwise
/// asks for attention.
fn activation_plan(source: u32, on_current_desktop: bool) -> ActivationPlan {
    if source == SOURCE_APPLICATION && !on_current_desktop {
        ActivationPlan::Attention
    } else if on_current_desktop {
        ActivationPlan::ActivateHere
    } else {
        ActivationPlan::Activate
    }
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn focus(&mut self, client: Window) -> Result<(), ReplyError> {
        self.focus_with_stacking(client, true)
    }

    /// Focus-follows-mouse entry: takes input focus but never restacks, so hovering a window
    /// cannot raise it above the window the user is working in.
    pub(super) fn focus_hover(&mut self, client: Window) -> Result<(), ReplyError> {
        self.focus_with_stacking(client, false)
    }

    /// Re-sends X input focus to the already-active client without restacking. A
    /// no-op for clients that are hidden on the current workspace. Honors ICCCM
    /// 4.1.7: a no-input `WM_TAKE_FOCUS` client gets the protocol message instead
    /// of a forced `SetInputFocus`.
    pub(super) fn reassert_input_focus(&mut self, client: Window) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        if !state.visible_on(self.current_workspace) {
            return Ok(());
        }
        let delivery = self.focus_delivery_for(client)?;
        self.deliver_focus_request(client, delivery)
    }

    /// ICCCM 4.1.7 focus delivery for `client`, from the cached `WM_PROTOCOLS`
    /// and `WM_HINTS` input flag. Shared by activation and press reassertion so
    /// both obey the same protocol policy.
    fn focus_delivery_for(&self, client: Window) -> Result<take_focus::FocusDelivery, ReplyError> {
        let has_take_focus = self.supports_protocol(client, self.atoms.wm_take_focus)?;
        // The input flag matters without WM_TAKE_FOCUS too: Input=False is the No Input model.
        Ok(take_focus::focus_delivery(
            self.read_input_hint(client),
            has_take_focus,
        ))
    }

    /// Sends the two independent ICCCM 4.1.7 steps a delivery asks for. A client
    /// with Input=True and `WM_TAKE_FOCUS` gets both `SetInputFocus` and the message.
    fn deliver_focus_request(
        &self,
        client: Window,
        delivery: take_focus::FocusDelivery,
    ) -> Result<(), ReplyError> {
        if delivery.set_input_focus {
            self.conn
                .set_input_focus(FOCUS_REVERT_TO, client, CURRENT_TIME)?;
        }
        if delivery.send_take_focus {
            self.send_protocol(client, self.atoms.wm_take_focus)?;
        }
        Ok(())
    }

    pub(super) fn focus_with_stacking(
        &mut self,
        client: Window,
        raise: bool,
    ) -> Result<(), ReplyError> {
        // Taking focus answers any attention request. Checked before `state` is borrowed.
        if self
            .clients
            .get(&client)
            .is_some_and(|state| state.visible_on(self.current_workspace))
        {
            self.update_demands_attention(client, |_| false)?;
        }
        // EWMH activation of a window on another desktop must show that desktop
        // first. The caller already applied the `_NET_ACTIVE_WINDOW` source
        // indication policy (`focus_guard::active_request_may_focus`), so this
        // only follows an activation the WM accepted. Hover focus never
        // switches, and a sticky window is already visible everywhere.
        // `switch_workspace_focusing` is the single authority for visibility, active
        // window and publish. It gives input to `client` directly, so the target
        // desktop's remembered window never takes focus first.
        let switch_to = raise
            .then(|| {
                self.clients.get(&client).and_then(|state| {
                    (!state.sticky && !state.minimized && state.workspace != self.current_workspace)
                        .then_some(state.workspace)
                })
            })
            .flatten();
        if let Some(workspace) = switch_to {
            // The switch runs this same raising path for `client` with the desktop already
            // current, so nothing below is left to do.
            return self.switch_workspace_focusing(workspace, Some(client));
        }
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        if !state.visible_on(self.current_workspace) {
            return Ok(());
        }
        // Focus-follows-mouse re-enters the already-active client whenever the pointer crosses
        // between the frame's own input children (title bar, grips, controls). The full path
        // below would rebuild the window snapshot and republish an active state that cannot have
        // changed. A crossing can still need the reveal strips lifted and ICCCM input-focus /
        // WM_TAKE_FOCUS delivery, so only that part runs again.
        if !raise && self.active == Some(client) {
            let delivery = self.focus_delivery_for(client)?;
            self.deliver_focus_request(client, delivery)?;
            self.raise_reveal_strips_for(Some(client))?;
            return Ok(());
        }
        let delivery = self.focus_delivery_for(client)?;
        if delivery.set_input_focus {
            self.conn
                .set_input_focus(FOCUS_REVERT_TO, client, CURRENT_TIME)?;
        }
        // One root tree read after the raise serves both the layer check and the EWMH
        // stacking list. Two QueryTree replies per focus were pure round-trip waste.
        let do_raise =
            raise && (state.kind != WindowKind::Utility || state.transient_for.is_some());
        let tree = if do_raise {
            self.conn.configure_window(
                state.frame,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
            // Transients stay above their owner. Group order (direct transients first) leaves each
            // one on top of the chain it belongs to. Docks are lifted back above them below.
            for transient in self.transient_group_of(client) {
                let frame = self
                    .clients
                    .get(&transient)
                    .filter(|member| member.visible_on(self.current_workspace))
                    .map(|member| member.frame);
                if let Some(frame) = frame {
                    self.conn.configure_window(
                        frame,
                        &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                    )?;
                }
            }
            self.raise_docks_above_normal(client, state.frame)?;
            Some(self.query_root_tree()?)
        } else {
            None
        };
        let mut restacked = false;
        if let Some(tree) = tree.as_ref() {
            // Enforcing the layers also re-lifts an open switcher card (`lift_switcher_cards`).
            restacked = self.enforce_stack_layers_from_tree(tree)?;
        } else {
            // focus_hover never restacks: only reveal strips are raised, as before.
            self.raise_reveal_strips_for(Some(client))?;
        }
        if delivery.send_take_focus {
            self.send_protocol(client, self.atoms.wm_take_focus)?;
        }
        let previous_active = self.active;
        let was_active = previous_active == Some(client);
        self.active = Some(client);
        // The frames of the window losing and the window gaining focus switch between the active
        // and inactive look (`ChromeState.active`); nothing else repaints them on a focus change.
        // Queued for the batch boundary, where title/icon notifies already paint once per client.
        if !was_active {
            // A previous active that is minimized or on another desktop has no visible frame.
            if let Some(left) = previous_active.filter(|left| {
                self.clients
                    .get(left)
                    .is_some_and(|state| state.visible_on(self.current_workspace))
            }) {
                self.defer_chrome_paint(left);
            }
            self.defer_chrome_paint(client);
        }
        self.mru.touch(client);
        self.mark_windows();
        self.publish_active()?;
        match tree.as_ref() {
            Some(tree) => self.publish_client_list_from_tree(
                super::stack_layer::tree_reusable(!restacked).then_some(tree),
            )?,
            // Focus-hover on the already-active client changes neither stacking nor membership,
            // so the root QueryTree behind the client list is skipped. Input focus was already
            // delivered per the take-focus policy above; SetInputFocus is not re-sent here.
            None if was_active => {}
            // A non-raising focus changes neither client-list membership nor stacking, so defer
            // to the event-batch boundary: a hover storm collapses to one root QueryTree instead
            // of one per Enter event. `drain_pumped_events` flushes it, never stale beyond a batch.
            None => self.request_client_list_publish(),
        }
        Ok(())
    }

    /// EWMH `_NET_ACTIVE_WINDOW` activation, applying the source-indication policy.
    /// Restores a minimized target, and for an application request on another desktop
    /// flags `_NET_WM_STATE_DEMANDS_ATTENTION` instead of switching the user away.
    pub(super) fn focus_activation(
        &mut self,
        client: Window,
        source: u32,
    ) -> Result<(), ReplyError> {
        let Some((minimized, on_current)) = self.clients.get(&client).map(|state| {
            (
                state.minimized,
                state.sticky || state.workspace == self.current_workspace,
            )
        }) else {
            return Ok(());
        };
        match activation_plan(source, on_current) {
            ActivationPlan::Attention => self.update_demands_attention(client, |_| true),
            ActivationPlan::Activate | ActivationPlan::ActivateHere => {
                // A honoured activation is how a single-instance hand-off ends: the running copy's
                // window is raised and the launch that forwarded to it is satisfied.
                flamewm_applications::launch_watch::note_honoured_activation();
                if minimized {
                    self.restore_minimized(client)
                } else {
                    self.focus(client)
                }
            }
        }
    }

    /// Sends a `WM_PROTOCOLS` message. ICCCM 4.1.7 and 4.2.8.1 want the server time of the event
    /// that caused it, so the newest one seen is used; `CurrentTime` only before any event arrived.
    pub(super) fn send_protocol(&self, client: Window, protocol: Atom) -> Result<(), ReplyError> {
        let time = self.focus_guard.last_server_time().unwrap_or(CURRENT_TIME);
        let event = ClientMessageEvent::new(
            32,
            client,
            self.atoms.wm_protocols,
            [protocol, time, 0, 0, 0],
        );
        self.conn
            .send_event(false, client, EventMask::NO_EVENT, event)?;
        Ok(())
    }

    pub(super) fn supports_protocol(
        &self,
        client: Window,
        protocol: Atom,
    ) -> Result<bool, ReplyError> {
        Ok(self.read_protocols(client)?.contains(&protocol))
    }

    /// `WM_PROTOCOLS` in one round trip on first use, then from the per-client cache until
    /// the client changes the property (`PropertyNotify` invalidates). Focus and close both
    /// read it; without the cache every click-to-focus paid a synchronous `GetProperty`.
    fn read_protocols(&self, client: Window) -> Result<Vec<Atom>, ReplyError> {
        if let Some(state) = self.clients.get(&client)
            && let Some(cached) = state.protocols.borrow().as_ref()
        {
            return Ok(cached.clone());
        }
        let reply = self
            .conn
            .get_property(
                false,
                client,
                self.atoms.wm_protocols,
                AtomEnum::ATOM,
                0,
                32,
            )?
            .reply()?;
        let protocols = reply.value32().map_or_else(Vec::new, Iterator::collect);
        if let Some(state) = self.clients.get(&client) {
            *state.protocols.borrow_mut() = Some(protocols.clone());
        }
        Ok(protocols)
    }

    /// Client close request from the keyboard, frame button or `_NET_CLOSE_WINDOW`. A responsive
    /// client is asked to close, and its afterimage is captured first; the request is never delayed
    /// by the capture. An unresponsive client is force-quit only by a second close inside the
    /// confirmation window (see `close_policy`).
    pub(super) fn request_close(&mut self, client: Window) -> Result<(), ReplyError> {
        let now = std::time::Instant::now();
        let decision = decide_close(
            self.pings.is_unresponsive(client),
            self.pings.force_armed_at(client),
            now,
        );
        match decision {
            CloseDecision::ForceKill => {
                self.pings.forget(client);
                self.conn.kill_client(client)?;
                return Ok(());
            }
            CloseDecision::SendDelete => self.begin_close_overlay(client),
            // A window that is not answering has no afterimage to start. The request is repeated,
            // and a second press inside the window is the confirmation.
            CloseDecision::ArmForce => self.pings.arm_force(client, now),
        }
        // One WM_PROTOCOLS read serves both the close and the ping decision.
        let protocols = self.read_protocols(client)?;
        if decision == CloseDecision::SendDelete {
            self.close_with_protocols(client, &protocols)?;
        } else if protocols.contains(&self.atoms.wm_delete_window) {
            // Never kill from the arming press: only the confirmed second press may.
            self.send_protocol(client, self.atoms.wm_delete_window)?;
        }
        if protocols.contains(&self.atoms.wm_delete_window)
            && protocols.contains(&self.atoms.net_wm_ping)
        {
            self.send_ping(client)?;
        }
        Ok(())
    }

    /// Starts the close fade for `client` while its pixels still exist. Skipped without ARGB
    /// (an opaque backdrop would show black) or when the effect is disabled or cannot start.
    pub(super) fn begin_close_overlay(&mut self, client: Window) {
        let Some(renderer) = self.renderer.clone() else {
            return;
        };
        if !renderer.borrow().warp_argb_usable() {
            return;
        }
        if self
            .animator
            .start(client, Effect::Close, std::time::Instant::now())
            != Begin::Started
        {
            return;
        }
        if self.open_overlay(client, Effect::Close).is_err() {
            self.animator.cancel(client);
        }
    }

    pub(super) fn close(&self, client: Window) -> Result<(), ReplyError> {
        let protocols = self.read_protocols(client)?;
        self.close_with_protocols(client, &protocols)
    }

    /// Close policy over an already-read `WM_PROTOCOLS` list.
    fn close_with_protocols(&self, client: Window, protocols: &[Atom]) -> Result<(), ReplyError> {
        if protocols.contains(&self.atoms.wm_delete_window) {
            self.send_protocol(client, self.atoms.wm_delete_window)?;
        } else {
            self.conn.kill_client(client)?;
        }
        Ok(())
    }

    /// Ends a live pointer move or resize on `client` through the reducer (ungrab, snap preview,
    /// outline), as `unmanage` does, before the window leaves the screen.
    pub(super) fn abort_interaction(&mut self, client: Window) -> Result<(), ReplyError> {
        if let Some(controller) = self.controller_for(client)
            && !controller.session.is_idle()
        {
            let (next, commit) = interaction::step(&controller, FrameEvent::Cancel);
            self.store_then_execute(client, &next, &commit)?;
        }
        Ok(())
    }

    pub(super) fn minimize(&mut self, client: Window) -> Result<(), ReplyError> {
        // With the running-window area hidden there is no taskbar entry to restore from,
        // so a minimized window would be unreachable. Keep it on screen instead.
        if !crate::live_settings::taskbar_activities() {
            return Ok(());
        }
        // Transients minimize with their owner. They go first and the owner goes last, so the
        // owner's focus fallback is the one that lands outside the group.
        for transient in self.transient_group_of(client).into_iter().rev() {
            self.minimize_one(transient)?;
        }
        self.minimize_one(client)
    }

    fn minimize_one(&mut self, client: Window) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        if state.minimized && self.animator.running(client).is_none() {
            return Ok(());
        }
        // A client on another desktop has no visible minimize: skip the overlay, as restore does,
        // so a hidden frame is never animated over the current desktop.
        let on_current = state.sticky || state.workspace == self.current_workspace;
        self.abort_interaction(client)?;
        if on_current && self.begin_transition(client, Effect::Minimize)? {
            return Ok(());
        }
        self.commit_minimize(client)
    }

    /// Applies the minimize end state. A frame still mapped here gets exactly one counted unmap.
    pub(super) fn commit_minimize(&mut self, client: Window) -> Result<(), ReplyError> {
        let unmapped_here = {
            let Some(state) = self.clients.get_mut(&client) else {
                return Ok(());
            };
            if state.minimized {
                return Ok(());
            }
            let unmapped_here = state.frame_map.is_mapped();
            if unmapped_here {
                self.conn.unmap_window(state.frame)?;
                set_frame_mapped(state, false, FrameMapReason::UnmapRequested);
            }
            state.minimized = true;
            unmapped_here
        };
        // `minimized` is the last successfully published state: publish reads it to emit
        // `_NET_WM_STATE_HIDDEN`, but any failure below rolls it back (and restores the
        // active window) so the early return in `minimize` cannot strand the client
        // unmapped yet unpublished. A retry skips the unmap via `frame_map`.
        self.mark_windows();
        let was_active = self.active == Some(client);
        let published = self
            .set_wm_state(client, WM_STATE_ICONIC)
            .and_then(|()| self.publish_window_state(client))
            .and_then(|()| {
                if was_active {
                    self.active = None;
                    self.publish_active()
                } else {
                    Ok(())
                }
            });
        if let Err(error) = published {
            // Rolling back `minimized` must also re-map a frame this call unmapped, or the
            // client would be visible-state-less with `minimized == false`. If the re-map
            // fails, keep `minimized` set so the state still matches the unmapped frame.
            let mut restored = true;
            let frame = self.clients.get(&client).map(|state| state.frame);
            if let Some(frame) = frame.filter(|_| unmapped_here) {
                restored = self.conn.map_window(frame).is_ok();
                if restored && let Some(state) = self.clients.get_mut(&client) {
                    set_frame_mapped(state, true, FrameMapReason::MapRequested);
                }
            }
            if restored && let Some(state) = self.clients.get_mut(&client) {
                state.minimized = false;
            }
            if was_active {
                self.active = Some(client);
            }
            return Err(error);
        }
        // The minimized window held focus: hand input to the same most-recently-used successor
        // `unmanage` picks, so minimizing never strands focus on the root until the next click.
        if was_active && let Some(next) = self.next_focus_candidate(client) {
            self.focus(next)?;
        }
        Ok(())
    }

    pub(super) fn restore_minimized(&mut self, client: Window) -> Result<(), ReplyError> {
        self.restore_group(client, true)
    }

    /// ICCCM 4.1.4 `WM_CHANGE_STATE(Normal)`: deiconify without switching the user's
    /// desktop. A hidden target is restored on its own desktop and keeps the current
    /// focus; a visible one still takes focus because that cannot switch desktops.
    pub(super) fn restore_minimized_in_place(&mut self, client: Window) -> Result<(), ReplyError> {
        self.restore_group(client, false)
    }

    /// Restores `client` with its transients. Only the owner may switch the desktop: its
    /// transients restore in place. The owner restores last, so it keeps the focus.
    fn restore_group(&mut self, client: Window, allow_switch: bool) -> Result<(), ReplyError> {
        for transient in self.transient_group_of(client).into_iter().rev() {
            self.restore_minimized_with(transient, false)?;
        }
        self.restore_minimized_with(client, allow_switch)
    }

    fn restore_minimized_with(
        &mut self,
        client: Window,
        allow_switch: bool,
    ) -> Result<(), ReplyError> {
        trace_restore("restore.trace.wm.restore_minimized", || {
            format!(
                "window={client} known={} minimized={:?} animator_running={:?}",
                self.clients.contains_key(&client),
                self.clients.get(&client).map(|state| state.minimized),
                self.animator.running(client)
            )
        });
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        if !state.minimized && self.animator.running(client).is_none() {
            return Ok(());
        }
        // A client on another workspace has no visible restore: skip the overlay and only
        // clear its state, so no Restore overlay is created and left to linger.
        if !(state.sticky || state.workspace == self.current_workspace) {
            return self.commit_restore_with(client, allow_switch);
        }
        let owned_by_flight = self.begin_transition(client, Effect::Restore)?;
        trace_restore("restore.trace.wm.begin_transition", || {
            format!("window={client} owned_by_flight={owned_by_flight}")
        });
        if owned_by_flight {
            return Ok(());
        }
        self.commit_restore_with(client, allow_switch)
    }

    pub(super) fn commit_restore(&mut self, client: Window) -> Result<(), ReplyError> {
        self.commit_restore_with(client, true)
    }

    fn commit_restore_with(
        &mut self,
        client: Window,
        allow_switch: bool,
    ) -> Result<(), ReplyError> {
        trace_restore("restore.trace.wm.commit_restore", || {
            format!("window={client}")
        });
        // A restore overlay consumes its capture when an animation runs. When restore
        // bypasses the overlay (animations disabled, or the transition was skipped), the
        // cached capture is dead once the frame maps again, so release it here as well.
        self.minimized_captures.remove(client);
        let (frame, visible) = {
            let Some(state) = self.clients.get_mut(&client) else {
                return Ok(());
            };
            // A restored client on another workspace stays unmapped until a switch shows it.
            // `visible_on` is not used here: it requires `!minimized`, which is only
            // cleared after the map below succeeds.
            let visible = state.sticky || state.workspace == self.current_workspace;
            (state.frame, visible)
        };
        // Mapping the frame produces no UnmapNotify, so no ignore count is added here.
        // Record `frame_map` only after the server request succeeds, so a
        // failed map leaves the flag matching the still-unmapped frame.
        // The invisible path issues no unmap: the frame is already unmapped
        // while minimized, so there is no notify to ignore and no count to add.
        // Clear `minimized` only after the map succeeds, and roll it back on any
        // later publish failure: it is the last published state, and the early
        // return in `restore_minimized` must not strand a mapped window whose
        // `_NET_WM_STATE`/`WM_STATE` still advertise Iconic/Hidden.
        // `reconcile_work_area` skips minimized clients, so a restore after an output or strut
        // change would map at its stale saved frame. Rehome a non-tiled restore to the current
        // outputs before the map, with the same helper and arguments the publish path uses.
        let rehome = self.clients.get(&client).and_then(|state| {
            (!state.is_maximized() && !state.is_fullscreen())
                .then_some((state.placement.mode, state.outer))
        });
        if let Some((mode, outer)) = rehome {
            let next = rehome_outer(
                mode,
                outer,
                &self.output_work_areas,
                self.work_area(),
                crate::live_settings::window_margin(),
            );
            if next != outer {
                if let Some(state) = self.clients.get_mut(&client) {
                    state.set_outer(next);
                }
                self.apply_frame_geometry(client)?;
            }
        }
        if visible {
            self.conn.map_window(frame)?;
            if let Some(state) = self.clients.get_mut(&client) {
                set_frame_mapped(state, true, FrameMapReason::MapRequested);
            }
        } else if let Some(state) = self.clients.get_mut(&client) {
            set_frame_mapped(state, false, FrameMapReason::KnownUnmapped);
        }
        if let Some(state) = self.clients.get_mut(&client) {
            state.minimized = false;
        }
        self.mark_windows();
        // Kept immediate rather than batched (C03d): the publish is event-terminal, but this
        // chain rolls `minimized` back on any publish failure, so the client-list publish must
        // stay inside it. A boundary flush would report the error after `minimized` was already
        // committed. Restore is not a per-event hot path, so one root QueryTree here is cheaper
        // than losing that rollback.
        let published = self
            .set_wm_state(client, WM_STATE_NORMAL)
            .and_then(|()| self.publish_window_state(client))
            .and_then(|()| {
                // A visible restore cannot switch desktops; a hidden one may, unless the
                // caller (WM_CHANGE_STATE Normal) asked to leave the desktop alone.
                if allow_switch || visible {
                    self.focus(client)
                } else {
                    Ok(())
                }
            })
            .and_then(|()| {
                // Logged, not propagated: a stacking miss must not roll back a completed restore.
                if let Err(error) = self.conn.configure_window(
                    frame,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                ) {
                    eprintln!("flamewm: restore stacking configure failed for {client}: {error}");
                }
                self.raise_docks_above_normal(client, frame)
            })
            .and_then(|()| self.publish_client_list());
        if let Err(error) = published {
            if let Some(state) = self.clients.get_mut(&client) {
                state.minimized = true;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Lands a running maximize/unmaximize flight so the committed state is current. The state is
    /// not committed until a flight ends, so any read before this repeats the in-flight effect.
    pub(super) fn land_maximize_flight(&mut self, client: Window) -> Result<(), ReplyError> {
        if matches!(
            self.animator.running(client),
            Some(Effect::Maximize | Effect::Unmaximize)
        ) && let Some(landed) = self.animator.cancel(client)
        {
            self.finish_transition(client, landed)?;
        }
        Ok(())
    }

    /// Lands a running minimize/restore flight so the committed minimized state is current.
    pub(super) fn land_restore_flight(&mut self, client: Window) -> Result<(), ReplyError> {
        if matches!(
            self.animator.running(client),
            Some(Effect::Minimize | Effect::Restore)
        ) && let Some(landed) = self.animator.cancel(client)
        {
            self.finish_transition(client, landed)?;
        }
        Ok(())
    }

    /// Lands every running restore flight in one pass. Leaving show-desktop starts a restore
    /// flight per window; committing a switcher selection needs the chosen window focused last,
    /// not whichever asynchronous flight happens to finish last.
    pub(super) fn land_restore_flights(&mut self) -> Result<(), ReplyError> {
        let restoring: Vec<Window> = self
            .clients
            .keys()
            .copied()
            .filter(|&client| self.animator.running(client) == Some(Effect::Restore))
            .collect();
        for client in restoring {
            if let Some(Effect::Restore) = self.animator.cancel(client) {
                self.finish_transition(client, Effect::Restore)?;
            }
        }
        Ok(())
    }

    pub(super) fn toggle_maximize(&mut self, client: Window) -> Result<(), ReplyError> {
        // A toggle during a running maximize/unmaximize flight must invert that flight's landing.
        self.land_maximize_flight(client)?;
        // A maximize request on a fullscreen client must not leave fullscreen (the reducer's
        // ToggleMax would switch Fullscreen->Maximized). Ignored; unmaximize stays allowed.
        if self
            .clients
            .get(&client)
            .is_some_and(|state| state.is_fullscreen() && !state.is_maximized())
        {
            return Ok(());
        }
        let effect = self.clients.get(&client).and_then(|state| {
            if state.is_maximized() {
                unmaximize_target(&state.placement).map(|_| Effect::Unmaximize)
            } else if !state.is_fullscreen() && state.is_floating() {
                Some(Effect::Maximize)
            } else {
                None
            }
        });
        if let Some(effect) = effect
            && self.begin_transition(client, effect)?
        {
            return Ok(());
        }
        self.commit_maximize(client)
    }

    pub(super) fn commit_maximize(&mut self, client: Window) -> Result<(), ReplyError> {
        self.reduce_and_execute(client, FrameEvent::ToggleMax)?;
        self.mark_windows();
        self.publish_window_state(client)?;
        Ok(())
    }

    /// Maps or unmaps every frame input child for the client's current decoration and fullscreen
    /// state, so a fullscreen client exposes no grip or control over the output corners.
    pub(super) fn sync_input_child_mapping(&self, client: Window) -> Result<(), ReplyError> {
        let (Some(state), Some(resources)) = (
            self.clients.get(&client),
            self.registry.lookup_by_client(client),
        ) else {
            return Ok(());
        };
        for xid in resources.children() {
            if input_child_mapped(
                state.decoration,
                resources.region_of(xid),
                crate::live_settings::titlebars(),
                state.is_fullscreen(),
                state.is_maximized(),
            ) {
                self.conn.map_window(xid)?;
            } else {
                self.conn.unmap_window(xid)?;
            }
        }
        Ok(())
    }

    pub(super) fn set_fullscreen(
        &mut self,
        client: Window,
        enable: bool,
    ) -> Result<(), ReplyError> {
        let fullscreen = self
            .clients
            .get(&client)
            .is_some_and(super::super::client::ManagedClient::is_fullscreen);
        if enable == fullscreen {
            return Ok(());
        }
        // ToggleFullscreen is a pure toggle; the early return above guarantees a single reduce.
        self.reduce_and_execute(client, FrameEvent::ToggleFullscreen)?;
        self.sync_input_child_mapping(client)?;
        self.restack_for_fullscreen(client, enable)?;
        self.mark_windows();
        self.publish_window_state(client)?;
        // The frame has its final fullscreen geometry now: decide its redirection (no-op when off).
        self.reconcile_frame_redirects();
        Ok(())
    }

    /// Stacking and desktop-mode hooks for a fullscreen transition. Shared by the keybind path
    /// and a Meta-drag that crosses fullscreen, so both leave the same stack behind.
    pub(super) fn restack_for_fullscreen(
        &mut self,
        client: Window,
        enable: bool,
    ) -> Result<(), ReplyError> {
        if !enable {
            self.note_client_gone_for_desktop_mode();
        }
        let Some(frame) = self.clients.get(&client).map(|state| state.frame) else {
            return Ok(());
        };
        if enable {
            // Fullscreen covers docks: raise the frame to the top of the stack. Game mode: the
            // reveal strips are not lifted above it, so no dock strip sits over the game and
            // the edge reveal waits for the exit path to restore the stack.
            self.conn.configure_window(
                frame,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
            if self.switcher.is_open() {
                // The frame just went to the top: lift an open switcher card above it.
                let tree = self.query_root_tree()?;
                self.raise_switcher_cards(&tree)?;
            }
        } else {
            // A client may leave fullscreen in the background. Only treat its
            // window as raised when it is actually active. Anchor docks to
            // the active frame so a background exit cannot lower them.
            let anchor = self
                .active
                .and_then(|active| self.clients.get(&active))
                .map_or(frame, |state| state.frame);
            self.raise_docks_for_placement(client, anchor, self.active)?;
        }
        Ok(())
    }

    /// Toggle fullscreen from a keybind (`Super+Shift+F`). Unlike `FullscreenEscape`, this is a
    /// reversible toggle and never kills the client.
    pub(super) fn toggle_fullscreen(&mut self, client: Window) -> Result<(), ReplyError> {
        let fullscreen = self
            .clients
            .get(&client)
            .is_some_and(super::super::client::ManagedClient::is_fullscreen);
        self.set_fullscreen(client, !fullscreen)
    }

    /// `Super+V`: floating becomes the work-area fill ("pseudo-tile"), anything else returns
    /// to the remembered floating rect. There is no tiling engine to toggle against.
    pub(super) fn toggle_float(&mut self, client: Window) -> Result<(), ReplyError> {
        match self.clients.get(&client).map(|state| state.placement.mode) {
            Some(PlacementMode::Floating) => self.toggle_maximize(client),
            Some(_) => self.return_to_floating(client),
            None => Ok(()),
        }
    }

    /// Leaves snap/maximize/fullscreen at the floating restore rect, without a pointer drag.
    pub(super) fn return_to_floating(&mut self, client: Window) -> Result<(), ReplyError> {
        let Some(saved) = self
            .clients
            .get(&client)
            .map(|s| s.placement.floating_restore)
        else {
            return Ok(());
        };
        let work = self.work_area_for_rect(saved.to_legacy());
        let restore = crate::frame::geometry::fit_restore_rect(
            saved,
            crate::frame::coords::RootRect::from_legacy(work),
        );
        let Some(state) = self.clients.get_mut(&client) else {
            return Ok(());
        };
        state.placement.mode = PlacementMode::Floating;
        state.placement.current = restore;
        state.placement.resume = None;
        state.set_outer(restore.to_legacy());
        self.apply_frame_geometry(client)?;
        self.layout_input_children(client)?;
        self.paint_chrome(client)?;
        self.mark_windows();
        self.publish_window_state(client)?;
        Ok(())
    }

    /// Focuses the nearest visible window in `direction` from the active window's centre.
    /// No candidate on that side is a no-op.
    pub(super) fn focus_direction(&mut self, direction: GridDirection) -> Result<(), ReplyError> {
        match self.directional_target(direction) {
            Some(target) => self.focus(target),
            None => Ok(()),
        }
    }

    fn directional_target(&self, direction: GridDirection) -> Option<Window> {
        let active = self.active?;
        let origin = self.clients.get(&active)?.outer;
        let origin_centre = rect_centre(origin);
        let mut best: Option<(i64, Window)> = None;
        for (&client, state) in &self.clients {
            if client == active
                || state.kind != WindowKind::Normal
                || !state.visible_on(self.current_workspace)
            {
                continue;
            }
            let score = directional_score(origin_centre, rect_centre(state.outer), direction);
            if let Some(score) = score
                && best.is_none_or(|(best_score, _)| score < best_score)
            {
                best = Some((score, client));
            }
        }
        best.map(|(_, client)| client)
    }

    /// Keyboard move of the active floating window (`Super+Shift+arrows`).
    pub(super) fn move_active(
        &mut self,
        direction: flamewm_api::workspace::GridDirection,
    ) -> Result<(), ReplyError> {
        use flamewm_api::workspace::GridDirection;
        const STEP: i32 = 40;
        let Some(client) = self.active else {
            return Ok(());
        };
        // Snapshot before borrowing the outputs: the planner is the same one the pointer drag
        // uses, so the keyboard step keeps the window on the outputs and its titlebar reachable.
        let Some((start, hints)) = self
            .clients
            .get(&client)
            .filter(|state| state.is_floating())
            .map(|state| {
                (
                    PlacementSnapshot {
                        mode: state.placement.mode,
                        rect: state.placement.current,
                    },
                    state.hints,
                )
            })
        else {
            return Ok(());
        };
        let (dx, dy) = match direction {
            GridDirection::Left => (-STEP, 0),
            GridDirection::Right => (STEP, 0),
            GridDirection::Up => (0, -STEP),
            GridDirection::Down => (0, STEP),
        };
        let outputs = self.output_root_rects();
        let req = GeometryRequest {
            reason: GeometryReason::InteractiveMove,
            start,
            pointer_delta: (dx, dy),
            edges: ResizeEdges::none(),
            work_area: to_root_rect(self.work_area_for_rect(start.rect.to_legacy())),
            outputs: &outputs,
            hints,
            frame_extents: self.extents_for(client),
        };
        let rect = from_root_rect(crate::frame::geometry::plan_move(&req).frame);
        let Some(state) = self.clients.get_mut(&client) else {
            return Ok(());
        };
        // A step the output clamp turns into no movement owes no configure, repaint or redraw.
        let unchanged = rect == state.outer;
        state.set_outer(rect);
        state.placement.current = RootRect::from_legacy(rect);
        state.placement.floating_restore = state.placement.current;
        if unchanged {
            return Ok(());
        }
        self.apply_frame_geometry(client)?;
        self.paint_chrome(client)?;
        self.mark_windows();
        Ok(())
    }

    /// Keyboard resize of the active floating window (`Super+equal` / `Super+minus`).
    pub(super) fn resize_active(&mut self, grow: bool) -> Result<(), ReplyError> {
        const STEP_W: i32 = 40;
        const STEP_H: i32 = 30;
        let Some(client) = self.active else {
            return Ok(());
        };
        let Some((start, hints)) = self
            .clients
            .get(&client)
            .filter(|state| state.is_floating())
            .map(|state| {
                (
                    PlacementSnapshot {
                        mode: state.placement.mode,
                        rect: state.placement.current,
                    },
                    state.hints,
                )
            })
        else {
            return Ok(());
        };
        // The keyboard step keeps its 160x96 floor; the delta it produces is then routed through
        // the pointer resize planner, which owns the quarter-visible rule, the work-area growth
        // cap and the client size hints.
        let width = if grow {
            start.rect.w.saturating_add(STEP_W)
        } else {
            start.rect.w.saturating_sub(STEP_W).max(160)
        };
        let height = if grow {
            start.rect.h.saturating_add(STEP_H)
        } else {
            start.rect.h.saturating_sub(STEP_H).max(96)
        };
        let (dx, dy) = (
            width.saturating_sub(start.rect.w),
            height.saturating_sub(start.rect.h),
        );
        let outputs = self.output_root_rects();
        let req = GeometryRequest {
            reason: GeometryReason::InteractiveResize,
            start,
            pointer_delta: (dx, dy),
            edges: ResizeEdges::bottom_right(),
            work_area: to_root_rect(self.work_area_for_rect(start.rect.to_legacy())),
            outputs: &outputs,
            hints,
            frame_extents: self.extents_for(client),
        };
        let rect = from_root_rect(crate::frame::geometry::plan_resize(&req).frame);
        self.apply_floating_rect(client, rect)
    }

    /// Sets a floating client's outer rect and repaints it; shared by resize steps and keyboard grabs.
    pub(super) fn apply_floating_rect(
        &mut self,
        client: Window,
        rect: Rect,
    ) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get_mut(&client) else {
            return Ok(());
        };
        let work = floating_rect_work(state.outer, rect);
        state.set_outer(rect);
        state.placement.current = RootRect::from_legacy(rect);
        state.placement.floating_restore = state.placement.current;
        // An unchanged rect (a resize tick that landed on the same pixels, a snap to the current
        // place) owes no configure, relayout, chrome paint or redraw: the client already shows it.
        if !work.geometry_changed {
            return Ok(());
        }
        self.apply_frame_geometry(client)?;
        self.layout_input_children(client)?;
        self.paint_chrome(client)?;
        self.mark_windows();
        Ok(())
    }

    /// `Super+J` / `Super+K`: focus the next/previous visible normal window in stack order.
    pub(super) fn cycle_window(&mut self, step: i32) -> Result<(), ReplyError> {
        let tree = self.query_root_tree()?;
        let stack: Vec<Window> = tree
            .children
            .iter()
            .rev()
            .filter_map(|frame| self.frame_to_client.get(frame).copied())
            .filter(|client| {
                self.clients.get(client).is_some_and(|state| {
                    state.kind == WindowKind::Normal && state.visible_on(self.current_workspace)
                })
            })
            .collect();
        if stack.is_empty() {
            return Ok(());
        }
        let target = match self.active.and_then(|a| stack.iter().position(|c| *c == a)) {
            Some(index) => {
                let len = i32::try_from(stack.len()).unwrap_or(1).max(1);
                stack[(index as i32 + step).rem_euclid(len) as usize]
            }
            None => stack[0],
        };
        self.focus(target)
    }

    /// Drag-motion preview: candidate from shared `snap_target`, geometry from
    /// shared `snap_geometry`. `None` hides. Skips redraw when unchanged.
    pub(super) fn update_snap_preview(&mut self, target: SnapTarget, work: Rect, client: Window) {
        // Preview is cosmetic only: snapping on release is decided by the frame controller.
        if !crate::live_settings::snap_preview_enabled() {
            self.snap_preview.hide(self.conn);
            return;
        }
        move_counters().record_snap_target(snap_target_bits(target));
        if target == SnapTarget::None {
            self.snap_preview.hide(self.conn);
            return;
        }
        let current = self.clients.get(&client).map_or((800, 600), |state| {
            (
                i32::try_from(state.outer.width).unwrap_or(800),
                i32::try_from(state.outer.height).unwrap_or(600),
            )
        });
        let core_work = to_core_rect(work);
        let geometry = flamewm_window_core::apply_window_margin(
            core_snap_geometry(
                target,
                core_work,
                flamewm_api::Size::new(current.0, current.1),
            ),
            core_work,
            crate::live_settings::window_margin(),
        );
        let geometry = from_core_rect(geometry);
        let geometry = flamewm_api::Rect::new(
            geometry.x,
            geometry.y,
            i32::try_from(geometry.width).unwrap_or(1),
            i32::try_from(geometry.height).unwrap_or(1),
        );
        if self.snap_preview.is_current(
            target,
            geometry,
            snap_preview::DEFAULT_PREVIEW_OPACITY_PERCENT,
        ) {
            return;
        }
        {
            let _guard = flamewm_profiler::start("wm.move.preview");
            let root = self.screen().root;
            self.snap_preview.update(
                self.conn,
                root,
                Some(target),
                Some(geometry),
                snap_preview::DEFAULT_PREVIEW_OPACITY_PERCENT,
            );
        }
        move_counters().record_preview();
    }

    pub(super) fn apply_frame_geometry(&mut self, client: Window) -> Result<(), ReplyError> {
        let (frame, outer, floating) = match self.clients.get(&client) {
            Some(state) => (state.frame, state.outer, state.has_rounded_frame()),
            None => return Ok(()),
        };
        let extents = self.extents_for(client);
        {
            let _guard = flamewm_profiler::start("wm.resize.shape");
            self.clear_frame_shape(frame, outer, floating)?;
        }
        let titlebar = u32::try_from(extents.titlebar_h).unwrap_or(0);
        // The X wire carries 16-bit geometry: a client asking for a 65520 px height plus the
        // titlebar would wrap to a 10 px frame (65536 to a swallowed BadValue) while `outer` kept
        // the large value. Clamp here, the same way the create path does.
        let frame_payload = (
            outer.x.clamp(i32::from(i16::MIN), i32::from(i16::MAX)),
            outer.y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)),
            outer.width.clamp(1, u32::from(u16::MAX)),
            outer
                .height
                .clamp(titlebar + 1, u32::from(u16::MAX).max(titlebar + 1)),
            u32::from(self.effective_frame_border(client)),
        );
        let (x, y, width, height) =
            lifecycle::client_configure(crate::client::rect_to_root(outer), extents);
        let client_payload = (x, y, width, height);
        // Configure is idempotent: an unchanged pair only repeats the same two requests (and the
        // ConfigureNotify churn they sustain). Extents still publish below because they can
        // change independently of the geometry.
        let unchanged = self
            .clients
            .get(&client)
            .is_some_and(|state| state.frame_configured == Some((frame_payload, client_payload)));
        if !unchanged {
            {
                let _guard = flamewm_profiler::start("wm.resize.frame_configure");
                self.conn.configure_window(
                    frame,
                    &ConfigureWindowAux::new()
                        .x(frame_payload.0)
                        .y(frame_payload.1)
                        .border_width(frame_payload.4)
                        .width(frame_payload.2)
                        .height(frame_payload.3),
                )?;
            }
        }
        self.set_frame_extents(client)?;
        if !unchanged {
            {
                let _guard = flamewm_profiler::start("wm.resize.client_configure");
                self.conn.configure_window(
                    client,
                    &ConfigureWindowAux::new()
                        .x(x)
                        .y(y)
                        .width(width)
                        .height(height),
                )?;
            }
            if let Some(state) = self.clients.get_mut(&client) {
                state.frame_configured = Some((frame_payload, client_payload));
            }
        }
        // Geometry commit only: child layout is idempotent for an unchanged
        // outer rect, and reconfiguring 12 children per commit sustains
        // ConfigureNotify churn under SUBSTRUCTURE_NOTIFY. Full relayout stays
        // on manage / WM_NORMAL_HINTS / final resize release.
        Ok(())
    }
}

/// Work one floating rect application owes: a frame/client configure, relayout, chrome paint and
/// redraw only when the outer rect actually moves or resizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FloatingRectWork {
    geometry_changed: bool,
}

fn floating_rect_work(current: Rect, next: Rect) -> FloatingRectWork {
    FloatingRectWork {
        geometry_changed: current != next,
    }
}

/// Centre of a frame outer rect, in root coordinates.
fn rect_centre(outer: Rect) -> (i32, i32) {
    (
        outer.x + i32::try_from(outer.width).unwrap_or(0) / 2,
        outer.y + i32::try_from(outer.height).unwrap_or(0) / 2,
    )
}

/// Search score of a candidate centre from `origin` in `direction`, or `None` when it is not on
/// that side. Distance along the axis costs four times the drift across it, so a window straight
/// ahead beats a nearer one far off-axis.
fn directional_score(
    origin: (i32, i32),
    candidate: (i32, i32),
    direction: GridDirection,
) -> Option<i64> {
    let (dx, dy) = (
        i64::from(candidate.0) - i64::from(origin.0),
        i64::from(candidate.1) - i64::from(origin.1),
    );
    let (along, across) = match direction {
        GridDirection::Left => (-dx, dy.abs()),
        GridDirection::Right => (dx, dy.abs()),
        GridDirection::Up => (-dy, dx.abs()),
        GridDirection::Down => (dy, dx.abs()),
    };
    (along > 0).then(|| along * 4 + across)
}

#[cfg(test)]
mod directional_focus_tests {
    use super::*;

    #[test]
    fn score_prefers_the_window_straight_ahead_and_skips_the_other_side() {
        let origin = (100, 100);
        // Straight right and near beats far-off-axis and nearer.
        let near = directional_score(origin, (200, 100), GridDirection::Right).unwrap();
        let drifted = directional_score(origin, (150, 400), GridDirection::Right).unwrap();
        assert!(near < drifted);
        assert_eq!(
            directional_score(origin, (50, 100), GridDirection::Right),
            None
        );
        assert_eq!(
            directional_score(origin, (100, 100), GridDirection::Left),
            None
        );
        assert_eq!(
            directional_score(origin, (100, 300), GridDirection::Down),
            Some(800)
        );
    }

    #[test]
    fn rect_centre_uses_the_outer_rect_midpoint() {
        let outer = Rect {
            x: 10,
            y: 20,
            width: 100,
            height: 60,
        };
        assert_eq!(rect_centre(outer), (60, 50));
    }

    #[test]
    fn unchanged_floating_rect_owes_no_geometry_work() {
        let rect = Rect {
            x: 10,
            y: 20,
            width: 300,
            height: 200,
        };
        // A resize tick that lands on the current pixels: zero configure/paint/redraw work.
        assert!(!floating_rect_work(rect, rect).geometry_changed);
    }

    #[test]
    fn moved_or_resized_floating_rect_owes_geometry_work() {
        let rect = Rect {
            x: 10,
            y: 20,
            width: 300,
            height: 200,
        };
        let moved = Rect { x: 11, ..rect };
        let resized = Rect { width: 301, ..rect };
        assert!(floating_rect_work(rect, moved).geometry_changed);
        assert!(floating_rect_work(rect, resized).geometry_changed);
    }
}
