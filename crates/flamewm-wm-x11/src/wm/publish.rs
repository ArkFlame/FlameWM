use super::*;
use flamewm_api::workspace::{WORKSPACE_ROWS, grid_position, workspace_columns};

/// `_NET_DESKTOP_GEOMETRY`: the whole two-row grid in pixels (columns x `WORKSPACE_ROWS` cells).
pub(super) fn desktop_geometry_payload(count: usize, screen: Rect) -> [u32; 2] {
    [
        (workspace_columns(count) as u32).saturating_mul(screen.width),
        (WORKSPACE_ROWS as u32).saturating_mul(screen.height),
    ]
}

/// `_NET_DESKTOP_VIEWPORT`: the cell origin of every desktop in index order. An index outside the
/// grid (only possible for an empty topology) publishes the origin rather than a bogus cell.
pub(super) fn desktop_viewport_payload(count: usize, screen: Rect) -> Vec<u32> {
    (0..count)
        .flat_map(|index| match grid_position(index, count) {
            Some(cell) => [
                (cell.column as u32).saturating_mul(screen.width),
                (cell.row as u32).saturating_mul(screen.height),
            ],
            None => [0, 0],
        })
        .collect()
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn set_property32(
        &self,
        window: Window,
        property: Atom,
        ty: AtomEnum,
        data: &[u32],
    ) -> Result<(), ReplyError> {
        self.conn
            .change_property32(PropMode::REPLACE, window, property, ty, data)?;
        Ok(())
    }

    pub(super) fn reconcile_work_area(&mut self) -> Result<(), ReplyError> {
        self.snap_preview.hide(self.conn);
        let ids = self.clients.keys().copied().collect::<Vec<_>>();
        for id in ids {
            let (mode, outer, minimized) = match self.clients.get(&id) {
                Some(state) => (state.placement.mode, state.outer, state.minimized),
                None => continue,
            };
            if minimized {
                continue;
            }
            let next = rehome_outer(
                mode,
                outer,
                &self.output_work_areas,
                self.work_area(),
                crate::live_settings::window_margin(),
            );
            if next != outer {
                if let Some(state) = self.clients.get_mut(&id) {
                    state.set_outer(next);
                }
                // A re-homed frame changes its size, so the input children (edge grips and
                // titlebar controls, sized from the outer rect) and the chrome painted at the
                // old width must follow it, as the move-to-monitor path does.
                self.apply_frame_geometry(id)?;
                self.layout_input_children(id)?;
                self.paint_chrome(id)?;
                self.publish_window_state(id)?;
            }
        }
        self.mark_work_area();
        self.mark_windows();
        Ok(())
    }

    pub(super) fn publish_desktop_state(&mut self) -> Result<(), ReplyError> {
        let root = self.screen().root;
        self.set_property32(
            root,
            self.atoms.net_supported,
            AtomEnum::ATOM,
            &self.atoms.supported(),
        )?;
        self.set_property32(
            root,
            self.atoms.net_supporting_wm_check,
            AtomEnum::WINDOW,
            &[self.support_window],
        )?;
        self.set_property32(
            self.support_window,
            self.atoms.net_supporting_wm_check,
            AtomEnum::WINDOW,
            &[self.support_window],
        )?;
        self.conn.change_property8(
            PropMode::REPLACE,
            self.support_window,
            self.atoms.net_wm_name,
            self.atoms.utf8_string,
            b"FlameWM",
        )?;
        // Startup default only: show-desktop owns this property after startup, and
        // workspace-metadata republishes must not reset it.
        self.set_property32(
            self.screen().root,
            self.atoms.net_showing_desktop,
            AtomEnum::CARDINAL,
            &[0],
        )?;
        self.publish_workspace_metadata()?;
        self.publish_current_workspace()?;
        self.publish_client_list()?;
        self.publish_active()?;
        Ok(())
    }

    pub(super) fn publish_current_workspace(&self) -> Result<(), ReplyError> {
        let current = self.current_workspace as u32;
        if self.current_desktop_published.get() == Some(current) {
            return Ok(());
        }
        let _guard = flamewm_profiler::start("wm.workspace.switch.ewmh_current");
        workspace_counters().ewmh_current.increment();
        self.set_property32(
            self.screen().root,
            self.atoms.net_current_desktop,
            AtomEnum::CARDINAL,
            &[current],
        )?;
        self.current_desktop_published.set(Some(current));
        Ok(())
    }

    pub(super) fn publish_workspace_metadata(&self) -> Result<(), ReplyError> {
        let root = self.screen().root;
        // EWMH _NET_WORKAREA: `work_area()` already carries the Dock reserve (uncovered by its own
        // struts), so it is published as is. Cutting the Dock again would count it twice.
        let work = self.work_area();
        let key = (
            self.workspace_count,
            self.screen_rect,
            work,
            self.applied_dock,
        );
        if self.workspace_metadata_published.get() == Some(key) {
            return Ok(());
        }
        self.set_property32(
            root,
            self.atoms.net_number_of_desktops,
            AtomEnum::CARDINAL,
            &[self.workspace_count as u32],
        )?;
        // _NET_CURRENT_DESKTOP owned by publish_current_workspace only.
        // The desktop strip is the product two-row grid: one screen-sized cell per desktop,
        // laid out in columns x WORKSPACE_ROWS, so external pagers see the same topology.
        self.set_property32(
            root,
            self.atoms.net_desktop_geometry,
            AtomEnum::CARDINAL,
            &desktop_geometry_payload(self.workspace_count, self.screen_rect),
        )?;
        let viewport = desktop_viewport_payload(self.workspace_count, self.screen_rect);
        let mut workareas = Vec::with_capacity(self.workspace_count * 4);
        let names = desktop_names_payload(self.workspace_count);
        for _ in 0..self.workspace_count {
            workareas.extend_from_slice(&[work.x as u32, work.y as u32, work.width, work.height]);
        }
        self.set_property32(
            root,
            self.atoms.net_desktop_viewport,
            AtomEnum::CARDINAL,
            &viewport,
        )?;
        self.set_property32(
            root,
            self.atoms.net_workarea,
            AtomEnum::CARDINAL,
            &workareas,
        )?;
        self.conn.change_property8(
            PropMode::REPLACE,
            root,
            self.atoms.net_desktop_names,
            self.atoms.utf8_string,
            &names,
        )?;
        self.workspace_metadata_published.set(Some(key));
        Ok(())
    }

    /// Marks the client list for one publish at the event-batch boundary. Used by manage and
    /// unmanage, whose per-window publishes would otherwise each cost a root `QueryTree`.
    pub(super) fn request_client_list_publish(&mut self) {
        self.client_list_dirty = true;
    }

    /// Flushes a pending `request_client_list_publish` exactly once. Called at the end of every
    /// pumped-event batch, so the published list is never stale beyond one batch.
    pub(super) fn flush_client_list_publish(&mut self) -> Result<(), ReplyError> {
        if !self.client_list_dirty {
            return Ok(());
        }
        self.client_list_dirty = false;
        self.publish_client_list()
    }

    /// The root window's child list: the server's bottom-to-top stacking order. Each call is one
    /// counted round trip, so the workspace counters show how often a turn asks for it.
    pub(super) fn query_root_tree(
        &self,
    ) -> Result<x11rb::protocol::xproto::QueryTreeReply, ReplyError> {
        workspace_counters().query_tree.increment();
        let tree = self.conn.query_tree(self.screen().root)?.reply()?;
        Ok(tree)
    }

    pub(super) fn publish_client_list(&mut self) -> Result<(), ReplyError> {
        let tree = self.query_root_tree()?;
        self.publish_client_list_from_tree(Some(&tree))
    }

    /// Publish from a root tree already read this turn by the stacking owner. `None` means the
    /// snapshot was invalidated by a client-frame restack, so one fresh read is required.
    pub(super) fn publish_client_list_from_tree(
        &mut self,
        tree: Option<&x11rb::protocol::xproto::QueryTreeReply>,
    ) -> Result<(), ReplyError> {
        // The root tree is the server's authoritative bottom-to-top order.  HashMap iteration
        // cannot represent stacking and made _NET_CLIENT_LIST_STACKING observably false.
        let owned = if tree.is_none() {
            Some(self.query_root_tree()?)
        } else {
            None
        };
        let tree = tree
            .or(owned.as_ref())
            .expect("a supplied or freshly read root tree");
        let windows = tree
            .children
            .iter()
            .filter_map(|frame| self.frame_to_client.get(frame).copied())
            .collect::<Vec<_>>();
        let client_list = self
            .managed_order
            .iter()
            .copied()
            .filter(|window| self.clients.contains_key(window))
            .collect::<Vec<_>>();
        if !client_list_needs_publish(self.client_list_published.as_ref(), &client_list, &windows) {
            return Ok(());
        }
        let root = self.screen().root;
        self.set_property32(
            root,
            self.atoms.net_client_list,
            AtomEnum::WINDOW,
            &client_list,
        )?;
        self.set_property32(
            root,
            self.atoms.net_client_list_stacking,
            AtomEnum::WINDOW,
            &windows,
        )?;
        if self.redirect_frames {
            let frames: Vec<Window> = tree
                .children
                .iter()
                .copied()
                .filter(|frame| {
                    self.frame_to_client
                        .get(frame)
                        .and_then(|client| self.clients.get(client))
                        .is_some_and(|state| !state.unredirected)
                })
                .collect();
            self.set_property32(
                root,
                self.atoms.redirected_frames,
                AtomEnum::WINDOW,
                &frames,
            )?;
        }
        self.client_list_published = Some((client_list, windows));
        // A root tree read after any earlier batch request already published its change, so the
        // boundary flush would only re-derive identical content with a second QueryTree. Clearing
        // here reuses the batch's tree; a later membership change re-sets the flag.
        self.client_list_dirty = false;
        Ok(())
    }

    /// Publishes the wallpaper layout titlebars use, so panels, popups and app windows in other
    /// processes blend over the same per-output wallpaper the desktop draws.
    pub(super) fn publish_wallpaper_layout(&mut self) -> Result<(), ReplyError> {
        let words = crate::frame::titlebar_backdrop::wallpaper_layout()
            .into_iter()
            .flat_map(|(x, y, width, height)| [x as u32, y as u32, width, height])
            .collect::<Vec<_>>();
        if self.wallpaper_layout_published.as_ref() == Some(&words) {
            return Ok(());
        }
        let root = self.screen().root;
        self.set_property32(
            root,
            self.atoms.wallpaper_outputs,
            AtomEnum::CARDINAL,
            &words,
        )?;
        self.wallpaper_layout_published = Some(words);
        Ok(())
    }

    pub(super) fn publish_active(&self) -> Result<(), ReplyError> {
        let active = self.active.unwrap_or(0);
        let previous = self.active_window_published.get();
        if previous == Some(active) {
            return Ok(());
        }
        let root = self.screen().root;
        self.set_property32(
            root,
            self.atoms.net_active_window,
            AtomEnum::WINDOW,
            &[active],
        )?;
        self.active_window_published.set(Some(active));
        // EWMH 1.5: `_NET_WM_STATE_FOCUSED` mirrors `_NET_ACTIVE_WINDOW` on the clients.
        if let Some(previous) = previous.filter(|&prev| prev != 0 && prev != active) {
            self.set_client_focused(previous, false)?;
        }
        if active != 0 {
            self.set_client_focused(active, true)?;
        }
        Ok(())
    }

    /// Adds or removes `_NET_WM_STATE_FOCUSED` on a managed client. Unmanaged or already
    /// destroyed windows are skipped, and an unchanged state writes nothing.
    fn set_client_focused(&self, client: Window, focused: bool) -> Result<(), ReplyError> {
        if !self.clients.contains_key(&client) {
            return Ok(());
        }
        let atom = self.atoms.net_wm_state_focused;
        // The WM's cached list: no GetProperty per focus change once the client is known.
        let mut atoms = self.cached_net_wm_state(client)?;
        if atoms.contains(&atom) == focused {
            return Ok(());
        }
        if focused {
            atoms.push(atom);
        } else {
            atoms.retain(|&held| held != atom);
        }
        self.conn.change_property32(
            PropMode::REPLACE,
            client,
            self.atoms.net_wm_state,
            AtomEnum::ATOM,
            &atoms,
        )?;
        self.store_net_wm_state(client, atoms);
        Ok(())
    }
}
