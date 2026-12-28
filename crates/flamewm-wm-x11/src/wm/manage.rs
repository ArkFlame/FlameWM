use super::events::{clamp_external_desktop, external_desktop_target, typed_cardinal_first};
use super::window_ops::{FrameMapReason, set_frame_mapped};
use super::*;
use crate::client::FrameMap;

/// Most override-redirect popups re-raised above a frame per focus change.
const MAX_RESTACKED_POPUPS: usize = 128;

/// Docks yield on a fullscreen output until a normal window on that output is raised.
fn dock_blocked_by_fullscreen(dock: Rect, output: Rect, raised: Option<Rect>) -> bool {
    rect_overlap_area(dock, output) > 0
        && raised.is_none_or(|window| rect_overlap_area(window, output) == 0)
}

/// `QueryTree` lists root children from bottom to top. Missing frames cannot establish a raise.
fn frame_is_above(stack: &[Window], frame: Window, other: Window) -> bool {
    match (
        stack.iter().position(|&window| window == frame),
        stack.iter().position(|&window| window == other),
    ) {
        (Some(frame), Some(other)) => frame > other,
        _ => false,
    }
}

#[cfg(test)]
mod adoption_tests {
    use super::{adoption_key, desktop_index};
    use crate::wm::workspace::NET_WM_DESKTOP_ALL;

    #[test]
    fn desktop_value_names_a_workspace_and_clamps_to_this_session_count() {
        assert_eq!(desktop_index(0, 4), Some(0));
        assert_eq!(desktop_index(3, 4), Some(3));
        // Past the count (a restart with fewer desktops) clamps to the last one, not to desktop 0.
        assert_eq!(desktop_index(4, 4), Some(3));
        assert_eq!(desktop_index(9, 4), Some(3));
        assert_eq!(desktop_index(9, 1), Some(0));
        assert_eq!(desktop_index(NET_WM_DESKTOP_ALL, 4), None);
        // Beyond the product maximum is not a desktop at all.
        assert_eq!(
            desktop_index(flamewm_api::workspace::MAX_WORKSPACES as u32, 4),
            None
        );
    }

    #[test]
    fn docks_and_desktops_adopt_before_managed_clients() {
        let stacking = [10, 20];
        assert!(adoption_key(false, 900, &stacking) < adoption_key(true, 10, &stacking));
        // Non-managed windows all tie, so their root order survives a stable sort.
        assert_eq!(
            adoption_key(false, 1, &stacking),
            adoption_key(false, 2, &stacking)
        );
    }

    #[test]
    fn managed_clients_adopt_in_saved_stacking_order_with_unknown_ones_last() {
        let stacking = [30, 10, 20];
        let mut windows = vec![10, 99, 20, 30];
        windows.sort_by_key(|&window| adoption_key(true, window, &stacking));
        assert_eq!(windows, [30, 10, 20, 99]);
    }
}

#[cfg(test)]
mod fullscreen_dock_tests {
    use super::{Rect, dock_blocked_by_fullscreen, frame_is_above};

    #[test]
    fn fullscreen_blocks_docks_only_on_its_output_until_normal_window_is_raised() {
        let left = Rect::new(0, 0, 1280, 800);
        let right = Rect::new(1280, 0, 1920, 1080);
        let left_panel = Rect::new(0, 756, 1280, 44);
        let right_panel = Rect::new(1280, 1036, 1920, 44);
        assert!(dock_blocked_by_fullscreen(left_panel, left, None));
        assert!(!dock_blocked_by_fullscreen(right_panel, left, None));
        assert!(dock_blocked_by_fullscreen(left_panel, left, Some(right)));
        assert!(!dock_blocked_by_fullscreen(left_panel, left, Some(left)));
        assert!(!dock_blocked_by_fullscreen(
            left_panel,
            left,
            Some(Rect::new(1200, 20, 400, 300))
        ));
    }

    #[test]
    fn background_windows_do_not_count_as_raised() {
        assert!(frame_is_above(&[10, 20, 30], 30, 20));
        assert!(!frame_is_above(&[10, 20, 30], 10, 20));
        assert!(!frame_is_above(&[10, 20, 30], 40, 20));
    }
}

/// What the previous window manager left on the root window, read before this instance publishes
/// anything over it. A restarted WM uses it to put the session back as it was.
pub(super) struct InheritedSession {
    /// `_NET_CURRENT_DESKTOP`.
    current_desktop: Option<u32>,
    /// `_NET_ACTIVE_WINDOW`, the focused client.
    active: Option<Window>,
    /// `_NET_CLIENT_LIST_STACKING`, managed clients bottom to top.
    stacking: Vec<Window>,
}

/// Workspace index a `_NET_WM_DESKTOP` or `_NET_CURRENT_DESKTOP` value names in this session.
/// `None` for every desktop (sticky, whose state comes from `_NET_WM_STATE`) and for a value beyond
/// the product maximum. An index past this session's count clamps to its last desktop, as an
/// external desktop write does, so a restart with fewer desktops keeps windows on a real desktop.
fn desktop_index(value: u32, workspace_count: usize) -> Option<usize> {
    if value == super::workspace::NET_WM_DESKTOP_ALL {
        return None;
    }
    external_desktop_target(Some(value))
        .map(|target| clamp_external_desktop(target, workspace_count))
}

/// Adoption sort key. Docks and desktops adopt first, in root order, because the work area that
/// managed clients are placed into comes from their struts. Managed clients follow the stacking the
/// previous instance published, bottom to top: each adopted client's new frame is created on top of
/// the ones before it, so adopting in that order rebuilds the saved stacking.
fn adoption_key(managed: bool, window: Window, stacking: &[Window]) -> (bool, usize) {
    if !managed {
        return (false, 0);
    }
    (
        true,
        stacking
            .iter()
            .position(|&listed| listed == window)
            .unwrap_or(usize::MAX),
    )
}

