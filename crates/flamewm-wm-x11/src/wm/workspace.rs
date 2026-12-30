use super::window_ops::{FrameMapReason, set_frame_mapped};
use super::*;
use flamewm_api::workspace::MAX_WORKSPACES;

/// EWMH `_NET_WM_DESKTOP` value that names every desktop: the window is sticky.
pub(super) const NET_WM_DESKTOP_ALL: u32 = 0xFFFF_FFFF;

/// The `_NET_WM_DESKTOP` value published for a client: all desktops when sticky, else its index.
fn net_wm_desktop_value(sticky: bool, workspace: usize) -> u32 {
    if sticky {
        NET_WM_DESKTOP_ALL
    } else {
        workspace as u32
    }
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn switch_workspace(&mut self, target: usize) -> Result<(), ReplyError> {
        self.switch_workspace_focusing(target, None)
    }

    /// Switches to `target` and gives input to `focus` when that window is on the target desktop.
    /// An activation passes its window here, so the desktop's remembered window never takes focus
    /// first. Without a usable `focus`, the remembered window or the most recently used one does.
    pub(super) fn switch_workspace_focusing(
        &mut self,
        target: usize,
        focus: Option<Window>,
    ) -> Result<(), ReplyError> {
        if target >= self.workspace_count || target == self.current_workspace {
            return Ok(());
        }
        self.snap_preview.hide(self.conn);
        // One server grab so the map/unmap batch presents as a single frame.
        // Grab before mutating state so a failed grab leaves the WM unchanged.
        self.conn.grab_server()?;
        let old = self.current_workspace;
        if let Some(slot) = self.workspace_focus.get_mut(old) {
            *slot = self.active;
        }
        self.current_workspace = target;
        workspace_counters().switch_total.increment();
        let visibility = self.apply_workspace_visibility(target);
        let _ = self.conn.ungrab_server();
        // Overlays live on the renderer's connection: flush the ungrab before touching it.
        let settled = self.conn.flush().map_err(ReplyError::from);
        let settled = settled.and_then(|()| self.settle_hidden_overlays());
        // The switch already changed `current_workspace`: a failed visibility pass must still
        // publish the new desktop and reconcile focus below, and report its error last.
        let visibility_changed = visibility.as_ref().copied().unwrap_or(true);
        let previous_active = self.active;
        self.active = None;
        let on_target = |w: &Window| {
            self.clients
                .get(w)
                .is_some_and(|state| state.visible_on(target))
        };
        let requested = focus.filter(on_target);
        let restored = self
            .workspace_focus
            .get(target)
            .copied()
            .flatten()
            .filter(on_target);
        // No requested or remembered focus (never focused, or its window was cleared): hand input
        // to the most recently used visible window, as `unmanage` and `commit_minimize` do.
        let target_focus = requested
            .or(restored)
            .or_else(|| self.next_focus_candidate(x11rb::NONE));
        // A failed focus step (e.g. a window whose DestroyNotify is still queued returns
        // BadWindow) must not skip the publish below: hold its result and report it last.
        let focus = match target_focus {
            Some(window) => self.focus(window),
            None => Ok(()),
        };
        if workspace_switch_touches_windows(visibility_changed, self.active != previous_active) {
            self.mark_windows();
        }
        self.mark_workspaces();
        self.publish_current_workspace()?;
        {
            let _guard = flamewm_profiler::start("wm.workspace.switch.shell_publish");
            self.publish_active()?;
            workspace_counters().shell_publish.increment();
        }
        visibility.map(|_| ())?;
        settled?;
        focus
    }

    /// Move the already-grabbed window into an adjacent workspace without
    /// releasing its move controller or unmapping its frame. Relocating the
    /// controller's anchor together with `XWarpPointer` prevents the next motion
    /// from snapping the frame back to the original workspace coordinates.
    pub(super) fn switch_workspace_dragging(
        &mut self,
        client: Window,
        target: usize,
        new_pointer: RootPoint,
        side: DragEdge,
    ) -> Result<(), ReplyError> {
        if target >= self.workspace_count || target == self.current_workspace {
            return Ok(());
        }
        let Some(state) = self.clients.get(&client) else {
            return Ok(());
        };
        if state.sticky {
            return Ok(());
        }
        let Some(controller) = self.sessions.get(&client) else {
            return Ok(());
        };
        if !matches!(controller.session, InteractionSession::Move(m) if m.anchor.is_activated()) {
            return Ok(());
        }

        let old = self.current_workspace;
        // Plan the arrival through the existing pure move reducer BEFORE the
        // server grab. In particular, do not repaint while the server is
        // grabbed: paint_chrome synchronizes the WM connection and then uses
        // the renderer's independent X connection, which would deadlock.
        let starting_rect = controller.placement.current;
        let (delta_x, delta_y) = match side {
            DragEdge::Left | DragEdge::Right => (
                drag_entry_frame_x(new_pointer, starting_rect.w, side)
                    .saturating_sub(starting_rect.x),
                0,
            ),
            DragEdge::Top | DragEdge::Bottom => (
                0,
                drag_entry_frame_y(new_pointer, side).saturating_sub(starting_rect.y),
            ),
        };
        let synthetic_start = RootPoint::new(
            new_pointer.x.saturating_sub(delta_x),
            new_pointer.y.saturating_sub(delta_y),
        );
        let Some(mut planned) = self.controller_for(client) else {
            return Ok(());
        };
        if let InteractionSession::Move(ref mut move_session) = planned.session {
            move_session.start_pointer = synthetic_start;
            move_session.start_placement = PlacementSnapshot {
                mode: PlacementMode::Floating,
                rect: starting_rect,
            };
        }
        // The window must land on the new desktop at the arrival even in outline mode: an outline
        // step alone leaves the native frame where it was. The outline setting is restored below.
        let outline_mode = !planned.contents_while_dragging;
        planned.contents_while_dragging = true;
        let (mut next, commit) = interaction::step_owned(
            planned,
            FrameEvent::Motion {
                pointer: new_pointer,
            },
        );
        next.contents_while_dragging = !outline_mode;
        // The pure effect plan is kept intact except for the separate-X11-
        // connection repaint; reject newly introduced effects at this boundary.
        let Some((commit, repaint)) = defer_drag_arrival_paint(commit) else {
            return Ok(());
        };
        if let InteractionSession::Move(ref mut move_session) = next.session {
            // The X pointer is warped during the transaction. The next genuine
            // motion must be relative to its new location, not the old edge.
            move_session.start_pointer = new_pointer;
            move_session.start_placement = PlacementSnapshot {
                mode: PlacementMode::Floating,
                rect: next.placement.current,
            };
            // A release here ends a drag, not a click on the arrival point.
            move_session.anchor.mark_carried();
        }
        self.snap_preview.hide(self.conn);

        self.conn.grab_server()?;
        let result: Result<(), ReplyError> = (|| {
            self.adopt_dragged_workspace(client, target)?;
            // Preserve the reducer/native-effect authority for frame position,
            // but defer only the separate-connection paint until after ungrab.
            self.store_then_execute(client, &next, &commit)?;
            self.conn.warp_pointer(
                x11rb::NONE,
                self.screen().root,
                0,
                0,
                0,
                0,
                new_pointer
                    .x
                    .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                new_pointer
                    .y
                    .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            )?;
            Ok(())
        })();
        let ungrab = self.conn.ungrab_server();
        // Flush the ungrab on the owning connection before touching Xlib's
        // separate connection. Otherwise even a deferred repaint can block.
        self.conn.flush()?;
        ungrab?;
        result?;
        self.settle_hidden_overlays()?;
        if repaint {
            self.paint_chrome(client)?;
        }
        self.finish_dragged_transfer(client, old, target)
    }

    /// Makes `target` the current desktop with `client` on it. Frame mapping follows the
    /// visibility pass; the caller holds the server grab.
    fn adopt_dragged_workspace(&mut self, client: Window, target: usize) -> Result<(), ReplyError> {
        if let Some(state) = self.clients.get_mut(&client) {
            state.workspace = target;
        }
        self.set_client_workspace(client, target)?;
        self.current_workspace = target;
        self.apply_workspace_visibility(target)?;
        self.publish_current_workspace()
    }

    /// Focus and publication after a window was carried from `old` to `target`.
    fn finish_dragged_transfer(
        &mut self,
        client: Window,
        old: usize,
        target: usize,
    ) -> Result<(), ReplyError> {
        workspace_counters().switch_total.increment();
        // Do not keep the transferred window as the former workspace's focus.
        if let Some(slot) = self.workspace_focus.get_mut(old) {
            *slot = None;
        }
        if let Some(slot) = self.workspace_focus.get_mut(target) {
            *slot = Some(client);
        }
        self.focus(client)?;
        self.mark_windows();
        self.mark_workspaces();
        Ok(())
    }

    /// Maps/unmaps frames whose visibility differs between `old` and `target`.
    /// Returns whether any frame's visibility changed (no per-window allocation).
    pub(super) fn apply_workspace_visibility(&mut self, target: usize) -> Result<bool, ReplyError> {
        let _guard = flamewm_profiler::start("wm.workspace.switch.visibility");
        // Iterate the authoritative client states in place. X11 requests use
        // self.conn, independent of the mutable clients field, so this needs
        // neither a copied ID list nor a visibility-pair allocation.
        let mut changed = false;
        for state in self.clients.values_mut() {
            let Some(should_map) =
                frame_visibility_delta(state.frame_map.is_mapped(), state.visible_on(target))
            else {
                continue;
            };
            changed = true;
            if should_map {
                self.conn.map_window(state.frame)?;
                set_frame_mapped(state, true, FrameMapReason::MapRequested);
            } else {
                self.conn.unmap_window(state.frame)?;
                set_frame_mapped(state, false, FrameMapReason::UnmapRequested);
            }
        }
        workspace_counters().visibility.increment();
        Ok(changed)
    }

    pub(super) fn set_workspace_count(&mut self, requested: usize) -> Result<(), ReplyError> {
        let requested = requested.clamp(1, MAX_WORKSPACES);
        if requested == self.workspace_count {
            return Ok(());
        }
        self.snap_preview.hide(self.conn);
        crate::bump_workspace_generation();
        let mut moved = Vec::new();
        if requested < self.workspace_count {
            for state in self.clients.values_mut() {
                if state.workspace >= requested {
                    state.workspace = requested - 1;
                    moved.push((state.client, state.workspace));
                }
            }
            self.current_workspace = self.current_workspace.min(requested - 1);
        }
        for (client, workspace) in moved {
            self.set_client_workspace(client, workspace)?;
        }
        self.workspace_count = requested;
        // The focus table is indexed by workspace, just like the metadata.
        // Keep its length in sync when a workspace is inserted or removed;
        // otherwise newly added workspaces have no focus-restoration slot.
        self.workspace_focus.resize(requested, None);
        if let Some(active) = self.active
            && self
                .clients
                .get(&active)
                .is_some_and(|state| state.visible_on(self.current_workspace))
        {
            self.workspace_focus[self.current_workspace] = Some(active);
        }
        self.mark_workspaces();
        self.mark_windows();
        self.publish_workspace_metadata()?;
        self.publish_current_workspace()?;
        self.reconcile_workspace_visibility()?;
        Ok(())
    }

    /// Maps or unmaps only the frames whose server-side state (`frame_mapped`) differs from
    /// their wanted visibility. An already-unmapped frame gets no redundant unmap, so no
    /// `ignore_unmap` count is left waiting for a notify that never comes.
    pub(super) fn reconcile_workspace_visibility(&mut self) -> Result<(), ReplyError> {
        let current = self.current_workspace;
        for state in self.clients.values_mut() {
            let Some(should_map) =
                frame_visibility_delta(state.frame_map.is_mapped(), state.visible_on(current))
            else {
                continue;
            };
            if should_map {
                self.conn.map_window(state.frame)?;
                set_frame_mapped(state, true, FrameMapReason::MapRequested);
            } else {
                self.conn.unmap_window(state.frame)?;
                set_frame_mapped(state, false, FrameMapReason::UnmapRequested);
            }
        }
        Ok(())
    }

    /// Applies the map/unmap transition for one client whose workspace membership just
    /// changed. The change is judged against `frame_mapped`, so a frame still mapped by a
    /// flight is unmapped here and one already unmapped is not unmapped again.
    pub(super) fn sync_client_visibility(&mut self, client: Window) -> Result<(), ReplyError> {
        let current = self.current_workspace;
        let Some(state) = self.clients.get_mut(&client) else {
            return Ok(());
        };
        let visible = state.visible_on(current);
        let Some(should_map) = frame_visibility_delta(state.frame_map.is_mapped(), visible) else {
            return Ok(());
        };
        if should_map {
            self.conn.map_window(state.frame)?;
            set_frame_mapped(state, true, FrameMapReason::MapRequested);
        } else {
            self.conn.unmap_window(state.frame)?;
            set_frame_mapped(state, false, FrameMapReason::UnmapRequested);
        }
        self.release_hidden_active(client, visible)
    }

    /// A window that left the current workspace cannot stay the EWMH active window. Its
    /// focus-restoration slot is cleared too, and focus passes to the most recently used window
    /// still visible here, as `unmanage` and `commit_minimize` do, so input does not fall to the
    /// root until the next click. A still-visible client is left alone.
    fn release_hidden_active(&mut self, client: Window, visible: bool) -> Result<(), ReplyError> {
        if visible || self.active != Some(client) {
            return Ok(());
        }
        self.active = None;
        if let Some(slot) = self.workspace_focus.get_mut(self.current_workspace)
            && *slot == Some(client)
        {
            *slot = None;
        }
        match self.next_focus_candidate(client) {
            Some(next) => self.focus(next),
            None => self.publish_active(),
        }
    }

    pub(super) fn move_to_workspace(
        &mut self,
        client: Window,
        target: usize,
    ) -> Result<(), ReplyError> {
        if target >= self.workspace_count {
            return Ok(());
        }
        // Transients move with their owner, and the owner moves last. A sticky owner stays visible
        // on every desktop, so its transients stay put rather than being hidden on this one.
        let sticky = self.clients.get(&client).is_some_and(|state| state.sticky);
        if !sticky {
            for transient in self.transient_group_of(client).into_iter().rev() {
                self.move_one_to_workspace(transient, target)?;
            }
        }
        self.move_one_to_workspace(client, target)?;
        self.settle_hidden_overlays()
    }

    fn move_one_to_workspace(&mut self, client: Window, target: usize) -> Result<(), ReplyError> {
        if target != self.current_workspace {
            // The window leaves the screen: end a live move or resize on it first.
            self.abort_interaction(client)?;
        }
        self.snap_preview.hide(self.conn);
        let (frame_mapped, visible) = {
            let Some(state) = self.clients.get_mut(&client) else {
                return Ok(());
            };
            state.workspace = target;
            (
                state.frame_map.is_mapped(),
                state.visible_on(self.current_workspace),
            )
        };
        self.set_client_workspace(client, target)?;
        // A window moved out of the active workspace cannot remain the
        // EWMH active window. Clear its old focus-restoration slot too, or
        // switching back can try to refocus a window that now lives elsewhere.
        // A moved active window is the one the destination desktop focuses when it is shown.
        if !visible
            && self.active == Some(client)
            && let Some(slot) = self.workspace_focus.get_mut(target)
        {
            *slot = Some(client);
        }
        self.release_hidden_active(client, visible)?;
        self.mark_windows();
        self.mark_workspaces();
        // A minimized window or a window moved between two inactive
        // workspaces remains unmapped. Issuing another unmap would increment
        // ignore_unmap without a corresponding UnmapNotify and could later
        // suppress a genuine client withdrawal.
        if let Some(should_map) = frame_visibility_delta(frame_mapped, visible)
            && let Some(state) = self.clients.get_mut(&client)
        {
            let frame = state.frame;
            if should_map {
                self.conn.map_window(frame)?;
                set_frame_mapped(state, true, FrameMapReason::MapRequested);
            } else {
                self.conn.unmap_window(frame)?;
                set_frame_mapped(state, false, FrameMapReason::UnmapRequested);
            }
        }
        Ok(())
    }

    pub(super) fn set_client_workspace(
        &self,
        client: Window,
        workspace: usize,
    ) -> Result<(), ReplyError> {
        let sticky = self.clients.get(&client).is_some_and(|state| state.sticky);
        self.set_property32(
            client,
            self.atoms.net_wm_desktop,
            AtomEnum::CARDINAL,
            &[net_wm_desktop_value(sticky, workspace)],
        )
    }

    /// Sets the sticky flag, the WM's copy of `_NET_WM_STATE_STICKY`: a sticky client stays visible
    /// on every desktop and publishes `_NET_WM_DESKTOP` as all desktops. Only a real change writes.
    pub(super) fn set_sticky(&mut self, client: Window, sticky: bool) -> Result<(), ReplyError> {
        let Some(state) = self.clients.get_mut(&client) else {
            return Ok(());
        };
        if state.sticky == sticky {
            return Ok(());
        }
        state.sticky = sticky;
        if !sticky {
            // Like xfwm4's clientUnstick, a window that stops being sticky stays on the desktop
            // the user is looking at; its old desktop would hide it at once.
            state.workspace = self.current_workspace;
        }
        let workspace = state.workspace;
        self.set_client_workspace(client, workspace)?;
        self.sync_client_visibility(client)?;
        self.publish_window_state(client)?;
        self.mark_windows();
        Ok(())
    }
}

#[cfg(test)]
mod sticky_tests {
    use super::*;

    #[test]
    fn sticky_client_publishes_all_desktops() {
        assert_eq!(net_wm_desktop_value(true, 2), NET_WM_DESKTOP_ALL);
        assert_eq!(net_wm_desktop_value(false, 2), 2);
    }
}