impl<C: Connection> Wm<'_, C> {
    /// Reads the root state the previous window manager left behind. Best effort: a property that
    /// is missing or unreadable keeps its default, as on a first start.
    pub(super) fn read_inherited_session(&self) -> InheritedSession {
        let root = self.screen().root;
        InheritedSession {
            current_desktop: self.read_first_cardinal(root, self.atoms.net_current_desktop),
            active: self
                .read_first_cardinal(root, self.atoms.net_active_window)
                .filter(|&window| window != 0),
            stacking: self
                .read_cardinals(root, self.atoms.net_client_list_stacking, 1 << 16)
                .unwrap_or_default(),
        }
    }

    pub(super) fn scan_existing(
        &mut self,
        inherited: &InheritedSession,
    ) -> Result<(), ReplyOrIdError> {
        let root = self.screen().root;
        // The previous instance's desktop becomes current before any client is placed, so the user
        // stays on the desktop they were on. Publish it again: publish_desktop_state wrote desktop 0.
        if let Some(desktop) = inherited
            .current_desktop
            .and_then(|value| desktop_index(value, self.workspace_count))
        {
            self.current_workspace = desktop;
            self.publish_current_workspace()?;
        }
        let tree = self.conn.query_tree(root)?.reply()?;

        // Pipeline the per-window round trips in sweeps so many managed windows cost a
        // handful of reply waits instead of one per window: attributes for every child,
        // then the window type for mapped children, then geometry for the kinds that adopt
        // a frame. Adoption still runs afterwards in the original root-children order.
        let mut attribute_cookies = Vec::with_capacity(tree.children.len());
        for window in tree.children {
            if window == self.support_window {
                continue;
            }
            attribute_cookies.push((
                window,
                self.conn.get_window_attributes(window)?,
                self.conn
                    .get_property(false, window, self.atoms.wm_state, AtomEnum::ANY, 0, 2)?,
            ));
        }
        // A minimized client is iconic. Its old WM left it unmapped, or the server mapped it again
        // when that WM died and reparented its clients to root. Both are adopted; an iconic one is
        // then minimized again, so it stays hidden.
        let mut iconic = std::collections::HashSet::new();
        // Unmapped adoptions must not count an UnmapNotify that the reparent never sends.
        let mut unmapped = std::collections::HashSet::new();
        let mut mapped = Vec::with_capacity(attribute_cookies.len());
        for (window, attributes, wm_state) in attribute_cookies {
            let Ok(attributes) = attributes.reply() else {
                continue;
            };
            let is_iconic = wm_state
                .reply()
                .ok()
                .and_then(|reply| reply.value32().and_then(|mut values| values.next()))
                == Some(WM_STATE_ICONIC);
            if is_iconic {
                iconic.insert(window);
            }
            if attributes.map_state == MapState::UNMAPPED {
                unmapped.insert(window);
            }
            if attributes.map_state != MapState::UNMAPPED || is_iconic {
                mapped.push((window, attributes.override_redirect));
            }
        }
        let mut type_cookies = Vec::with_capacity(mapped.len());
        for (window, _) in &mapped {
            type_cookies.push((
                *window,
                self.conn.get_property(
                    false,
                    *window,
                    self.atoms.net_wm_window_type,
                    AtomEnum::ATOM,
                    0,
                    16,
                )?,
            ));
        }
        let mut kinds = Vec::with_capacity(mapped.len());
        for ((window, override_redirect), (_, types)) in mapped.into_iter().zip(type_cookies) {
            let types = match types.reply() {
                Ok(reply) => reply.value32().map_or_else(Vec::new, Iterator::collect),
                Err(error) => {
                    // The client can die between QueryTree and the type query; skip it
                    // instead of failing the whole startup scan.
                    ignore_destroyed_window_race(Err(error))?;
                    continue;
                }
            };
            kinds.push((window, classify(&self.atoms, &types, override_redirect)));
        }
        // Docks each read `_NET_WM_STRUT_PARTIAL`/`_NET_WM_STRUT` during adoption. When the
        // scan can adopt two or more docks, queue those property requests in the same
        // pre-adoption sweep instead of paying two serialized round trips per dock. With
        // zero or one dock the adoption path is unchanged.
        let dock_count = kinds
            .iter()
            .filter(|(_, kind)| matches!(*kind, WindowKind::Dock))
            .count();
        let pipeline_struts = dock_count >= 2;
        let mut strut_cookies = Vec::with_capacity(if pipeline_struts { dock_count } else { 0 });
        let mut geometry_cookies = Vec::with_capacity(kinds.len());
        for (window, kind) in &kinds {
            // Only full management places a frame or reads the client size, so popups,
            // desktops and docks skip this round trip entirely.
            let geometry = if matches!(*kind, WindowKind::Normal | WindowKind::Utility) {
                Some(self.conn.get_geometry(*window)?)
            } else {
                None
            };
            if pipeline_struts && matches!(*kind, WindowKind::Dock) {
                // Mirror `read_strut`'s send order and short circuit: the legacy request is
                // only sent when the partial request was accepted, and a send error is kept
                // per window so adoption still applies the destroyed-window race handling.
                match self.conn.get_property(
                    false,
                    *window,
                    self.atoms.net_wm_strut_partial,
                    AtomEnum::CARDINAL,
                    0,
                    12,
                ) {
                    Ok(partial_cookie) => match self.conn.get_property(
                        false,
                        *window,
                        self.atoms.net_wm_strut,
                        AtomEnum::CARDINAL,
                        0,
                        4,
                    ) {
                        Ok(legacy_cookie) => {
                            strut_cookies.push((*window, Ok((partial_cookie, legacy_cookie))));
                        }
                        Err(error) => strut_cookies.push((*window, Err(error.into()))),
                    },
                    Err(error) => strut_cookies.push((*window, Err(error.into()))),
                }
            }
            geometry_cookies.push((*window, *kind, geometry));
        }
        // Consume the pipelined geometry replies before adoption so no connection borrow
        // outlives the mutable adoption steps below.
        let mut ready = Vec::with_capacity(geometry_cookies.len());
        for (window, kind, geometry) in geometry_cookies {
            ready.push((
                window,
                kind,
                geometry.and_then(|cookie| cookie.reply().ok()),
            ));
        }
        // Docks and desktops adopt first, in root order (the stable sort keeps it). Managed clients
        // then follow the stacking the previous instance published, so the restored stacking holds.
        ready.sort_by_key(|(window, kind, _)| {
            adoption_key(
                matches!(kind, WindowKind::Normal | WindowKind::Utility),
                *window,
                &inherited.stacking,
            )
        });
        // Drain strut replies in the same order as `read_strut`: partial first, then legacy,
        // keeping the first error per window exactly as the serialized version would.
        let mut strut_results = Vec::with_capacity(strut_cookies.len());
        for (window, queued) in strut_cookies {
            let result = match queued {
                Ok((partial_cookie, legacy_cookie)) => match partial_cookie.reply() {
                    Ok(partial) => match legacy_cookie.reply() {
                        Ok(legacy) => Ok(resolve_strut(
                            partial.value32(),
                            legacy.value32(),
                            (
                                self.screen_rect.height.saturating_sub(1),
                                self.screen_rect.width.saturating_sub(1),
                            ),
                        )),
                        Err(error) => Err(error),
                    },
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            };
            strut_results.push((window, result));
        }
        let mut struts = strut_results.into_iter();
        for (window, kind, geometry) in ready {
            let outcome = match kind {
                WindowKind::Popup => {
                    self.popup_windows.insert(window);
                    self.conn
                        .map_window(window)
                        .map(|_| ())
                        .map_err(ReplyOrIdError::from)
                }
                WindowKind::Desktop => self
                    .map_unframed(window, StackMode::BELOW)
                    .map_err(ReplyOrIdError::from),
                WindowKind::Dock => match struts.next() {
                    Some((queued, Ok(strut))) => {
                        debug_assert_eq!(queued, window);
                        self.map_dock_with_strut(window, strut)
                    }
                    Some((queued, Err(error))) => {
                        debug_assert_eq!(queued, window);
                        Err(error.into())
                    }
                    None => self.map_dock(window),
                },
                WindowKind::Normal | WindowKind::Utility => {
                    let Some(geometry) = geometry else {
                        continue;
                    };
                    self.manage(window, &geometry, true, kind, !unmapped.contains(&window))
                        .and_then(|()| self.restore_adopted_state(window, iconic.contains(&window)))
                }
            };
            // A client destroyed after the tree query is skipped; the scan keeps going.
            match outcome {
                Ok(()) => {}
                Err(error) if is_destroyed_window_race(&error) => {}
                Err(error) => return Err(error),
            }
        }
        // Adopted clients now sit on the desktops they were on; the shell's desktop model reads that.
        // Adoption no longer goes through `move_to_workspace`, which used to set this mark.
        self.mark_workspaces();
        // Focus last, so the client that had it keeps it when it is still on this desktop and not
        // minimized. Any other case leaves focus to the normal fallback.
        if let Some(active) = inherited.active
            && self
                .clients
                .get(&active)
                .is_some_and(|state| !state.minimized && state.visible_on(self.current_workspace))
        {
            self.focus(active)?;
        }
        Ok(())
    }

    /// Puts an adopted client back where the previous instance left it: maximized from
    /// `_NET_WM_STATE`, and minimized when its `WM_STATE` is iconic. Desktop, sticky and fullscreen
    /// already applied in `manage`, from the `_NET_WM_DESKTOP` read before it was overwritten.
    fn restore_adopted_state(
        &mut self,
        window: Window,
        iconic: bool,
    ) -> Result<(), ReplyOrIdError> {
        let states = self.cached_net_wm_state(window)?;
        let wants_maximized = states.contains(&self.atoms.net_wm_state_maximized_vert)
            && states.contains(&self.atoms.net_wm_state_maximized_horz);
        if wants_maximized
            && self
                .clients
                .get(&window)
                .is_some_and(|state| state.is_floating() && !state.is_fullscreen())
        {
            self.commit_maximize(window)?;
        }
        // The same taskbar rule as `minimize`: without the running-window area a minimized client
        // would have no entry to restore it from.
        if iconic && crate::live_settings::taskbar_activities() {
            self.commit_minimize(window)?;
        }
        Ok(())
    }

    /// The `_NET_WM_WINDOW_TYPE` atoms `window` carries.
    pub(super) fn window_types(&self, window: Window) -> Result<Vec<Atom>, ReplyError> {
        let reply = self
            .conn
            .get_property(
                false,
                window,
                self.atoms.net_wm_window_type,
                AtomEnum::ATOM,
                0,
                16,
            )?
            .reply()?;
        Ok(reply.value32().map_or_else(Vec::new, Iterator::collect))
    }

    pub(super) fn window_kind(
        &self,
        window: Window,
        override_redirect: bool,
    ) -> Result<WindowKind, ReplyError> {
        Ok(classify(
            &self.atoms,
            &self.window_types(window)?,
            override_redirect,
        ))
    }

    /// Root children from bottom to top. A caller shares one cache across its docks, so the
    /// tree is queried at most once per restack.
    pub(super) fn root_stack<'a>(
        &self,
        cache: &'a std::cell::OnceCell<Option<Vec<Window>>>,
    ) -> Option<&'a [Window]> {
        cache
            .get_or_init(|| {
                self.conn
                    .query_tree(self.screen().root)
                    .ok()?
                    .reply()
                    .ok()
                    .map(|tree| tree.children)
            })
            .as_deref()
    }

    /// Finds, for each dock, the fullscreen frame that must stay above it. Struts alone cannot
    /// identify panels because a panel on an interior monitor edge has no root-edge strut. The
    /// geometry requests are sent together, so a restack waits once instead of once per dock.
    pub(super) fn dock_blockers(
        &self,
        docks: &[Window],
        raised: Option<Window>,
    ) -> Vec<(Window, Option<Window>)> {
        if !self.has_visible_fullscreen() {
            return docks.iter().map(|&dock| (dock, None)).collect();
        }
        let requests: Vec<_> = docks
            .iter()
            .map(|&dock| self.conn.get_geometry(dock).ok())
            .collect();
        let stack = std::cell::OnceCell::new();
        docks
            .iter()
            .zip(requests)
            .map(|(&dock, request)| {
                let blocker =
                    request
                        .and_then(|request| request.reply().ok())
                        .and_then(|geometry| {
                            let rect = Rect::new(
                                i32::from(geometry.x),
                                i32::from(geometry.y),
                                u32::from(geometry.width),
                                u32::from(geometry.height),
                            );
                            self.dock_fullscreen_blocker_at(rect, raised, &stack)
                        });
                (dock, blocker)
            })
            .collect()
    }

    pub(super) fn has_visible_fullscreen(&self) -> bool {
        self.clients
            .values()
            .any(|state| state.is_fullscreen() && state.visible_on(self.current_workspace))
    }

    pub(super) fn dock_fullscreen_blocker_at(
        &self,
        dock_rect: Rect,
        raised: Option<Window>,
        stack: &std::cell::OnceCell<Option<Vec<Window>>>,
    ) -> Option<Window> {
        let output_for = |rect| {
            self.output_for_rect(rect)
                .map_or(self.screen_rect, |output| output.geometry)
        };
        let raised_frame = raised
            .and_then(|client| self.clients.get(&client))
            .filter(|state| !state.is_fullscreen() && state.visible_on(self.current_workspace))
            .map(|state| (state.frame, state.outer));
        // A focus or fullscreen state change does not always raise the requesting client.
        // Check the actual root order only when a normal window could uncover this output.
        let mut blockers = self
            .clients
            .values()
            .filter(|state| state.is_fullscreen() && state.visible_on(self.current_workspace))
            .filter_map(|state| {
                let output = output_for(state.outer);
                let raised_rect = raised_frame.and_then(|(frame, rect)| {
                    if rect_overlap_area(rect, output) == 0 {
                        return None;
                    }
                    let order = self.root_stack(stack)?;
                    frame_is_above(order, frame, state.frame).then_some(rect)
                });
                dock_blocked_by_fullscreen(dock_rect, output, raised_rect).then_some(state.frame)
            });
        let first = blockers.next()?;
        let Some(second) = blockers.next() else {
            return Some(first);
        };
        // Place the dock below every fullscreen on this output, so removing one
        // fullscreen frame cannot expose the dock above another.
        let Some(order) = self.root_stack(stack) else {
            return Some(first);
        };
        std::iter::once(first)
            .chain(std::iter::once(second))
            .chain(blockers)
            .min_by_key(|frame| {
                order
                    .iter()
                    .position(|window| window == frame)
                    .unwrap_or(usize::MAX)
            })
    }

    /// Keep docks above the raised window on outputs without a fullscreen cover.
    pub(super) fn raise_docks_above_normal(
        &self,
        client: Window,
        frame: Window,
    ) -> Result<(), ReplyError> {
        self.raise_docks_for_placement(client, frame, Some(client))
    }

    /// `raised` names the frame actually raised by the caller, if any. A background
    /// fullscreen exit must not expose a dock over a different fullscreen window.
    pub(super) fn raise_docks_for_placement(
        &self,
        client: Window,
        frame: Window,
        raised: Option<Window>,
    ) -> Result<(), ReplyError> {
        if !self.clients.contains_key(&client) {
            return Ok(());
        }
        // Popups sit directly above the raised frame and below the docks restacked after them.
        // Bounded: a client mapping thousands of override-redirect windows must not multiply into
        // thousands of requests per focus; popups past the bound were stacked above at map time.
        for popup in self.popup_windows.iter().take(MAX_RESTACKED_POPUPS) {
            self.conn
                .configure_window(*popup, &dock_above_frame_aux(frame))?;
        }
        let docks: Vec<Window> = self.dock_struts.keys().copied().collect();
        for (dock, blocker) in self.dock_blockers(&docks, raised) {
            let aux = match blocker {
                Some(blocker) => dock_below_frame_aux(blocker),
                None => dock_above_frame_aux(frame),
            };
            self.conn.configure_window(dock, &aux)?;
        }
        self.raise_reveal_strips_for(raised)
    }

    /// Restacks eligible reveal strips above the taskbar on non-fullscreen outputs.
    pub(super) fn raise_reveal_strips(&self) -> Result<(), ReplyError> {
        self.raise_reveal_strips_for(self.active)
    }

    pub(super) fn raise_reveal_strips_for(&self, raised: Option<Window>) -> Result<(), ReplyError> {
        let docks = self
            .dock_struts
            .iter()
            .map(|(dock, strut)| (*dock, strut.iter().any(|&value| value != 0)));
        let strips = reveal_strip_windows(docks);
        for (strip, blocker) in self.dock_blockers(&strips, raised) {
            let aux = match blocker {
                Some(blocker) => dock_below_frame_aux(blocker),
                None => ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            };
            self.conn.configure_window(strip, &aux)?;
        }
        Ok(())
    }

    /// EWMH leaves splash placement to the client; the WM centres a splash window once before its
    /// first map: over its `WM_TRANSIENT_FOR` parent when that is a managed window, else on the
    /// work area. Other popup types keep their requested position.
    pub(super) fn centre_splash(&self, window: Window, types: &[Atom]) -> Result<(), ReplyError> {
        if !types.contains(&self.atoms.net_wm_window_type_splash) {
            return Ok(());
        }
        let geometry = self.conn.get_geometry(window)?.reply()?;
        let work = self.placement_work_area();
        let (w, h) = (i32::from(geometry.width), i32::from(geometry.height));
        // KWin centres a splash on its main window when it names one (placement.cpp,
        // placeOnMainWindow). A failed property read falls back to the work area.
        let parent = self
            .read_transient_for(window)
            .ok()
            .flatten()
            .and_then(|owner| self.clients.get(&owner))
            .map(|state| state.placement.current);
        let frame = match parent {
            // Clamp into the work area of the output holding the parent, as the transient path
            // does: the primary output's area would pull a splash over a secondary output back.
            Some(parent) => {
                let (cx, cy) = (
                    parent.x.saturating_add(parent.w / 2),
                    parent.y.saturating_add(parent.h / 2),
                );
                let parent_work = self
                    .output_for_point(cx, cy, Rect::new(cx, cy, 1, 1))
                    .map_or(work, |output| RootRect::from_legacy(output.work_area));
                super::transient_placement::centre_over_parent(parent, w, h, parent_work)
            }
            None => super::transient_placement::centre_over_parent(work, w, h, work),
        };
        self.conn
            .configure_window(window, &ConfigureWindowAux::new().x(frame.x).y(frame.y))?;
        Ok(())
    }

    pub(super) fn map_unframed(
        &self,
        window: Window,
        stack_mode: StackMode,
    ) -> Result<(), ReplyError> {
        self.conn.map_window(window)?;
        self.conn
            .configure_window(window, &ConfigureWindowAux::new().stack_mode(stack_mode))?;
        Ok(())
    }

    pub(super) fn map_dock(&mut self, window: Window) -> Result<(), ReplyOrIdError> {
        let strut = self.read_strut(window)?;
        self.map_dock_with_strut(window, strut)
    }

    /// Adoption half of `map_dock` for the startup scan, which already holds the strut.
    fn map_dock_with_strut(
        &mut self,
        window: Window,
        strut: [u32; 12],
    ) -> Result<(), ReplyOrIdError> {
        self.dock_struts.insert(window, strut);
        self.conn.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        )?;
        self.conn.map_window(window)?;
        let blocker = self
            .dock_blockers(&[window], self.active)
            .first()
            .and_then(|&(_, blocker)| blocker);
        let aux = match blocker {
            Some(frame) => dock_below_frame_aux(frame),
            None => ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        };
        self.conn.configure_window(window, &aux)?;
        self.changes.panels = true;
        self.mark_work_area();
        self.reconcile_work_area()?;
        self.publish_workspace_metadata()?;
        Ok(())
    }

    /// True when the client's `_NET_WM_STATE` property already asks for fullscreen.
    ///
    /// Reads through the per-client state cache: by this point in `manage`,
    /// `focus`/`update_demands_attention` (or `toggle_maximize`) has already read
    /// `_NET_WM_STATE`, so a raw `GetProperty` here was a second request for the same
    /// property. `cached_net_wm_state` reads once when the cache is still empty.
    pub(super) fn initial_state_fullscreen(&self, window: Window) -> Result<bool, ReplyError> {
        Ok(self
            .cached_net_wm_state(window)?
            .contains(&self.atoms.net_wm_state_fullscreen))
    }

    /// True when the client's `_NET_WM_STATE` property already asks for sticky (every desktop).
    /// Read through the same once-per-client cache as `initial_state_fullscreen`.
    pub(super) fn initial_state_sticky(&self, window: Window) -> Result<bool, ReplyError> {
        Ok(self
            .cached_net_wm_state(window)?
            .contains(&self.atoms.net_wm_state_sticky))
    }

    pub(super) fn read_strut(&self, window: Window) -> Result<[u32; 12], ReplyError> {
        // Both requests are sent before either reply is read: the legacy property is
        // only consulted when the partial one reserves nothing, but waiting for the
        // partial reply first would serialize two round trips.
        let partial_cookie = self.conn.get_property(
            false,
            window,
            self.atoms.net_wm_strut_partial,
            AtomEnum::CARDINAL,
            0,
            12,
        )?;
        let legacy_cookie = self.conn.get_property(
            false,
            window,
            self.atoms.net_wm_strut,
            AtomEnum::CARDINAL,
            0,
            4,
        )?;
        let partial = partial_cookie.reply()?;
        let legacy = legacy_cookie.reply()?;
        Ok(resolve_strut(
            partial.value32(),
            legacy.value32(),
            (
                self.screen_rect.height.saturating_sub(1),
                self.screen_rect.width.saturating_sub(1),
            ),
        ))
    }

    /// Best-effort teardown of a frame that never reached `registry.register`. Each request
    /// ignores its error: the windows may already be gone, and the caller returns the original
    /// failure. Order matters: the client leaves the save-set and returns to root before its
    /// frame is destroyed, so destroying the frame cannot take the client with it.
    fn abandon_unregistered_frame(
        &self,
        window: Window,
        frame: Window,
        saved: bool,
        reparent_from: Option<(i16, i16)>,
        children: &[u32],
    ) {
        if saved {
            let _ = self.conn.change_save_set(SetMode::DELETE, window);
        }
        if let Some((x, y)) = reparent_from {
            let _ = self
                .conn
                .ungrab_button(ButtonIndex::ANY, window, ModMask::ANY);
            let _ = self.conn.reparent_window(window, self.screen().root, x, y);
        }
        for xid in abandoned_frame_targets(frame, children) {
            let _ = self.conn.destroy_window(xid);
        }
    }

    pub(super) fn manage(
        &mut self,
        window: Window,
        geometry: &GetGeometryReply,
        adopt: bool,
        kind: WindowKind,
        was_mapped: bool,
    ) -> Result<(), ReplyOrIdError> {
        if self.clients.contains_key(&window) {
            self.conn.map_window(window)?;
            return Ok(());
        }
        // One root read seeds the lock cache; PropertyNotify keeps it current after that.
        if self.session_locked.is_none() {
            self.session_locked = Some(self.session_is_locked());
        }
        if kind == WindowKind::Popup {
            return Ok(());
        }
        if kind == WindowKind::Desktop {
            self.map_unframed(window, StackMode::BELOW)?;
            return Ok(());
        }
        if kind == WindowKind::Dock {
            self.map_dock(window)?;
            return Ok(());
        }

        // Initial-map order: read title/class/hints/icon/transient/type first.
        let title = self
            .read_title(window)
            .unwrap_or_else(|_| "Application".to_owned());
        let (wm_instance, wm_class) = self.wm_identity(window);
        let (icon, icon_fallback) = self.read_native_frame_icon(window);
        let transient_for = self.read_transient_for(window)?;
        // Read before any frame resource exists: a failed read must not leave one registered.
        let sticky = self.initial_state_sticky(window)?;
        // Focus-on-map hints: `_NET_WM_USER_TIME` veto and the startup-notification launch time.
        // Both reads are sent before either reply is awaited. Each keeps the semantics of its
        // helper (`read_first_cardinal`, `read_startup_id`): a failed request reads as absent, and
        // a startup id must be format 8 and UTF-8.
        let user_time_cookie = self.conn.get_property(
            false,
            window,
            self.atoms.net_wm_user_time,
            AtomEnum::ANY,
            0,
            1,
        );
        let startup_id_cookie = self.conn.get_property(
            false,
            window,
            self.atoms.net_startup_id,
            AtomEnum::ANY,
            0,
            256,
        );
        // Adoption only: the desktop the previous instance published. It is requested here, before
        // `set_client_workspace` overwrites `_NET_WM_DESKTOP` with this session's desktop.
        let desktop_cookie = adopt.then(|| {
            self.conn.get_property(
                false,
                window,
                self.atoms.net_wm_desktop,
                AtomEnum::CARDINAL,
                0,
                1,
            )
        });
        let user_time = user_time_cookie
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().and_then(|mut values| values.next()));
        let startup_time = startup_id_cookie
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .filter(|reply| reply.format == 8)
            .and_then(|reply| String::from_utf8(reply.value).ok())
            .and_then(|id| focus_guard::startup_id_time(&id));
        let saved_desktop = desktop_cookie
            .and_then(Result::ok)
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| typed_cardinal_first(&reply));
        // Left on every desktop by the previous instance: sticky, even if `_NET_WM_STATE` lost it.
        let sticky = sticky || saved_desktop == Some(super::workspace::NET_WM_DESKTOP_ALL);
        // A transient normal or utility window centres over its parent instead of the pointer/cascade policy.
        let centre_over = transient_for
            .filter(|_| !adopt && transient_placement::centres_over_parent(kind))
            .and_then(|owner| self.clients.get(&owner))
            .map(|parent| parent.placement.current);
        // Toolkits often name a hidden owner (Java, Wine, GTK group leaders) that is not a managed
        // client. Such a window has no parent to follow, so it takes the pointer's output like a
        // top-level window instead of falling back to the primary output.
        let parent_managed = transient_for.is_some_and(|owner| self.clients.contains_key(&owner));
        let hints = self.read_hints(window);
        let rule = self
            .window_config
            .borrow()
            .rule_for(&wm_class)
            .filter(|_| transient_for.is_none());
        // An adopted client keeps the desktop its previous instance published. The owner, rule and
        // current-desktop placement only apply to a client with no saved desktop.
        let workspace = saved_desktop
            .and_then(|value| desktop_index(value, self.workspace_count))
            .or_else(|| {
                transient_for
                    .and_then(|owner| self.clients.get(&owner).map(|state| state.workspace))
            })
            .or_else(|| {
                rule.as_ref()
                    .and_then(|rule| rule.workspace)
                    .and_then(|number| (number as usize).checked_sub(1))
                    .filter(|index| *index < self.workspace_count)
            })
            .unwrap_or(self.current_workspace);

        let screen = self.screen();
        let frame = self.conn.generate_id()?;
        let decoration = self.read_decoration(window, kind);
        let extents = self.extents_for_decoration(decoration);
        let work_root = self.work_root();
        let placement_work = self.placement_work_area();
        let output_rects = self.output_root_rects();
        let start = crate::client::placement_floating(RootRect::new(0, 0, 1, 1));
        let mut initial_req = GeometryRequest {
            reason: GeometryReason::InitialMap,
            start: PlacementSnapshot {
                mode: start.mode,
                rect: start.current,
            },
            pointer_delta: (0, 0),
            edges: crate::frame::model::ResizeEdges::none(),
            // An explicit ICCCM position keeps the whole-desktop clamp, so a client can still open
            // on any output. Other maps clamp into the placement output, never a withheld panel.
            work_area: if hints.position_specified {
                work_root
            } else {
                placement_work
            },
            outputs: &output_rects,
            hints,
            frame_extents: extents,
        };
        let origin = RootPoint::new(i32::from(geometry.x), i32::from(geometry.y));
        // A rule size wins; otherwise a plain window restores its remembered frame rect.
        let rule_size = rule.as_ref().and_then(|rule| rule.size);
        let size = rule_size.map_or(
            (
                u32::from(geometry.width).max(1),
                u32::from(geometry.height).max(1),
            ),
            |size| (size.width.unsigned_abs(), size.height.unsigned_abs()),
        );
        let rule_position = rule.as_ref().and_then(|rule| rule.position);
        // `output` selects that connector's work area; a missing connector falls back to the
        // primary output, then to the existing global work area, so manage never fails on a typo.
        let rule_output_work = rule
            .as_ref()
            .and_then(|rule| rule.output.as_deref())
            .map(|name| {
                self.output_work_areas
                    .iter()
                    .find(|output| output.output.0.as_str() == name)
                    .or_else(|| self.output_work_areas.iter().find(|output| output.primary))
                    .map_or(work_root, |output| RootRect::from_legacy(output.work_area))
            });
        if let Some(work_area) = rule_output_work
            && !hints.position_specified
        {
            initial_req.work_area = work_area;
        }
        let remembered = self.window_config.borrow().recall(&wm_class).filter(|_| {
            crate::frame::geometry::may_restore_remembered_frame(
                adopt,
                transient_for.is_some(),
                rule_size.is_some() || rule_position.is_some() || rule_output_work.is_some(),
                hints,
            )
        });
        // Resolve the pointer's output before restoring a remembered frame.
        // Explicit output/position rules and transient parents retain priority.
        let pointer = (rule_output_work.is_none()
            && rule_position.is_none()
            && crate::frame::geometry::can_place_near_pointer(
                adopt,
                matches!(kind, WindowKind::Normal | WindowKind::Utility),
                parent_managed,
                hints,
            ))
        .then(|| self.conn.query_pointer(screen.root).ok()?.reply().ok())
        .flatten()
        .filter(|reply| reply.same_screen)
        .map(|reply| RootPoint::new(i32::from(reply.root_x), i32::from(reply.root_y)));
        let pointer_work = pointer.map(|point| {
            self.output_for_point(point.x, point.y, Rect::new(point.x, point.y, 1, 1))
                .map_or(placement_work, |output| {
                    RootRect::from_legacy(output.work_area)
                })
        });
        let frame_rect = if let Some(position) = rule_position {
            // An explicit rule position is relative to the chosen output's work area origin,
            // or absolute when no `output` key resolved one. `fit_restore_rect` caps and slides
            // the rect fully into that work area, so a window is never placed offscreen.
            let (x, y) = rule_output_work.map_or((position.x, position.y), |work| {
                (
                    work.x.saturating_add(position.x),
                    work.y.saturating_add(position.y),
                )
            });
            let width = i32::try_from(size.0).unwrap_or(i32::MAX).max(1);
            let height = i32::try_from(size.1).unwrap_or(i32::MAX).max(1);
            let work = rule_output_work.unwrap_or_else(|| {
                let rect = Rect::new(x, y, size.0.max(1), size.1.max(1));
                RootRect::from_legacy(self.work_area_for_rect(rect))
            });
            crate::frame::geometry::fit_restore_rect(RootRect::new(x, y, width, height), work)
        } else if let Some(rect) = remembered {
            // A remembered rect restores like every other restore (`fit_restore_rect`): sized and
            // slid fully into the output it belongs to. The quarter-visible drag rule against the
            // whole-screen box left a rect parked in a gap between outputs on no output at all.
            let work = self.work_area_for_rect(rect);
            let frame = RootRect::from_legacy(rect);
            let work = RootRect::from_legacy(work);
            match pointer_work {
                Some(target) if target != work => {
                    crate::frame::geometry::relocate_remembered_frame(frame, work, target)
                }
                _ => crate::frame::geometry::fit_restore_rect(frame, work),
            }
        } else if let Some(parent) = centre_over {
            let base = crate::frame::geometry::plan_initial_map(&initial_req, origin, size).frame;
            let (cx, cy) = (
                parent.x.saturating_add(parent.w / 2),
                parent.y.saturating_add(parent.h / 2),
            );
            let work = self
                .output_for_point(cx, cy, Rect::new(cx, cy, 1, 1))
                .map_or(placement_work, |output| {
                    RootRect::from_legacy(output.work_area)
                });
            transient_placement::centre_over_parent(parent, base.w, base.h, work)
        } else if adopt {
            crate::frame::geometry::plan_adopt(origin, size, extents)
        } else {
            match (pointer, pointer_work) {
                (Some(point), Some(work_area)) => {
                    crate::frame::geometry::plan_initial_map_near_pointer(
                        &initial_req,
                        point,
                        work_area,
                        size,
                    )
                    .frame
                }
                _ => crate::frame::geometry::plan_initial_map(&initial_req, origin, size).frame,
            }
        };
        let outer = crate::client::root_to_rect(frame_rect);

        // Create frame with the same configurable contour as its titlebar.
        self.conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            frame,
            screen.root,
            clamp_i16(outer.x),
            clamp_i16(outer.y),
            clamp_u16(outer.width),
            clamp_u16(outer.height),
            self.config.frame_border,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .background_pixel(0x001c_1c1c)
                .border_pixel(crate::chrome::frame_border_pixel(&self.decoration_tokens))
                .event_mask(
                    EventMask::EXPOSURE
                        | EventMask::SUBSTRUCTURE_NOTIFY
                        | EventMask::SUBSTRUCTURE_REDIRECT,
                ),
        )?;
        if self.redirect_frames {
            // Before the first map: the frame's off-screen contents are valid from the start.
            use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
            if let Err(error) = self
                .conn
                .composite_redirect_window(frame, Redirect::AUTOMATIC)
            {
                self.abandon_unregistered_frame(window, frame, false, None, &[]);
                return Err(error.into());
            }
        }

        // Grab-server only for save-set/reparent/structural-configure.
        // Reparent offset + client configure from the lifecycle contract
        // (single geometry source); this owner performs the X calls.
        // Create real 12 InputOnly children (8 resize + title-drag + 3 controls).
        // Ids and placements are pure lifecycle computation, so they are built before the grab.
        let mut child_ids = [0; 12];
        for id in &mut child_ids {
            match self.conn.generate_id() {
                Ok(xid) => *id = xid,
                Err(error) => {
                    self.abandon_unregistered_frame(window, frame, false, None, &[]);
                    return Err(error);
                }
            }
        }
        // Single lifecycle transaction: ids + placements from lifecycle
        // policy; this owner only performs the X create/configure loop.
        let lifecycle_ids = lifecycle::LifecycleIds::new(window, frame, child_ids);
        let resources = lifecycle_ids.resources();
        let placements = lifecycle::input_child_placements(
            outer.width.max(1) as i32,
            outer.height.max(1) as i32,
            self.extents().titlebar_h,
            lifecycle_ids,
        );
        let (client_x, client_y, client_w, client_h) =
            lifecycle::client_configure(crate::client::rect_to_root(outer), extents);
        let (reparent_x, reparent_y) = lifecycle::reparent_offset(extents);

        // Ungrab on every path: a failed request inside the grabbed section must never leave the
        // X server grabbed, which freezes the whole screen until the WM exits.
        // Every failure from here until `registry.register` tears the unregistered frame down.
        let saved = std::cell::Cell::new(false);
        let reparented = std::cell::Cell::new(false);
        if let Err(error) = self.conn.grab_server() {
            self.abandon_unregistered_frame(window, frame, false, None, &child_ids);
            return Err(error.into());
        }
        let structural = (|| -> Result<(), ReplyOrIdError> {
            self.conn.change_save_set(SetMode::INSERT, window)?;
            saved.set(true);
            self.conn.reparent_window(
                window,
                frame,
                saturate_i16(reparent_x),
                saturate_i16(reparent_y),
            )?;
            reparented.set(true);
            self.conn.change_window_attributes(
                window,
                &ChangeWindowAttributesAux::new()
                    .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
            )?;
            // Observe the client's own shape writes: the WM installs the corner mask on the
            // client window (see `clear_frame_shape`), and a client that shapes itself must not
            // silently replace it.
            self.conn.shape_select_input(window, true)?;
            // Click-to-focus: a sync passive grab sees presses inside the client area;
            // handle_client_press focuses and then replays the press to the client. Only buttons
            // 1-3 carry focus or drag semantics. Wheel presses (4-7) are left to flow straight to
            // the window under the pointer, without freezing the pointer or focusing the client
            // (#538, KWin forwards wheel to the surface under the pointer without focus change).
            for button in [ButtonIndex::M1, ButtonIndex::M2, ButtonIndex::M3] {
                self.conn.grab_button(
                    false,
                    window,
                    EventMask::BUTTON_PRESS,
                    GrabMode::SYNC,
                    GrabMode::ASYNC,
                    x11rb::NONE,
                    x11rb::NONE,
                    button,
                    ModMask::ANY,
                )?;
            }
            self.conn.configure_window(
                window,
                &ConfigureWindowAux::new()
                    .x(client_x)
                    .y(client_y)
                    .width(client_w)
                    .height(client_h)
                    .border_width(0),
            )?;
            for placement in &placements {
                self.conn.create_window(
                    COPY_DEPTH_FROM_PARENT,
                    placement.xid,
                    frame,
                    saturate_i16(placement.x),
                    saturate_i16(placement.y),
                    saturate_u16(placement.w),
                    saturate_u16(placement.h),
                    0,
                    WindowClass::INPUT_ONLY,
                    0,
                    &CreateWindowAux::new().event_mask(EventMask::from(INPUT_CHILD_EVENT_MASK)),
                )?;
            }
            // Later siblings stack above earlier ones. Raise the 8 resize children above the
            // title-drag so the corner grips win their squares over the titlebar body, then raise
            // the 3 controls above everything: a button is hit before any corner that overlaps it
            // (the top-right corner square sits under Close), matching `frame_region_at`.
            for placement in placements[..8].iter().chain(&placements[9..]) {
                self.conn.configure_window(
                    placement.xid,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                )?;
            }
            Ok(())
        })();
        let ungrab = self.conn.ungrab_server();
        let flushed = self.conn.flush();
        let outcome = ungrab
            .map(|_| ())
            .map_err(ReplyOrIdError::from)
            .and(flushed.map_err(ReplyOrIdError::from))
            .and(structural);
        if let Err(error) = outcome {
            let origin = reparented.get().then_some((geometry.x, geometry.y));
            self.abandon_unregistered_frame(window, frame, saved.get(), origin, &child_ids);
            return Err(error);
        }

        // Insert FrameResources + ManagedClient.
        let _ = self.registry.register(resources);
        let title_width = flamewm_render_x11::external_text_measure(&title, 12.0)
            .0
            .round() as i32;
        let client = ManagedClient {
            client: window,
            frame,
            placement: crate::client::placement_floating(crate::client::rect_to_root(outer)),
            snap_resize: None,
            hints,
            outer,
            workspace,
            title: title.into(),
            title_text_width: title_width,
            icon,
            icon_fallback,
            icon_request_token: self.next_client_lifetime,
            catalog_icon_key: None,
            wm_instance: wm_instance.into(),
            wm_class: wm_class.into(),
            transient_for,
            minimized: false,
            sticky,
            urgency_attention: false,
            // ReparentWindow emits UnmapNotify only for a window that was mapped; an unmapped
            // MapRequest adoption must not leave a stale count to swallow the first real unmap.
            ignore_unmap: u8::from(was_mapped),
            // Initialized Unmapped; every later change goes through
            // `window_ops::set_frame_mapped`.
            frame_map: FrameMap::Unmapped,
            kind,
            hover_control: None,
            decoration,
            shaped: None,
            client_shape: None,
            input_layout: None,
            notified: std::cell::Cell::new(None),
            protocols: std::cell::RefCell::new(None),
            input_hint: std::cell::Cell::new(None),
            frame_configured: None,
            unredirected: false,
            opaque_verdict: None,
            home: None,
        };
        self.frame_to_client.insert(frame, window);
        for xid in resources.children() {
            self.frame_to_client.insert(xid, window);
        }
        self.clients.insert(window, client);
        self.xres.request(window);
        if rule
            .as_ref()
            .is_some_and(|rule| rule.floating == Some(false) || rule.maximized == Some(true))
        {
            self.toggle_maximize(window)?;
        }
        self.next_client_lifetime = self.next_client_lifetime.saturating_add(1);
        self.chrome_runtimes
            .insert(window, chrome_runtime::ChromeRuntime::new());
        if self
            .clients
            .get(&window)
            .is_some_and(|client| client.icon.is_none())
        {
            self.request_catalog_icon(window);
        }
        self.managed_order.push(window);
        let controller = self.controller_for(window).unwrap_or_else(|| {
            ControllerState::new(
                window,
                self.screen().root,
                crate::client::placement_floating(crate::client::rect_to_root(outer)),
                self.work_root(),
                hints,
                extents,
            )
            .with_title_double_click(self.config.title_double_click)
            .with_screen_rect(crate::client::rect_to_root(Rect::new(
                self.screen_rect.x,
                self.screen_rect.y,
                self.screen_rect.width,
                self.screen_rect.height,
            )))
        });
        self.sessions.insert(window, controller);

        self.set_frame_extents(window)?;
        self.set_client_workspace(window, workspace)?;
        self.set_wm_state(window, WM_STATE_NORMAL)?;
        self.publish_allowed_actions(window)?;

        // Retarget + paint chrome + shape + cursors.
        self.paint_chrome(window)?;
        let _ = self
            .renderer
            .as_ref()
            .map(|renderer| renderer.borrow().flush());
        let floating = self
            .clients
            .get(&window)
            .is_some_and(super::super::client::ManagedClient::has_rounded_frame);
        self.clear_frame_shape(frame, outer, floating)?;
        self.bind_child_cursors(window);

        // Map client + input children + frame (renderer flush above). A window whose desktop is
        // not the current one keeps its frame unmapped (`apply_workspace_visibility` shows it
        // later). It never maps onto this desktop, and it never switches desktops to reach it.
        let visible_here = self
            .clients
            .get(&window)
            .is_some_and(|state| state.visible_on(self.current_workspace));
        self.conn.map_window(window)?;
        for xid in resources.children() {
            if input_child_mapped(
                decoration,
                resources.region_of(xid),
                crate::live_settings::titlebars(),
                self.clients
                    .get(&window)
                    .is_some_and(crate::client::ManagedClient::is_fullscreen),
                self.clients
                    .get(&window)
                    .is_some_and(crate::client::ManagedClient::is_maximized),
            ) {
                self.conn.map_window(xid)?;
            }
        }
        if visible_here {
            self.conn.map_window(frame)?;
            if let Some(state) = self.clients.get_mut(&window) {
                set_frame_mapped(state, true, FrameMapReason::MapRequested);
            }
        }
        self.mark_windows();
        self.request_client_list_publish();
        let recent_input = self.focus_guard.recent_input(std::time::Instant::now());
        if visible_here
            && focus_guard::map_focus_allowed(
                recent_input,
                self.active.is_some(),
                focus_guard::is_transient_of_active(transient_for, self.active),
                user_time,
                startup_time,
                self.focus_guard.last_input_x_time(),
            )
        {
            self.focus(window)?;
        } else {
            self.update_demands_attention(window, |_| true)?;
        }
        // EWMH: a client may request fullscreen before mapping; honor it at manage time.
        if self.initial_state_fullscreen(window)? {
            self.set_fullscreen(window, true)?;
        }
        self.raise_docks_above_normal(window, frame)?;
        // Window-open effect: only a new, non-adopted normal top-level. It starts on a later
        // Expose, so arming never delays the map or the focus above.
        if !adopt && kind == WindowKind::Normal && self.animator.wants(Effect::Open) {
            self.open_gate.arm(window);
        }
        Ok(())
    }

    /// Most recently used window that can take focus after `excluding` leaves or is minimized:
    /// a normal, unminimized client visible on the current workspace.
    pub(super) fn next_focus_candidate(&self, excluding: Window) -> Option<Window> {
        pick_focus_candidate(self.mru.order().iter().copied(), excluding, |window| {
            self.clients.get(&window).map(|state| FocusCandidate {
                kind: state.kind,
                minimized: state.minimized,
                visible: state.visible_on(self.current_workspace),
            })
        })
    }

    pub(super) fn unmanage(
        &mut self,
        window: Window,
        restore_to_root: bool,
    ) -> Result<(), ReplyError> {
        // A race error from the teardown requests below must not skip the bookkeeping: the
        // `DestroyNotify` is the only cleanup chance, so the first error is reported last.
        let mut first_error: Option<ReplyError> = None;
        if let Err(error) = self.end_keyboard_grab(Some(window)) {
            first_error.get_or_insert(error);
        }
        // Remember the normal (non-snapped, non-maximized) frame for the next window of this app.
        // A transient (dialog) shares its app's WM_CLASS, so its frame must not overwrite the
        // main window's memory; `recall` never restores a transient from it either.
        if let Some(client) = self
            .clients
            .get(&window)
            .filter(|c| c.transient_for.is_none())
        {
            let rect = client.placement.floating_restore.to_legacy();
            self.window_config.borrow_mut().remember(
                &client.wm_class,
                rect,
                std::time::Instant::now(),
            );
        }
        self.snap_preview.hide(self.conn);
        // The client is leaving: drop its flight and overlay without applying an end state. A
        // running close keeps its afterimage, which finishes on its own timeline.
        if !animation::survives_unmanage(self.animator.running(window)) {
            self.animator.cancel(window);
            self.overlays.remove(&window);
        }
        // Through `release_linger` so the frozen frame anchor is dropped with the hold, not left
        // in the global table until the next pump happens to find the client gone.
        self.release_linger(window, "unmanaged");
        self.pings.forget(window);
        self.stack_layers.remove(&window);
        self.outline_overlays.remove(&window);
        // A deferred titlebar paint for a dead window has nothing left to paint.
        if self.chrome_deferred == Some(window) {
            self.chrome_deferred = None;
        }
        self.release_damage_watch(window);
        self.switcher_thumbs.forget(window);
        self.release_switcher_damage_for(window);
        self.minimized_captures.remove(window);
        self.open_gate.clear(window);
        // Abort any in-progress interaction through the reducer so session
        // teardown, ungrab, and snap-preview hide stay in one owner. Runs
        // before `clients.remove` because `controller_for` reads it.
        let mut interaction_aborted = false;
        if let Some(controller) = self.controller_for(window)
            && !controller.session.is_idle()
        {
            interaction_aborted = true;
            let (next, commit) = interaction::step(&controller, FrameEvent::Cancel);
            self.store_controller(window, &next);
            if let Err(error) = self.execute_effects(window, &commit) {
                first_error.get_or_insert(error);
            }
        }
        // A bypassed frame goes back under redirection before its record and frame are dropped.
        self.restore_frame_redirect(window);
        let Some(client) = self.clients.remove(&window) else {
            // Never managed (or already torn down): a session seeded before manage must not outlive it.
            self.sessions.remove(&window);
            return first_error.map_or(Ok(()), Err);
        };
        self.xres.forget(window);
        self.deferred_icon_jobs.remove(&window);
        self.frame_extents_published.remove(&window);
        self.net_wm_state_cache.borrow_mut().remove(&window);
        self.net_wm_window_type_cache.borrow_mut().remove(&window);
        self.decoration_hints_cache.borrow_mut().remove(&window);
        for requesters in self.icon_requests.values_mut() {
            requesters.retain(|(id, _)| *id != window);
        }
        self.icon_requests
            .retain(|_, requesters| !requesters.is_empty());
        self.managed_order.retain(|managed| *managed != window);
        self.frame_to_client.remove(&client.frame);
        self.chrome_runtimes.remove(&window);
        self.client_edges.remove(&window);
        // A dead window must not hold a bounded focus-history slot: the MRU is only pruned when
        // the switcher opens, so a destroyed id would otherwise push a live window out of it.
        self.mru.prune(|known| known != window);
        let removed = self.registry.remove_client(window);
        if let Some(renderer) = self.renderer.as_ref() {
            let mut renderer = renderer.borrow_mut();
            for xid in removed.iter().copied().chain(std::iter::once(client.frame)) {
                renderer.forget_cursor(u64::from(xid));
            }
        }
        for xid in &removed {
            let _ = self.conn.destroy_window(*xid);
            self.frame_to_client.remove(xid);
        }
        self.release_pointer();
        // The pointer is already released above: clear the aborted session's gates
        // through the shared cleanup without a second ungrab.
        if interaction_aborted {
            self.end_interaction_session(window, false);
        }
        self.sessions.remove(&window);
        // A pending edge dwell or resize probe for this client must not outlive it: the dwell
        // deadline would wake the loop for a window that no longer exists.
        if self
            .edge_drag
            .as_ref()
            .is_some_and(|pending| pending.client == window)
        {
            self.edge_drag = None;
        }
        if self
            .resize_probe
            .as_ref()
            .is_some_and(|probe| probe.client == window)
        {
            self.resize_probe = None;
        }
        let was_active = self.active == Some(window);
        if was_active {
            self.active = None;
        }
        // A dead window must not stay a workspace's remembered focus: its XID can be reused.
        for slot in &mut self.workspace_focus {
            if *slot == Some(window) {
                *slot = None;
            }
        }
        if self.rounded_clients.remove(&window) && restore_to_root {
            // A client handed back to the root outlives the WM: the corner mask installed by
            // `clear_frame_shape` must not keep its own corners transparent. A `None` source
            // mask resets the bounding shape to the window's default (unshaped).
            let _ = self.conn.shape_mask(
                x11rb::protocol::shape::SO::SET,
                x11rb::protocol::shape::SK::BOUNDING,
                window,
                0,
                0,
                x11rb::NONE,
            );
        }
        if restore_to_root {
            let _ = self.conn.grab_server();
            let _ = self.conn.change_save_set(SetMode::DELETE, window);
            // The click-to-focus sync grab from `manage` outlives this record on a window that
            // stays alive. Release it before the window leaves the WM; a later unmanaged map
            // (popup, dock) would otherwise freeze the pointer on its first press, since nothing
            // replays it.
            let _ = self
                .conn
                .ungrab_button(ButtonIndex::ANY, window, ModMask::ANY);
            let _ = self.conn.reparent_window(
                window,
                self.screen().root,
                clamp_i16(client.outer.x),
                clamp_i16(client.outer.y),
            );
            let _ = self.conn.ungrab_server();
        }
        let _ = self.conn.destroy_window(client.frame);
        let _ = self.set_wm_state(window, WM_STATE_WITHDRAWN);
        self.mark_windows();
        self.request_client_list_publish();
        if let Err(error) = self.publish_active() {
            first_error.get_or_insert(error);
        }
        // Closing the focused window hands focus to the most recently used normal window that is
        // still visible here, as `focus_monitor` does; otherwise input would stay on the root
        // until the next click. Hover-focus modes are unaffected: this only runs on a close.
        if was_active
            && let Some(next) = self.next_focus_candidate(window)
            && let Err(error) = self.focus(next)
        {
            first_error.get_or_insert(error);
        }
        first_error.map_or(Ok(()), Err)
    }
}

/// The managed-window properties that qualify a client as the next focus target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FocusCandidate {
    kind: WindowKind,
    minimized: bool,
    visible: bool,
}

/// MRU walk shared by `unmanage` and `commit_minimize`: the first client that is normal,
/// not minimized and visible on the current workspace, skipping `excluding`.
fn pick_focus_candidate(
    order: impl IntoIterator<Item = Window>,
    excluding: Window,
    candidate: impl Fn(Window) -> Option<FocusCandidate>,
) -> Option<Window> {
    order.into_iter().find(|&window| {
        window != excluding
            && candidate(window).is_some_and(|state| {
                state.kind == WindowKind::Normal && !state.minimized && state.visible
            })
    })
}

/// Resolves a dock strut from the `_NET_WM_STRUT_PARTIAL` and legacy `_NET_WM_STRUT`
/// values: the partial property wins whenever it reserves anything, otherwise the
/// legacy left/top/right/bottom are used, and the per-edge end coordinates fall back
/// to the screen edges. `screen` is `(height, width)`, already reduced by one.
fn resolve_strut<P, L>(partial: Option<P>, legacy: Option<L>, screen: (u32, u32)) -> [u32; 12]
where
    P: Iterator<Item = u32>,
    L: Iterator<Item = u32>,
{
    let mut result = [0u32; 12];
    if let Some(values) = partial {
        for (slot, value) in result.iter_mut().zip(values) {
            *slot = value;
        }
        if result != [0; 12] {
            return result;
        }
    }
    if let Some(values) = legacy {
        for (slot, value) in result.iter_mut().take(4).zip(values) {
            *slot = value;
        }
    }
    let (h, w) = screen;
    result[4..].copy_from_slice(&[0, h, 0, h, 0, w, 0, w]);
    result
}

/// Windows an unregistered frame must destroy, in order: its child windows, then the frame.
/// Zero ids were never allocated and are skipped.
fn abandoned_frame_targets(frame: Window, children: &[u32]) -> Vec<Window> {
    children
        .iter()
        .copied()
        .filter(|&xid| xid != 0)
        .chain(std::iter::once(frame))
        .collect()
}

/// Saturating X11 `i16` coordinate: out-of-range values clamp to the nearest bound.
fn saturate_i16(value: i32) -> i16 {
    i16::try_from(value).unwrap_or(if value < 0 { i16::MIN } else { i16::MAX })
}

/// Saturating X11 `u16` extent: never zero, clamped to `u16::MAX`.
fn saturate_u16(value: u32) -> u16 {
    u16::try_from(value.max(1)).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::{
        FocusCandidate, WindowKind, abandoned_frame_targets, pick_focus_candidate, resolve_strut,
        saturate_i16, saturate_u16,
    };

    #[test]
    fn saturating_x11_geometry_clamps_instead_of_wrapping() {
        assert_eq!(saturate_i16(-7), -7);
        assert_eq!(saturate_i16(i32::from(i16::MAX) + 1), i16::MAX);
        assert_eq!(saturate_i16(i32::MIN), i16::MIN);
        assert_eq!(saturate_u16(0), 1);
        assert_eq!(saturate_u16(70_000), u16::MAX);
        assert_eq!(saturate_u16(640), 640);
    }

    #[test]
    fn focus_candidate_walk_skips_ineligible_and_keeps_mru_order() {
        let normal = |minimized, visible| FocusCandidate {
            kind: WindowKind::Normal,
            minimized,
            visible,
        };
        // (window, candidate) table: minimized, other-workspace, non-Normal and absent entries
        // must all be skipped while the first normal, visible, unminimized window wins.
        let candidates: [(u32, Option<FocusCandidate>); 6] = [
            (10, Some(normal(false, true))),
            (20, Some(normal(true, true))),
            (30, Some(normal(false, false))),
            (
                40,
                Some(FocusCandidate {
                    kind: WindowKind::Dock,
                    minimized: false,
                    visible: true,
                }),
            ),
            (50, None),
            (60, Some(normal(false, true))),
        ];
        let lookup = |window: u32| {
            candidates
                .iter()
                .find(|(id, _)| *id == window)
                .and_then(|(_, state)| *state)
        };
        let order: Vec<u32> = candidates.iter().map(|(id, _)| *id).collect();
        assert_eq!(pick_focus_candidate(order.clone(), 0, lookup), Some(10));
        assert_eq!(pick_focus_candidate(order.clone(), 10, lookup), Some(60));
        assert_eq!(pick_focus_candidate(order, 60, lookup), Some(10));
        assert_eq!(
            pick_focus_candidate(vec![20u32, 30, 40, 50], 0, lookup),
            None
        );
    }

    #[test]
    fn abandoned_frame_destroys_real_children_then_frame() {
        assert_eq!(abandoned_frame_targets(9, &[0, 3, 0, 4]), vec![3, 4, 9]);
        assert_eq!(abandoned_frame_targets(9, &[]), vec![9]);
    }

    #[test]
    fn partial_strut_wins_over_legacy_when_it_reserves_space() {
        let partial = [5, 6, 7, 8, 0, 99, 0, 99, 0, 99, 0, 99];
        let legacy = [1, 2, 3, 4];
        assert_eq!(
            resolve_strut(
                Some(partial.into_iter()),
                Some(legacy.into_iter()),
                (1079, 1919)
            ),
            partial
        );
    }

    #[test]
    fn zero_partial_falls_back_to_legacy_with_screen_edges() {
        let partial = [0u32; 12];
        let legacy = [1, 2, 3, 4];
        assert_eq!(
            resolve_strut(
                Some(partial.into_iter()),
                Some(legacy.into_iter()),
                (1079, 1919)
            ),
            [1, 2, 3, 4, 0, 1079, 0, 1079, 0, 1919, 0, 1919]
        );
    }

    #[test]
    fn missing_partial_uses_legacy() {
        assert_eq!(
            resolve_strut(
                None::<std::vec::IntoIter<u32>>,
                Some([9u32, 8, 7, 6].into_iter()),
                (10, 20)
            ),
            [9, 8, 7, 6, 0, 10, 0, 10, 0, 20, 0, 20]
        );
    }
}
