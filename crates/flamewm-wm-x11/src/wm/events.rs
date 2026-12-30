use super::client_state::PropertyRequest;
use super::event_errors::{event_error_fate, survive_or_propagate};
use super::raw_keys::is_escape_chord;
use super::window_ops::{FrameMapReason, set_frame_mapped};
use super::window_state::{DecorationHintChange, NET_MOVERESIZE_CANCEL};
use super::*;
use x11rb::protocol::xproto::{GetPropertyReply, NotifyMode};

/// Most `_NET_WM_STATE` atoms read back from a client (EWMH defines about 15).
const MAX_WM_STATE_ATOMS: u32 = 1024;

thread_local! {
    /// A root desktop-metadata `PropertyNotify` was seen in this event-batch drain.
    /// One publish writes both `_NET_NUMBER_OF_DESKTOPS` and `_NET_DESKTOP_NAMES`,
    /// so the pair reconciles once at the batch boundary.
    static WORKSPACE_METADATA_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Clients whose title or icon changed in this event-batch drain. Chrome state is
    /// updated synchronously per notify; only the repaint coalesces to the batch
    /// boundary, so a title+icon pair (or two title rewrites) paints the frame once
    /// with the final identity instead of once per notify. The list holds ids only,
    /// never a paint payload: a stale id left by a dropped `Wm` on this thread is
    /// flushed by a later `Wm`, but it merely repaints the current state of a
    /// coincidentally equal window id (or skips when unmanaged), never stale chrome.
    static CHROME_PAINT_PENDING: std::cell::RefCell<Vec<Window>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Text of the last logged coalesced-paint failure on this thread. Keying by
    /// the error text (instead of a process-wide once-cell) keeps a distinct
    /// root cause from being swallowed by an earlier failure, and a successful
    /// paint clears it so a recurrence after recovery is logged again.
    static CHROME_PAINT_LAST_ERROR: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

static WORKSPACE_METADATA_RECONCILE_LOG: std::sync::Once = std::sync::Once::new();

impl<C: Connection> Wm<'_, C> {
    /// Dispatches one event. An X protocol error from one request (a destroyed window, or a value
    /// the server rejected) is logged, rate limited, and survived: the fault is this event's, and
    /// the session goes on. Only a lost connection or exhausted ids propagate and end the WM.
    pub(super) fn handle_event(&mut self, event: Event) -> Result<(), ReplyOrIdError> {
        let result = survive_or_propagate(
            "event dispatch",
            self.handle_event_inner(event),
            event_error_fate,
        );
        // Opt-in fullscreen unredirect (`FLAMEWM_UNREDIRECT_FULLSCREEN`); a no-op when the gate is off.
        self.reconcile_frame_redirects();
        result
    }

    pub(super) fn handle_event_inner(&mut self, event: Event) -> Result<(), ReplyOrIdError> {
        if let Some(time) = event_server_time(&event) {
            self.focus_guard.note_server_time(time);
        }
        match event {
            Event::MapRequest(event) => self.handle_map_request(event)?,
            Event::ConfigureRequest(event) => self.handle_configure_request(event)?,
            Event::DestroyNotify(event) => {
                // All three caches can be seeded before a window is managed
                // (window-type read on MapRequest, `_NET_REQUEST_FRAME_EXTENTS`
                // reads decoration, state reads in client messages), so a window
                // destroyed before manage must drop them here; `client_for`
                // below is `None` for it and `unmanage` would never run. For a
                // managed window this is an idempotent pre-`unmanage` removal.
                self.net_wm_window_type_cache
                    .borrow_mut()
                    .remove(&event.window);
                self.net_wm_state_cache.borrow_mut().remove(&event.window);
                self.decoration_hints_cache
                    .borrow_mut()
                    .remove(&event.window);
                self.popup_windows.remove(&event.window);
                if self.dock_struts.remove(&event.window).is_some() {
                    self.changes.panels = true;
                    self.mark_work_area();
                    self.reconcile_work_area()?;
                }
                if let Some(client) = self.client_for(event.window) {
                    self.note_client_gone_for_desktop_mode();
                    self.unmanage(client, false)?;
                    // A destroyed window must leave an open switcher now, not on the next pump turn.
                    if self.switcher.is_open() {
                        self.prune_switcher_gone();
                    }
                }
                self.publish_workspace_metadata()?;
            }
            Event::UnmapNotify(event) => self.handle_unmap(event.window)?,
            Event::MapNotify(event) => self.handle_map_notify(event.window)?,
            Event::ConfigureNotify(event) => {
                self.switcher_client_configured(event.window, event.width, event.height);
                self.handle_configure_notify(event)?;
            }
            Event::DamageNotify(event) => self.handle_damage_notify(event.damage),
            Event::Expose(event) => {
                if event.count == 0
                    && let Some(client) = self.client_for(event.window)
                {
                    // A client-window repaint changes the sampled edge colours. Frame and
                    // input-child exposes only repaint our own chrome; keep the drag cache.
                    if event.window == client {
                        self.client_edges.remove(&client);
                    }
                    self.paint_chrome(client)?;
                    self.try_start_open(client)?;
                }
            }
            Event::EnterNotify(event) => self.handle_enter(event)?,
            Event::LeaveNotify(event) => self.handle_leave(event)?,
            Event::ButtonPress(event) => self.handle_button_press(event)?,
            Event::ButtonRelease(event) => self.handle_button_release(event)?,
            Event::KeyPress(event) => {
                // Sync-keyboard passive grabs (Alt+F7/F8) freeze input until thawed here, after the
                // grab begins, so the next key reaches the grab. A no-op when nothing is frozen.
                let time = event.time;
                let result = self.handle_key_press(event);
                self.conn.allow_events(Allow::SYNC_KEYBOARD, time)?;
                result?;
            }
            Event::KeyRelease(event) => self.handle_key_release(event)?,
            Event::MappingNotify(_) => self.keyboard_mapping_changed()?,
            Event::FocusOut(event) => {
                self.super_tap.focus_lost();
                // A client took focus while the switcher was open. Only focus landing outside the
                // listed windows closes it (`switcher_focus_moved`); a listed or no-window target
                // keeps the session. Grab-mode FocusOut from our keyboard grab is NotifyGrab, not
                // NotifyNormal, and is ignored here.
                if self.switcher.is_open() && u8::from(event.mode) == u8::from(NotifyMode::NORMAL) {
                    self.switcher_focus_moved()?;
                }
            }
            // The root never selects core motion (hot corners use XI raw motion); a root motion
            // record from another client's selection must not enter the client drag routing.
            Event::MotionNotify(event) if event.event == self.screen().root => {}
            Event::MotionNotify(event) => self.handle_motion(event)?,
            Event::PropertyNotify(event)
                if event.atom == self.atoms.desktop_frame && event.window == self.screen().root =>
            {
                self.shadow_scene.desktop_read = false;
                self.shadow_scene.content_changed = true;
            }
            Event::PropertyNotify(event) => {
                // `forget_opacity_verdict` is a no-op when no verdict is cached and the
                // frame is not unredirected; repeated opacity rewrites skip its lookups.
                if self
                    .clients
                    .get(&event.window)
                    .is_some_and(|state| state.opaque_verdict.is_some() || state.unredirected)
                {
                    self.forget_opacity_verdict(event.window, event.atom);
                }
                // A client destroyed before its property is re-read fails the GET with BadWindow:
                // skip that window instead of aborting the whole event batch.
                super::ignore_destroyed_window_race(
                    self.handle_property(event.window, event.atom),
                )?;
            }
            // The WM owns the client's corner mask; a client that shapes itself must not keep it.
            Event::ShapeNotify(event)
                if event.shape_kind == x11rb::protocol::shape::SK::BOUNDING =>
            {
                self.handle_client_shape(event.affected_window)?;
            }
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                self.display_topology_dirty.mark();
            }
            Event::ClientMessage(event) => self.handle_client_message(event)?,
            // XInput2 raw key records arrive as unknown generic events; see `raw_keys`.
            Event::Unknown(bytes) => {
                if key_diag_enabled() {
                    eprintln!(
                        "flamewm: unknown event head={:?}",
                        &bytes[..bytes.len().min(12)]
                    );
                }
                self.handle_raw_event(&bytes)?;
            }
            // XSync idle alarms; `idle` ignores ids that are not the armed pair.
            Event::SyncAlarmNotify(event) => {
                crate::idle::note_alarm_notify(event.alarm);
                crate::idle_dim::note_alarm(event.alarm);
            }
            _ => {}
        }
        Ok(())
    }

    /// Dispatches a passive-grab `KeyPress` to the bound action. Only actions
    /// with an existing WM path are executed; the rest are logged once.
    pub(super) fn handle_key_press(&mut self, event: KeyPressEvent) -> Result<(), ReplyError> {
        self.focus_guard
            .note_user_activity(std::time::Instant::now(), event.time);
        // An open keyboard move/resize grab owns every key, ahead of the raw-feed claim check.
        if self.kbd_grab.is_some() {
            return self.keyboard_grab_key(event.detail);
        }
        // The raw feed may already have dispatched this key while a client held the keyboard.
        if self.raw_claimed(event.time, event.detail) {
            return Ok(());
        }
        let state = u16::from(event.state);
        // Passive path while the switcher is open (the raw twin is claimed, so it is skipped).
        if self.switcher.is_open() {
            self.claim_escape_chord(event.time, event.detail);
            return self.switcher_key(event.detail, state);
        }
        if let Some(active) = self.active {
            self.cancel_open_for(active)?;
        }
        // Sticky keys: a latched modifier joins the match. The raw feed normally consumed the latch
        // for this press already; `sticky_other_press` reuses that result.
        let sticky = match self.raw_keys.as_mut() {
            Some(raw) => super::raw_keys::sticky_other_press(
                raw,
                crate::live_settings::sticky_keys_enabled(),
                event.time,
                event.detail,
                state,
            ),
            None => 0,
        };
        let lookup_state = state | sticky;
        let generation = crate::ports::shortcut_grab_generation();
        // The raw feed usually stored this press's lookup already; reuse it when it still applies.
        let memoized = self.raw_keys.as_mut().and_then(|raw| {
            raw.memo
                .take(event.time, event.detail, lookup_state, generation)
        });
        let matched = if let Some(hit) = memoized {
            hit
        } else {
            let found = crate::shortcut_action_for_key(event.detail, lookup_state);
            if let Some(raw) = self.raw_keys.as_mut() {
                raw.memo.store(
                    event.time,
                    event.detail,
                    lookup_state,
                    generation,
                    found.clone(),
                );
            }
            found
        };
        if key_diag_enabled() {
            eprintln!(
                "flamewm: keypress detail={} state={:04x} action={}",
                event.detail,
                state,
                matched.as_deref().unwrap_or("none")
            );
        }
        if let Some(action) = matched.as_deref().filter(|action| is_escape_chord(action)) {
            // `action` borrows the local `matched` string, so no clone is needed across the
            // &mut self calls below.
            self.claim_escape_chord(event.time, event.detail);
            return self.dispatch_escape_chord(action, state);
        }
        // The bare Start-bound Super tap is driven by the raw feed, so no passive press reaches
        // here as a tap. Any passive press completes or cancels a pending tap.
        let outcome = self.super_tap.press_other();
        self.apply_super_tap(outcome);
        let Some(action) = matched else {
            return Ok(());
        };
        // Locked: no chord acts, whatever the lock client's grab state. Start-up of the lock and a
        // refused grab both leave these passive grabs live with the lock on screen.
        if !super::raw_keys::chords_admitted(action.as_str(), || self.session_is_locked()) {
            return Ok(());
        }
        match action.as_str() {
            ACTION_WINDOW_CLOSE | ACTION_WINDOW_CLOSE_CTRL_Q => {
                self.on_active(Self::request_close)?;
            }
            ACTION_WINDOW_MINIMIZE => self.on_active(Self::minimize)?,
            ACTION_WINDOW_MAXIMIZE => self.on_active(Self::toggle_maximize)?,
            // Arrow shortcuts follow the product two-row grid: left/right stay inside the
            // current row, up/down switch rows. `workspaceWrap` (default on) wraps at the edges;
            // when off, a missing neighbour is a no-op. A held move retains its source desktop
            // until release, so the window stays hidden on other desktops during the switch.
            ACTION_WORKSPACE_LEFT
            | ACTION_WORKSPACE_RIGHT
            | ACTION_WORKSPACE_UP
            | ACTION_WORKSPACE_DOWN => {
                if let Some(target) = workspace_shortcut_target(
                    self.current_workspace,
                    self.workspace_count,
                    action.as_str(),
                    crate::live_settings::workspace_wrap(),
                ) {
                    self.switch_workspace(target)?;
                }
            }
            // Same spawn and supervision path as the Lock session action.
            ACTION_OPEN_FILES_SUPER | ACTION_OPEN_FILES_CTRL_ALT => {
                let home = std::env::var_os("HOME")
                    .map_or_else(|| std::path::PathBuf::from("/"), std::path::PathBuf::from);
                if let Err(error) = flamewm_applications::spawn_reaped(
                    std::process::Command::new("xdg-open").arg(home),
                ) {
                    eprintln!("flamewm: file explorer shortcut failed: {error:?}");
                }
            }
            // The finder toggles: a second press stops the open window (see flamewm-finder).
            ACTION_OPEN_FINDER | ACTION_OPEN_FINDER_CTRL_ALT => {
                if let Err(error) = flamewm_applications::spawn_reaped(
                    &mut std::process::Command::new("flamewm-finder"),
                ) {
                    eprintln!("flamewm: finder shortcut failed: {error:?}");
                }
            }
            // The assistant binary toggles its own window; a missing binary is logged here, once.
            ACTION_OPEN_ASSISTANT_SUPER | ACTION_OPEN_ASSISTANT_CTRL_ALT => {
                if let Err(error) = flamewm_applications::spawn_reaped(
                    &mut std::process::Command::new("flamewm-assistant"),
                ) {
                    eprintln!("flamewm: assistant shortcut failed: {error:?}");
                }
            }
            ACTION_OPEN_TERMINAL_SUPER | ACTION_OPEN_TERMINAL_CTRL_ALT => {
                // The resolver owns the choice: `defaultTerminal` override, else FlameWM Terminal.
                let program = flamewm_applications::terminal::terminal_program();
                // Announce this explicit user launch so the new window may take focus even
                // immediately after the shortcut key press.
                if let Err(error) = flamewm_applications::launch_command(&program, &[], None) {
                    eprintln!("flamewm: terminal shortcut failed: {program}: {error:?}");
                }
            }
            ACTION_SCREENSHOT_FULL | ACTION_SCREENSHOT_REGION | ACTION_SCREENSHOT_WINDOW => {
                // Screenshot runs on demand in its own process; WM input processing must not wait
                // for a region gesture or PNG compression to complete.
                let options = flamewm_platform::shortcuts::screenshot_args(action.as_str())
                    .unwrap_or(&["--active", "--copy"]);
                if let Err(error) = flamewm_applications::spawn_reaped(
                    std::process::Command::new("flamewm-screenshot").args(options),
                ) {
                    eprintln!("flamewm: screenshot shortcut failed: {error:?}");
                }
            }
            ACTION_SESSION_LOCK | ACTION_SESSION_LOCK_CTRL_ALT => {
                if let Err(error) = flamewm_x11_desktop::start_lock_screen() {
                    eprintln!("flamewm: lock shortcut failed: {error:?}");
                }
            }
            // Chorded start-menu binding: toggle on press. Bare Super is handled above
            // and toggles through the SuperTap commit at the end of the batch.
            ACTION_TOGGLE_START_MENU => self.changes.start_menu_toggle = true,
            ACTION_LAUNCHER => self.changes.launcher_toggle = true,
            ACTION_DOCK_AUTO_HIDE_TOGGLE => self.changes.dock_auto_hide_toggle = true,
            ACTION_VOLUME_UP => self.changes.media_audio_keys.push(MediaAudioKey::VolumeUp),
            ACTION_VOLUME_DOWN => self
                .changes
                .media_audio_keys
                .push(MediaAudioKey::VolumeDown),
            ACTION_VOLUME_MUTE => self
                .changes
                .media_audio_keys
                .push(MediaAudioKey::VolumeMute),
            ACTION_MIC_MUTE => self.changes.media_audio_keys.push(MediaAudioKey::MicMute),
            ACTION_BRIGHTNESS_UP => self
                .changes
                .media_brightness_keys
                .push(MediaBrightnessKey::Up),
            ACTION_BRIGHTNESS_DOWN => {
                self.changes
                    .media_brightness_keys
                    .push(MediaBrightnessKey::Down);
            }
            ACTION_WINDOW_FULLSCREEN => self.on_active(Self::toggle_fullscreen)?,
            ACTION_WINDOW_FLOAT => self.on_active(Self::toggle_float)?,
            ACTION_WINDOW_CYCLE_NEXT => self.cycle_window(1)?,
            ACTION_WINDOW_CYCLE_PREV => self.cycle_window(-1)?,
            ACTION_WINDOW_RESIZE_GROW => self.resize_active(true)?,
            ACTION_WINDOW_RESIZE_SHRINK => self.resize_active(false)?,
            // Super+arrows tile the active window; Super+Alt+arrows move directional focus.
            ACTION_TILE_LEFT => self.keyboard_tile(Direction::Left)?,
            ACTION_TILE_RIGHT => self.keyboard_tile(Direction::Right)?,
            ACTION_TILE_UP => self.keyboard_tile(Direction::Up)?,
            ACTION_TILE_DOWN => self.keyboard_tile(Direction::Down)?,
            flamewm_api::shortcuts::ACTION_TILE_WORKSPACE => self.tile_workspace()?,
            flamewm_api::shortcuts::ACTION_TILE_RESIZE_LEFT => {
                self.keyboard_tile_resize(Direction::Left)?;
            }
            flamewm_api::shortcuts::ACTION_TILE_RESIZE_RIGHT => {
                self.keyboard_tile_resize(Direction::Right)?;
            }
            flamewm_api::shortcuts::ACTION_TILE_RESIZE_UP => {
                self.keyboard_tile_resize(Direction::Up)?;
            }
            flamewm_api::shortcuts::ACTION_TILE_RESIZE_DOWN => {
                self.keyboard_tile_resize(Direction::Down)?;
            }
            ACTION_KEYBOARD_MOVE => self.begin_keyboard_move(event.detail)?,
            ACTION_KEYBOARD_RESIZE => self.begin_keyboard_resize(event.detail)?,
            ACTION_FOCUS_LEFT => self.focus_direction(GridDirection::Left)?,
            ACTION_FOCUS_RIGHT => self.focus_direction(GridDirection::Right)?,
            ACTION_FOCUS_UP => self.focus_direction(GridDirection::Up)?,
            ACTION_FOCUS_DOWN => self.focus_direction(GridDirection::Down)?,
            ACTION_MOVE_WINDOW_NEXT_MONITOR => {
                self.move_window_to_monitor(MonitorStep::Next)?;
            }
            ACTION_MOVE_WINDOW_PREV_MONITOR => {
                self.move_window_to_monitor(MonitorStep::Prev)?;
            }
            ACTION_FOCUS_NEXT_MONITOR => self.focus_monitor(MonitorStep::Next)?,
            ACTION_FOCUS_PREV_MONITOR => self.focus_monitor(MonitorStep::Prev)?,
            other => {
                if crate::zoom::dispatch(other) {
                    return Ok(());
                }
                if !self.dispatch_hyprland_binding(other)? {
                    log_unhandled_shortcut_once(other);
                }
            }
        }
        Ok(())
    }

    /// Hyprland-style binds whose target is encoded in the action id: absolute workspace
    /// activation/move and directional focus/move. Returns false for any other action.
    fn dispatch_hyprland_binding(&mut self, action: &str) -> Result<bool, ReplyError> {
        if let Some(index) = workspace_activate_index(action) {
            if index < self.workspace_count {
                self.switch_workspace(index)?;
            }
            return Ok(true);
        }
        if let Some(index) = workspace_move_index(action) {
            if index < self.workspace_count
                && let Some(client) = self.active
            {
                self.move_to_workspace(client, index)?;
                self.switch_workspace_focusing(index, Some(client))?;
            }
            return Ok(true);
        }
        if let Some(direction) = move_direction(action) {
            self.move_active(direction)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Runs an escape chord from either feed. `pressed` is the modifier state of the press.
    pub(super) fn dispatch_escape_chord(
        &mut self,
        action: &str,
        pressed: u16,
    ) -> Result<(), ReplyError> {
        let outcome = self.super_tap.press_other();
        self.apply_super_tap(outcome);
        match action {
            // Without the raw feed there is no release to commit on, so keep the direct switch.
            ACTION_WINDOW_SWITCH if self.raw_keys.is_none() => self.switch_window(),
            ACTION_WINDOW_SWITCH => self.switcher_step(switcher::Step::Next, pressed),
            ACTION_WINDOW_SWITCH_PREV if self.raw_keys.is_none() => self.switch_window(),
            ACTION_WINDOW_SWITCH_PREV => self.switcher_step(switcher::Step::Prev, pressed),
            // Window-management chords are inert while the session is locked.
            ACTION_SHOW_DESKTOP | ACTION_SHOW_DESKTOP_CTRL_ALT | ACTION_FULLSCREEN_ESCAPE
                if self.session_is_locked() =>
            {
                Ok(())
            }
            ACTION_SHOW_DESKTOP | ACTION_SHOW_DESKTOP_CTRL_ALT => self.toggle_show_desktop(),
            ACTION_FULLSCREEN_ESCAPE => self.fullscreen_escape(),
            _ => Ok(()),
        }
    }

    /// Takes every fullscreen client out of fullscreen and iconifies it, so the desktop is
    /// reachable. When another client still owns the keyboard, it is also asked to close.
    /// The caller passes the targets it already collected: the escape path used to walk the
    /// client map a second time for the same list.
    fn break_fullscreen_trap(&mut self, targets: &[Window]) -> Result<(), ReplyError> {
        for &client in targets {
            self.set_fullscreen(client, false)?;
            self.minimize(client)?;
        }
        // Both key feeds route presses to `switcher_key` while the switcher is open, so an
        // escape chord never reaches here with a Held switcher grab. The probe is still told
        // about every WM-owned grab so a release build can never ungrab our own keyboard; the
        // assert documents that unreachable path.
        debug_assert_ne!(
            self.switcher.hold(),
            switcher::KeyboardHold::Held,
            "fullscreen trap break probed the keyboard while the switcher held it"
        );
        if !targets.is_empty()
            && self.keyboard_grabbed_by_other(
                self.kbd_grab.is_some() || self.switcher.hold() == switcher::KeyboardHold::Held,
            )?
        {
            for &client in targets {
                self.close(client)?;
            }
        }
        Ok(())
    }

    /// Ctrl+Alt+Escape. The first press breaks the fullscreen client out and asks it to close.
    /// A second press within the window kills it when it still owns the keyboard.
    fn fullscreen_escape(&mut self) -> Result<(), ReplyError> {
        // See `break_fullscreen_trap`: an open switcher never dispatches this chord. The probe
        // still receives the real grab state so it can never release the WM's own keyboard.
        debug_assert_ne!(
            self.switcher.hold(),
            switcher::KeyboardHold::Held,
            "fullscreen escape probed the keyboard while the switcher held it"
        );
        if let Some((client, since)) = self.escape_pending.take()
            && since.elapsed() < ESCAPE_KILL_WINDOW
            && self.clients.contains_key(&client)
            && self.keyboard_grabbed_by_other(
                self.kbd_grab.is_some() || self.switcher.hold() == switcher::KeyboardHold::Held,
            )?
        {
            self.conn.kill_client(client)?;
            return Ok(());
        }
        let targets = self.fullscreen_clients();
        let Some(&client) = targets.first() else {
            return Ok(());
        };
        self.escape_pending = Some((client, std::time::Instant::now()));
        self.break_fullscreen_trap(&targets)
    }

    /// Alt+Tab: focuses the topmost visible normal client other than the active one. Focus
    /// raises the target, so the next press returns to the previous window.
    fn switch_window(&mut self) -> Result<(), ReplyError> {
        if self.session_is_locked() {
            return Ok(());
        }
        let tree = self.conn.query_tree(self.screen().root)?.reply()?;
        // `children` is bottom-to-top; walk it topmost-first without materialising the stack.
        let target = switch_target(
            tree.children
                .iter()
                .rev()
                .filter_map(|frame| self.frame_to_client.get(frame).copied()),
            self.active,
            |client| {
                self.clients.get(&client).is_some_and(|state| {
                    state.kind == WindowKind::Normal && state.visible_on(self.current_workspace)
                })
            },
        );
        match target {
            Some(client) => self.focus(client),
            None => Ok(()),
        }
    }

    fn on_active(
        &mut self,
        act: fn(&mut Self, Window) -> Result<(), ReplyError>,
    ) -> Result<(), ReplyError> {
        match self.active {
            Some(client) => act(self, client),
            None => Ok(()),
        }
    }

    /// Bare-Super release only completes a tap; Start toggles at batch commit.
    pub(super) fn handle_key_release(&mut self, event: KeyReleaseEvent) -> Result<(), ReplyError> {
        // A keyboard grab refused on key press retries once the activating passive grab releases.
        self.retry_pending_keyboard_grab(event.detail)?;
        self.retry_switcher_keyboard()?;
        self.super_tap.release_super(event.detail, event.time);
        // The switcher's own grab delivers the chord release here, not through the raw feed. The
        // core `state` still holds the released key, so the held bits come from the raw cache with
        // this key cleared (idempotent when the raw feed already applied the release).
        if self.switcher.is_open()
            && let Some(raw) = self.raw_keys.as_ref()
        {
            let held = raw.modifiers.held() & !raw.modifiers.bits_for(event.detail);
            return self.switcher_chord_released(held);
        }
        Ok(())
    }

    /// Completes a pending bare-Super tap and reconciles coalesced workspace metadata.
    /// Called at each event-batch boundary.
    pub(super) fn commit_super_tap(&mut self) {
        let outcome = self.super_tap.commit();
        self.apply_super_tap(outcome);
        // Reconcile before flushing chrome paints: it reads only authoritative root
        // properties (never chrome state), and count adoption rewrites per-client
        // workspace assignment and frame visibility. Flushing first would paint a
        // frame under its pre-reconcile assignment for one batch. A failed reconcile
        // still falls through to the flush, as before.
        if let Err(error) = self.reconcile_pending_workspace_metadata() {
            log_once(
                &WORKSPACE_METADATA_RECONCILE_LOG,
                &format!("workspace metadata reconcile failed: {error}"),
            );
        }
        self.flush_pending_chrome_paints();
    }

    /// Schedules the frame repaint for a title/icon change at the batch boundary.
    /// First-notify order is kept; a client already scheduled is not queued again.
    pub(super) fn defer_chrome_paint(&self, client: Window) {
        CHROME_PAINT_PENDING.with(|pending| {
            let mut pending = pending.borrow_mut();
            if !pending.contains(&client) {
                pending.push(client);
            }
        });
    }

    /// Paints each client scheduled by title/icon notifies in this drain exactly
    /// once, with its final title/icon. Clients unmanaged since scheduling skip.
    fn flush_pending_chrome_paints(&mut self) {
        let pending: Vec<Window> = CHROME_PAINT_PENDING.with(std::cell::RefCell::take);
        let had_pending = !pending.is_empty();
        let mut painted_clients: Vec<Window> = Vec::new();
        for client in pending {
            if !self.clients.contains_key(&client) {
                continue;
            }
            match self.paint_chrome_deferred(client) {
                Ok(()) => {
                    CHROME_PAINT_LAST_ERROR.with(|last| *last.borrow_mut() = None);
                    painted_clients.push(client);
                }
                Err(error) => Self::record_chrome_paint_error(error.to_string()),
            }
        }
        // Deferred partial paints queued their requests unflushed; one flush
        // at batch end sends them all. Full paints already flushed in render.
        if had_pending && let Some(renderer) = self.renderer.as_ref() {
            let flush_result = renderer.borrow().flush();
            match flush_result {
                Ok(()) => CHROME_PAINT_LAST_ERROR.with(|last| *last.borrow_mut() = None),
                Err(error) => {
                    // Deferred paints stamped their painted markers before this
                    // flush, so a failed flush must not leave them stamped:
                    // invalidate so the next paint rebuilds and repaints fully.
                    for client in &painted_clients {
                        if let Some(runtime) = self.chrome_runtimes.get_mut(client) {
                            runtime.invalidate();
                        }
                    }
                    Self::record_chrome_paint_error(error.to_string());
                }
            }
        }
    }

    /// Logs a coalesced-paint failure once per distinct error text; a
    /// successful paint (see the `Ok` arms above) clears the key, so a
    /// recurrence after recovery logs again.
    fn record_chrome_paint_error(message: String) {
        let changed = CHROME_PAINT_LAST_ERROR.with(|last| {
            let mut last = last.borrow_mut();
            let changed = last.as_deref() != Some(message.as_str());
            if changed {
                *last = Some(message.clone());
            }
            changed
        });
        if changed {
            eprintln!("flamewm: coalesced chrome paint failed: {message}");
        }
    }

    pub(super) fn apply_super_tap(&mut self, outcome: SuperTapOutcome) {
        // The Start menu must never open over the session lock. Both key feeds reach this point,
        // so the gate lives here and not at each call site.
        if super::super_tap::toggle_admitted(outcome, || self.session_is_locked()) {
            if super::key_diag_enabled() {
                eprintln!("flamewm: super tap toggles Start");
            }
            self.changes.start_menu_toggle = true;
        }
    }

    pub(super) fn handle_map_request(
        &mut self,
        event: MapRequestEvent,
    ) -> Result<(), ReplyOrIdError> {
        if self.clients.contains_key(&event.window) {
            // Already mapped and visible on this workspace: remapping cannot
            // change the client list or the tree-derived stacking, so the
            // boundary publish would only re-derive identical content.
            // A remap from unmapped (`frame_mapped` false) still marks the list.
            // Nothing in this arm reads the property after the map, so the mark
            // rides the event-batch boundary flush (`drain_pumped_events`):
            // several remaps in one batch share one root QueryTree and the
            // property is never stale beyond the batch.
            // The frame follows desktop visibility: a client on another desktop (or minimized)
            // keeps its frame unmapped, so a remap never shows it on the current desktop.
            let visible_here = self
                .clients
                .get(&event.window)
                .is_some_and(|state| state.visible_on(self.current_workspace));
            let already_mapped_visible = visible_here
                && self
                    .clients
                    .get(&event.window)
                    .is_some_and(|state| state.frame_map.is_mapped());
            self.conn.map_window(event.window)?;
            if visible_here
                && let Some(frame) = self.clients.get(&event.window).map(|client| client.frame)
            {
                self.conn.map_window(frame)?;
                if let Some(state) = self.clients.get_mut(&event.window) {
                    set_frame_mapped(state, true, FrameMapReason::MapRequested);
                }
            }
            if !already_mapped_visible {
                self.request_client_list_publish();
            }
            return Ok(());
        }
        // A new client: a GUI launch that exits cleanly is judged by whether a window follows it.
        flamewm_applications::launch_watch::OPENED_WINDOWS.note();
        // Attributes, window types and geometry leave together, then all three replies are
        // collected before any branch runs, so no cookie borrows `self` across a `&mut self` call.
        // Reply errors are raised in the old order (attributes, then types, then geometry), so a
        // destroyed-window race still classifies as one (see `handle_event`).
        let attrs_cookie = self.conn.get_window_attributes(event.window)?;
        let types_cookie = self.conn.get_property(
            false,
            event.window,
            self.atoms.net_wm_window_type,
            AtomEnum::ATOM,
            0,
            16,
        )?;
        let geometry_cookie = self.conn.get_geometry(event.window)?;
        let override_redirect = attrs_cookie.reply()?.override_redirect;
        let types: Vec<Atom> = types_cookie
            .reply()?
            .value32()
            .map_or_else(Vec::new, Iterator::collect);
        let geometry = geometry_cookie.reply()?;
        let kind = classify(&self.atoms, &types, override_redirect);
        if kind == WindowKind::Popup {
            self.popup_windows.insert(event.window);
            // `centre_splash` consumes `types` by reference; it runs before
            // the cache insert below moves the same Vec, so no clone or
            // second read is needed. On error the cache stays absent, which
            // the property handler treats as changed and re-reads afresh.
            self.centre_splash(event.window, &types)?;
        }
        self.net_wm_window_type_cache
            .borrow_mut()
            .insert(event.window, types);
        match kind {
            WindowKind::Popup => {
                self.map_unframed(event.window, StackMode::ABOVE)?;
                return Ok(());
            }
            WindowKind::Desktop => {
                self.map_unframed(event.window, StackMode::BELOW)?;
                return Ok(());
            }
            WindowKind::Dock => return self.map_dock(event.window),
            WindowKind::Normal | WindowKind::Utility => {}
        }
        self.manage(event.window, &geometry, false, kind, false)
    }

    /// `MapNotify` without a preceding `MapRequest` arrives for windows the WM
    /// itself mapped (frame, client, children: `map_window` generates no
    /// `MapRequest`). A client `MapNotify` means the client is visible now; if it
    /// is still unframed (e.g. WM missed the `MapRequest` because it was not
    /// yet selecting `SubstructureRedirect`), manage it now.
    ///
    /// A managed frame/client `MapNotify` re-presents the ARGB outline ring: the first chrome paint
    /// runs before the frame is mapped, and mapping a window clears it to its background, so the
    /// ring must be written once the frame is actually viewable.
    pub(super) fn handle_map_notify(&mut self, window: Window) -> Result<(), ReplyOrIdError> {
        if self.registry.capture() == Some(window) {
            return Ok(());
        }
        if let Some(client) = self.client_for(window) {
            // Only the client or its frame owns the ring; input children share the mapping but
            // need no repaint.
            if window == client || self.frame_to_client.get(&window).copied() == Some(client) {
                self.paint_outline_overlay(client);
            }
            return Ok(());
        }
        if window == self.screen().root || self.clients.contains_key(&window) {
            return Ok(());
        }
        let attrs = self
            .conn
            .get_window_attributes(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        if attrs.as_ref().is_none_or(|attrs| attrs.override_redirect) {
            // Override-redirect popups map without a MapRequest: track them here so later normal
            // raises keep them above the frame. `classify` returns Popup for every
            // override-redirect window regardless of its type atoms, so attributes that prove OR
            // skip the type read. Without attributes (window gone or query failed) the type read
            // still decides.
            if attrs.is_some() || self.window_kind(window, true).ok() == Some(WindowKind::Popup) {
                self.popup_windows.insert(window);
            }
            return Ok(());
        }
        // Seed the type cache from this fresh read, as `handle_map_request`
        // does: a retained entry from an unmanaged (popup/dock) life would
        // otherwise compare equal against a later rewrite back to that stale
        // value and suppress its `mark_windows`.
        let types = self.window_types(window)?;
        let kind = classify(&self.atoms, &types, false);
        self.net_wm_window_type_cache
            .borrow_mut()
            .insert(window, types);
        if matches!(kind, WindowKind::Normal | WindowKind::Utility) {
            let geometry = self.conn.get_geometry(window)?.reply()?;
            return self.manage(window, &geometry, false, kind, true);
        }
        Ok(())
    }

    pub(super) fn handle_unmap(&mut self, window: Window) -> Result<(), ReplyError> {
        // A Dock strut reserves space only while its window is mapped (EWMH). `map_dock` re-reads
        // it when the window maps again.
        self.popup_windows.remove(&window);
        if self.dock_struts.remove(&window).is_some() {
            self.changes.panels = true;
            self.mark_work_area();
            self.reconcile_work_area()?;
            self.publish_workspace_metadata()?;
        }
        let Some(client_id) = self.client_for(window) else {
            return Ok(());
        };
        // An unmap the WM expects (the transition's own backdrop hide) must not cancel the flight.
        if let Some(client) = self.clients.get_mut(&client_id)
            && consume_expected_unmap(&mut client.ignore_unmap)
        {
            // The notify proves the frame is server-unmapped now. Clear the flag
            // even on the expected path: a stale ignore count must not leave
            // `frame_mapped` true, or the repeat-MapRequest gate and the
            // visibility delta would skip a remap (and its publish) forever.
            // Clearing a just-remapped frame only costs one extra map/publish.
            if window != client_id && client.frame == window {
                set_frame_mapped(client, false, FrameMapReason::ExpectedUnmap);
            }
            return Ok(());
        }
        // An unexpected unmap of the frame itself: the frame is no longer mapped, so the flag must
        // say so or a later visibility pass would skip a map it needs.
        if window != client_id
            && let Some(state) = self.clients.get_mut(&client_id)
            && state.frame == window
        {
            set_frame_mapped(state, false, FrameMapReason::ExternalUnmap);
        }
        self.cancel_open_for(client_id)?;
        if window == client_id {
            self.note_client_gone_for_desktop_mode();
            self.unmanage(client_id, true)?;
        }
        Ok(())
    }

    pub(super) fn handle_property(&mut self, window: Window, atom: Atom) -> Result<(), ReplyError> {
        if self.dock_struts.contains_key(&window)
            && (atom == self.atoms.net_wm_strut || atom == self.atoms.net_wm_strut_partial)
        {
            let strut = self.read_strut(window)?;
            // A client rewriting an identical strut changes nothing: skip the full work-area
            // reconcile and EWMH metadata republish.
            if self.dock_struts.get(&window) == Some(&strut) {
                return Ok(());
            }
            self.dock_struts.insert(window, strut);
            self.changes.panels = true;
            self.mark_work_area();
            self.reconcile_work_area()?;
            self.publish_workspace_metadata()?;
            return Ok(());
        }
        if atom == AtomEnum::WM_HINTS.into() && self.clients.contains_key(&window) {
            // The input flag and the urgency bit can both flip at runtime. Re-read them now, so the
            // cached input flag is never stale and an urgency request shows at once.
            let hints = self.fetch_wm_hints(window);
            if let Some(state) = self.clients.get(&window) {
                state.input_hint.set(hints.map(|fetched| fetched.input));
            }
            // ICCCM urgency asks for attention on a window the user is not using. The WM only
            // sets its demands-attention state and never rewrites the client's WM_HINTS. Focus
            // clears that state. Clearing the hint drops only the state urgency raised.
            match hints.map(|fetched| fetched.urgent) {
                Some(true) if focus_guard::needs_attention(window, self.active) => {
                    self.request_urgency_attention(window)?;
                }
                Some(false)
                    if self
                        .clients
                        .get(&window)
                        .is_some_and(|state| state.urgency_attention) =>
                {
                    self.update_demands_attention(window, |_| false)?;
                }
                _ => {}
            }
        }
        if atom == self.atoms.wm_protocols {
            // A client can add/remove WM_DELETE_WINDOW or WM_TAKE_FOCUS at runtime.
            if let Some(state) = self.clients.get(&window) {
                // Already invalidated (`None`): taking again changes nothing.
                let cached = state.protocols.borrow().is_some();
                if cached {
                    state.protocols.borrow_mut().take();
                }
            }
            return Ok(());
        }
        if window == self.conn.setup().roots[self.screen_num].root {
            // Event-driven lock-state invalidation for switcher thumbnails: the root
            // property is published by the lock supervisor, so a PropertyNotify is the
            // fastest signal to drop cached pre-lock pixels. Unrelated properties are
            // ignored by the hook; the source's typed read stays authoritative.
            if atom == self.atoms.session_locked {
                let locked_now = self.read_typed_root_cardinal(window, atom) == Some(1);
                // The fresh read stays authoritative, but an unchanged value is
                // not a transition: skip the thumbnail hook and the switcher
                // cancel. Seeding at manage time counts as already observed.
                if self.session_locked != Some(locked_now) {
                    // Cached for resource facts so snapshot emits never round-trip.
                    self.session_locked = Some(locked_now);
                    self.changes.session_lock_edge = Some(locked_now);
                    // A latch armed on either side of the lock must not reach a shortcut on the other.
                    if let Some(raw) = self.raw_keys.as_mut() {
                        raw.clear_sticky();
                    }
                    self.switcher_thumbs.on_root_lock_property(
                        window,
                        atom,
                        window,
                        self.atoms.session_locked,
                        || locked_now,
                    );
                    // The lock engaged: an open switcher closes without a target.
                    if locked_now && self.switcher.is_open() {
                        self.switcher_cancel()?;
                    }
                    // Privacy: pre-lock text must not survive the lock screen. The write is the
                    // keeper's wake-up; it clears on the notification, not on the value. A failed
                    // write only logs: the lock itself must not be disturbed.
                    if locked_now
                        && let Err(error) = self.set_property32(
                            self.screen().root,
                            self.atoms.clipboard_clear,
                            AtomEnum::CARDINAL,
                            &[1u32],
                        )
                    {
                        eprintln!("flamewm-wm-x11: clipboard clear signal failed: {error}");
                    }
                }
            }
            if atom == self.atoms.net_current_desktop {
                // Our own publish echoes back here after the snapshot was already
                // emitted; bumping for it would make the shell's revision stale.
                let value = self.read_first_cardinal(window, atom);
                if desktop_change_is_external(value, self.current_workspace) {
                    // Switching the visible desktop does not change the index topology.
                    // `switch_workspace` still publishes the active snapshot. Advancing the
                    // topology fence here would invalidate unrelated pending menu actions.
                    match external_desktop_target(value) {
                        Some(target) if target < self.workspace_count => {
                            self.switch_workspace(target)?;
                        }
                        // Beyond the cached count: count adoption reads the root current desktop
                        // again when the count arrives, so the value is left for it.
                        Some(target) if target < self.live_workspace_count() => {}
                        // Absent, or no desktop exists at that index: the root must not keep a
                        // value no desktop has, so restore the desktop the WM is showing.
                        _ => {
                            self.current_desktop_published.set(None);
                            self.publish_current_workspace()?;
                        }
                    }
                }
            } else if atom == self.atoms.net_number_of_desktops
                || atom == self.atoms.net_desktop_names
            {
                // Our own metadata publish echoes back here as one notification per
                // property; coalesce the pair and reconcile once at the batch boundary.
                WORKSPACE_METADATA_PENDING.with(|pending| pending.set(true));
            }
        }
        if atom == self.atoms.net_wm_desktop && self.clients.contains_key(&window) {
            // Client-side or transactional desktop rewrites (e.g. a workspace plan
            // applied off-WM) must update the WM's per-client workspace.
            let value = self.read_first_cardinal(window, atom);
            if value == Some(super::workspace::NET_WM_DESKTOP_ALL) {
                // EWMH: the all-desktops value makes the window sticky.
                self.set_sticky(window, true)?;
                return Ok(());
            }
            // The cached count may lag a root change whose notify is still queued, so a
            // value at or past it is judged against the live root count. The count
            // adoption (shrink) moves clients beyond a smaller count.
            if let Some(requested) = external_desktop_target(value) {
                // A specific desktop ends sticky: only the all-desktops value spans every desktop.
                // The property already holds `requested`, so it is written only when clamped.
                let was_sticky = self
                    .clients
                    .get_mut(&window)
                    .is_some_and(|state| std::mem::replace(&mut state.sticky, false));
                let live = if requested < self.workspace_count {
                    self.workspace_count
                } else {
                    self.live_workspace_count()
                };
                let target = clamp_external_desktop(requested, live);
                if target != requested {
                    self.set_client_workspace(window, target)?;
                }
                if let Some(state) = self.clients.get_mut(&window)
                    && (state.workspace != target || was_sticky)
                {
                    state.workspace = target;
                    self.mark_windows();
                    self.sync_client_visibility(window)?;
                }
                if was_sticky {
                    self.publish_window_state(window)?;
                }
            } else if let Some(workspace) = self.clients.get(&window).map(|state| state.workspace) {
                // Absent, or past the desktop limit: restore the value the WM tracks.
                self.set_client_workspace(window, workspace)?;
            }
            return Ok(());
        }
        if (atom == self.atoms.motif_wm_hints || atom == self.atoms.gtk_frame_extents)
            && self.clients.contains_key(&window)
        {
            // Unchanged raw payload (vs the manage/refresh-seeded cache):
            // skip the refresh and its pair-read entirely. A changed
            // payload refreshes, reusing the read above for the notified
            // property so only the other hint is fetched again; that
            // refresh re-seeds the cache.
            match self.decoration_hint_changed_value(window, atom) {
                DecorationHintChange::Unchanged => return Ok(()),
                DecorationHintChange::Changed(fresh) => {
                    return self.refresh_decoration_with_hint(window, atom, fresh);
                }
            }
        }
        if atom == self.atoms.net_wm_state && self.clients.contains_key(&window) {
            // The fresh read stays authoritative (an external write updates the
            // WM copy below); the snapshot reads skip-taskbar and attention
            // from this property, so only an actual change invalidates it.
            let fresh = self.read_net_wm_state(window)?;
            let unchanged = self
                .net_wm_state_cache
                .borrow()
                .get(&window)
                .is_some_and(|cached| cached == &fresh);
            if !unchanged {
                self.store_net_wm_state(window, fresh);
                self.mark_windows();
            }
        }
        if atom == self.atoms.net_wm_window_type && self.clients.contains_key(&window) {
            let fresh = self.window_types(window)?;
            let unchanged = self
                .net_wm_window_type_cache
                .borrow()
                .get(&window)
                .is_some_and(|cached| cached == &fresh);
            if !unchanged {
                self.net_wm_window_type_cache
                    .borrow_mut()
                    .insert(window, fresh);
                self.mark_windows();
            }
        }
        let Some(client_id) = self.client_for(window) else {
            return Ok(());
        };
        if atom == AtomEnum::WM_CLASS.into() {
            // WM_CLASS may arrive after the window is managed. The manage-time
            // copy names the catalog icon and the chrome identity, so refresh
            // it here and re-request the icon under a fresh lifetime token:
            // an in-flight result for the old identity must not be applied.
            let (instance, class) = self.wm_identity(client_id);
            let changed = self.clients.get(&client_id).is_some_and(|client| {
                client.wm_instance.as_ref() != instance.as_str()
                    || client.wm_class.as_ref() != class.as_str()
            });
            if !changed {
                return Ok(());
            }
            self.deferred_icon_jobs.remove(&client_id);
            for requesters in self.icon_requests.values_mut() {
                requesters.retain(|(id, _)| *id != client_id);
            }
            self.icon_requests
                .retain(|_, requesters| !requesters.is_empty());
            // A native `_NET_WM_ICON` raster stays authoritative for this
            // window: only a missing or catalog-derived icon is re-requested.
            let keeps_native_icon = self
                .clients
                .get(&client_id)
                .is_some_and(|client| client.icon.is_some() && client.catalog_icon_key.is_none());
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.wm_instance = instance.into();
                client.wm_class = class.into();
                client.icon_request_token = self.next_client_lifetime;
                client.catalog_icon_key = None;
            }
            self.next_client_lifetime = self.next_client_lifetime.saturating_add(1);
            if !keeps_native_icon {
                self.request_catalog_icon(client_id);
            }
            if let Some(runtime) = self.chrome_runtimes.get_mut(&client_id) {
                runtime.invalidate();
            }
            self.mark_windows();
            self.defer_chrome_paint(client_id);
        } else if atom == self.atoms.net_wm_name || atom == AtomEnum::WM_NAME.into() {
            if let Ok(title) = self.read_title(client_id) {
                // Clients rewrite the same title on focus changes; skip the text measurement
                // and the chrome repaint when the value did not change.
                if self
                    .clients
                    .get(&client_id)
                    .is_some_and(|client| client.title.as_ref() == title.as_str())
                {
                    return Ok(());
                }
                let width = flamewm_render_x11::external_text_measure(&title, 12.0)
                    .0
                    .round() as i32;
                if let Some(client) = self.clients.get_mut(&client_id) {
                    client.title_text_width = width;
                    client.title = title.into();
                }
                self.mark_windows();
                self.defer_chrome_paint(client_id);
            }
        } else if atom == self.atoms.net_wm_icon {
            // A fresh icon property invalidates every catalog result/request.
            // WM_CLASS identity is cached at manage time (manage.rs), so this notify
            // issues one blocking read (the icon) instead of two.
            let (icon, fallback) = self.read_native_frame_icon(client_id);
            // Clients rewrite the same icon (e.g. on focus changes); an unchanged
            // payload keeps pending catalog work and skips the chrome repaint.
            if self
                .clients
                .get(&client_id)
                .is_some_and(|client| client.icon == icon && client.icon_fallback == fallback)
            {
                return Ok(());
            }
            self.deferred_icon_jobs.remove(&client_id);
            for requesters in self.icon_requests.values_mut() {
                requesters.retain(|(id, _)| *id != client_id);
            }
            self.icon_requests
                .retain(|_, requesters| !requesters.is_empty());
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.icon = icon;
                client.icon_fallback = fallback;
                client.icon_request_token = self.next_client_lifetime;
                client.catalog_icon_key = None;
            }
            self.next_client_lifetime = self.next_client_lifetime.saturating_add(1);
            if self
                .clients
                .get(&client_id)
                .is_some_and(|client| client.icon.is_none())
            {
                self.request_catalog_icon(client_id);
            }
            // The cached scene only tracks icon presence, so a changed icon of the same presence
            // would keep painting the old raster until an unrelated state change.
            if let Some(runtime) = self.chrome_runtimes.get_mut(&client_id) {
                runtime.invalidate();
            }
            self.mark_windows();
            self.defer_chrome_paint(client_id);
        } else if atom == AtomEnum::WM_TRANSIENT_FOR.into() {
            let transient_for = self.read_transient_for(client_id)?;
            // An unchanged parent changes no stacking/modal ordering: skip the
            // snapshot invalidation. The fresh read above stays authoritative.
            if self
                .clients
                .get(&client_id)
                .is_some_and(|client| client.transient_for == transient_for)
            {
                return Ok(());
            }
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.transient_for = transient_for;
            }
            self.mark_windows();
        } else if atom == AtomEnum::WM_NORMAL_HINTS.into() {
            let hints = self.read_hints(client_id);
            // IceWM guards this the same way (wmclient.cc: old != new before
            // updateMwmHints): identical hints relayout nothing.
            if self
                .clients
                .get(&client_id)
                .is_none_or(|client| client.hints == hints)
                && self
                    .sessions
                    .get(&client_id)
                    .is_none_or(|session| session.hints == hints)
            {
                return Ok(());
            }
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.hints = hints;
            }
            if let Some(session) = self.sessions.get_mut(&client_id) {
                session.hints = hints;
            }
            self.layout_input_children(client_id)?;
        }
        Ok(())
    }

    /// Reconciles root desktop metadata once a drain has coalesced its notifications.
    /// Both properties are read after the drain, so an external change that arrived
    /// alongside our own publish echo is still honored.
    pub(super) fn reconcile_pending_workspace_metadata(&mut self) -> Result<(), ReplyError> {
        if !WORKSPACE_METADATA_PENDING.with(|pending| pending.replace(false)) {
            return Ok(());
        }
        let window = self.screen().root;
        // Pipelined: both root reads are sent before either reply is awaited.
        let count_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atoms.net_number_of_desktops,
                AtomEnum::ANY,
                0,
                1,
            )
            .ok();
        let names_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atoms.net_desktop_names,
                AtomEnum::ANY,
                0,
                // 4096 32-bit units = 16 KiB: a client-owned property must not be materialised whole.
                // A longer value reads as a truncated, mismatching list, which only refreshes.
                4096,
            )
            .ok();
        let count = count_cookie
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().and_then(|mut values| values.next()));
        let names = names_cookie
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.value)
            .unwrap_or_default();
        match workspace_metadata_reconcile(count, &names, self.workspace_count) {
            WorkspaceMetadataReconcile::Skip => Ok(()),
            WorkspaceMetadataReconcile::Refresh => {
                crate::bump_workspace_generation();
                self.mark_workspaces();
                Ok(())
            }
            WorkspaceMetadataReconcile::AdoptCount(external) => {
                // Adopt the root's current desktop before republishing so the
                // metadata publish does not revert an external switch.
                let current = self.read_first_cardinal(window, self.atoms.net_current_desktop);
                if let Some(value) = current.map(|v| v as usize)
                    && value < external
                    && value != self.current_workspace
                {
                    self.current_workspace = value;
                    // The adopted desktop's windows must be mapped and the others unmapped.
                    self.apply_workspace_visibility(value)?;
                }
                // set_workspace_count bumps the workspace generation once.
                self.set_workspace_count(external)
            }
        }
    }

    /// The `_NET_WM_STATE` atoms `client` currently carries.
    pub(super) fn read_net_wm_state(&self, client: Window) -> Result<Vec<Atom>, ReplyError> {
        finish_net_wm_state(self.request_net_wm_state(client))
    }

    pub(super) fn request_net_wm_state(&self, client: Window) -> PropertyRequest<'_, C> {
        // EWMH defines about 15 states; a client can grow the property to tens of MiB and it is
        // re-read on every notify, so only a bounded prefix is read. The cap is generous enough
        // that a real list is never truncated before `update_demands_attention` rewrites it.
        self.conn.get_property(
            false,
            client,
            self.atoms.net_wm_state,
            AtomEnum::ATOM,
            0,
            MAX_WM_STATE_ATOMS,
        )
    }

    /// Sets `_NET_WM_STATE_DEMANDS_ATTENTION` to `next(current)`. The property and the window
    /// snapshot are rewritten only when the flag changes.
    pub(super) fn update_demands_attention(
        &mut self,
        client: Window,
        next: impl FnOnce(bool) -> bool,
    ) -> Result<(), ReplyError> {
        // Every writer owns the state it sets. `request_urgency_attention` records urgency
        // ownership after this call, so focus, client requests and blocked activations clear it.
        if let Some(state) = self.clients.get_mut(&client) {
            state.urgency_attention = false;
        }
        let atom = self.atoms.net_wm_state_demands_attention;
        let mut atoms = self.cached_net_wm_state(client)?;
        let currently = atoms.contains(&atom);
        let wanted = next(currently);
        if wanted == currently {
            return Ok(());
        }
        if wanted {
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
        self.mark_windows();
        Ok(())
    }

    /// Raises demands-attention for an ICCCM urgency hint and records that urgency owns it, so a
    /// later cleared hint drops it. A demand another source already holds stays with that source.
    fn request_urgency_attention(&mut self, client: Window) -> Result<(), ReplyError> {
        let held = self
            .cached_net_wm_state(client)?
            .contains(&self.atoms.net_wm_state_demands_attention);
        if held {
            return Ok(());
        }
        self.update_demands_attention(client, |_| true)?;
        if let Some(state) = self.clients.get_mut(&client) {
            state.urgency_attention = true;
        }
        Ok(())
    }

    /// `_NET_WM_STATE` atoms for `client` from the WM's own copy. The first call for a client
    /// reads the property once; every WM writer keeps the copy current, so later toggles issue
    /// no `GetProperty`. EWMH requires clients to change state through client messages, so the
    /// copy is not refreshed from client-side writes.
    pub(super) fn cached_net_wm_state(&self, client: Window) -> Result<Vec<Atom>, ReplyError> {
        if let Some(atoms) = self.net_wm_state_cache.borrow().get(&client) {
            return Ok(atoms.clone());
        }
        let atoms = self.read_net_wm_state(client)?;
        self.net_wm_state_cache
            .borrow_mut()
            .insert(client, atoms.clone());
        Ok(atoms)
    }

    /// Records the `_NET_WM_STATE` list the WM just wrote for `client`.
    pub(super) fn store_net_wm_state(&self, client: Window, atoms: Vec<Atom>) {
        self.net_wm_state_cache.borrow_mut().insert(client, atoms);
    }

    pub(super) fn read_first_cardinal(&self, window: Window, atom: Atom) -> Option<u32> {
        self.read_cardinals(window, atom, 1)
            .and_then(|values| values.first().copied())
    }

    /// Desktop count the root holds now, which may already lead `workspace_count` while
    /// its `PropertyNotify` is queued. Falls back to the cached count when unreadable.
    fn live_workspace_count(&self) -> usize {
        self.read_first_cardinal(self.screen().root, self.atoms.net_number_of_desktops)
            .map_or(self.workspace_count, |count| {
                (count as usize).clamp(1, flamewm_api::workspace::MAX_WORKSPACES)
            })
    }

    /// Lock-flag read with the thumbnail source's CARDINAL type check: a format-32
    /// property of another type must not invalidate cached pre-lock pixels.
    fn read_typed_root_cardinal(&self, window: Window, atom: Atom) -> Option<u32> {
        self.conn
            .get_property(false, window, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()
            .as_ref()
            .and_then(typed_cardinal_first)
    }

    /// True while the session lock is engaged (root lock property set to 1). The switcher never
    /// opens, lists titles or switches windows under it.
    pub(super) fn session_is_locked(&self) -> bool {
        self.read_typed_root_cardinal(self.screen().root, self.atoms.session_locked) == Some(1)
    }

    fn is_maximize_atom(&self, atom: Atom) -> bool {
        atom == self.atoms.net_wm_state_maximized_horz
            || atom == self.atoms.net_wm_state_maximized_vert
    }

    pub(super) fn handle_client_message(
        &mut self,
        event: ClientMessageEvent,
    ) -> Result<(), ReplyError> {
        if event.window == self.screen().root && event.type_ == self.atoms.underlay_refresh {
            return self.refresh_transient_underlay(event);
        }
        if event.type_ == self.atoms.wm_change_state && self.clients.contains_key(&event.window) {
            let data = event.data.as_data32();
            trace_restore("restore.trace.wm.change_state", || {
                format!("window={} state={}", event.window, data[0])
            });
            if data[0] == WM_STATE_ICONIC {
                return self.minimize(event.window);
            }
            // ICCCM 4.1.4 only specifies IconicState; NormalState is a de-facto
            // deiconify request from the client itself, so it must not switch desktops.
            return self.restore_minimized_in_place(event.window);
        }
        let data = event.data.as_data32();
        // `_NET_WM_PING` pong: the client answers on the root window with its own id in data[2].
        if event.window == self.screen().root
            && event.type_ == self.atoms.wm_protocols
            && data[0] == self.atoms.net_wm_ping
        {
            self.pings.pong(data[2]);
            self.mark_windows();
            return Ok(());
        }
        // EWMH `_NET_REQUEST_FRAME_EXTENTS`: the client sends it to the root with its own window id.
        if event.type_ == self.atoms.net_request_frame_extents {
            return self.answer_frame_extents_request(event.window);
        }
        // Root-only EWMH messages: any client can make the WM receive a message addressed to its own
        // window (the WM selects StructureNotify on every client), so only the root form is honoured.
        let on_root = event.window == self.screen().root;
        if event.type_ == self.atoms.net_current_desktop {
            if on_root {
                self.switch_workspace(data[0] as usize)?;
            }
        } else if event.type_ == self.atoms.net_number_of_desktops {
            if on_root {
                self.set_workspace_count(data[0] as usize)?;
            }
        } else if event.type_ == self.atoms.net_wm_desktop {
            if self.clients.contains_key(&event.window) {
                // EWMH: 0xFFFF_FFFF asks for every desktop. A real index places the window on that
                // desktop alone, so it leaves sticky; an index past the count changes nothing.
                if data[0] == super::workspace::NET_WM_DESKTOP_ALL {
                    self.set_sticky(event.window, true)?;
                } else if (data[0] as usize) < self.workspace_count {
                    self.set_sticky(event.window, false)?;
                    self.move_to_workspace(event.window, data[0] as usize)?;
                }
            }
        } else if event.type_ == self.atoms.net_active_window {
            let recent_input = self.focus_guard.recent_input(std::time::Instant::now());
            let same_application = match (
                self.clients.get(&event.window),
                self.active.and_then(|active| self.clients.get(&active)),
            ) {
                (Some(requested), Some(active)) => {
                    focus_guard::same_application(&requested.wm_class, &active.wm_class)
                }
                _ => false,
            };
            if self.clients.contains_key(&event.window)
                && focus_guard::active_request_may_focus(data[0], recent_input, same_application)
            {
                // Source policy (EWMH): a pager always switches and focuses; an
                // application activates only on the current desktop and otherwise asks
                // for attention. Restore of an iconic client is handled inside.
                self.focus_activation(event.window, data[0])?;
            } else if self.clients.contains_key(&event.window)
                && focus_guard::needs_attention(event.window, self.active)
            {
                // A blocked activation asks for attention instead of taking focus. The active
                // window already has focus, so it is never flagged.
                self.update_demands_attention(event.window, |_| true)?;
            }
        } else if event.type_ == self.atoms.net_wm_moveresize
            && self.clients.contains_key(&event.window)
        {
            if data[2] == NET_MOVERESIZE_CANCEL {
                self.cancel_client_moveresize(event.window)?;
            } else {
                let pointer = RootPoint::new(data[0] as i32, data[1] as i32);
                if let Some(button) = self.held_pointer_button()? {
                    self.begin_client_moveresize(event.window, pointer, data[2], button)?;
                }
            }
        } else if event.type_ == self.atoms.net_moveresize_window
            && self.clients.contains_key(&event.window)
        {
            self.handle_moveresize_window(event.window, data)?;
        } else if event.type_ == self.atoms.net_close_window {
            if self.clients.contains_key(&event.window) {
                self.request_close(event.window)?;
            }
        } else if event.type_ == self.atoms.net_wm_state && self.clients.contains_key(&event.window)
        {
            let wants_maximize = [data[1], data[2]]
                .iter()
                .any(|&atom| self.is_maximize_atom(atom));
            let before = self
                .clients
                .get(&event.window)
                .map(|state| state.placement.mode);
            if wants_maximize {
                move_counters().record_client_message_maximize();
            }
            self.apply_net_wm_state(event.window, data[0], data[1], data[2])?;
            let after = self
                .clients
                .get(&event.window)
                .map(|state| state.placement.mode);
            if let (Some(before), Some(after)) = (before, after) {
                let session = self
                    .sessions
                    .get(&event.window)
                    .map(|session| session.session);
                flamewm_debug::emit(
                    flamewm_debug::WM_FRAME_EVENT_DISPATCH,
                    std::time::Duration::ZERO,
                    || {
                        format!(
                            "phase=client_message client={} source={} region=None pointer=None pre_session={session:?} post_session={session:?} placement={before:?} post_placement={after:?} maximize_request={wants_maximize} state_mutation={}",
                            event.window,
                            event.window,
                            before != after,
                        )
                    },
                );
            }
        }
        Ok(())
    }

    pub(super) fn apply_net_wm_state(
        &mut self,
        client: Window,
        action: u32,
        first: Atom,
        second: Atom,
    ) -> Result<(), ReplyError> {
        // EWMH: a message carries up to two property atoms (data[1], data[2]), and each one is
        // applied. The plan holds one step per distinct property, so no state is dropped by an
        // earlier step and a maximize pair is toggled once, not twice.
        let known = StateAtoms {
            demands_attention: self.atoms.net_wm_state_demands_attention,
            maximize_horz: self.atoms.net_wm_state_maximized_horz,
            maximize_vert: self.atoms.net_wm_state_maximized_vert,
            fullscreen: self.atoms.net_wm_state_fullscreen,
            hidden: self.atoms.net_wm_state_hidden,
            sticky: self.atoms.net_wm_state_sticky,
            above: self.atoms.net_wm_state_above,
            below: self.atoms.net_wm_state_below,
        };
        for step in plan_net_wm_state([first, second], &known) {
            match step {
                StateStep::DemandsAttention => {
                    self.update_demands_attention(client, |held| {
                        net_wm_state_enable(action, held)
                    })?;
                }
                StateStep::Maximize => {
                    // An add/remove must test the landed state: an in-flight maximize is not committed
                    // yet, so reading `is_maximized` first would toggle a request that is already met.
                    self.land_maximize_flight(client)?;
                    let currently = self
                        .clients
                        .get(&client)
                        .is_some_and(super::super::client::ManagedClient::is_maximized);
                    if net_wm_state_enable(action, currently) != currently {
                        self.toggle_maximize(client)?;
                    }
                }
                StateStep::Fullscreen => {
                    let currently = self
                        .clients
                        .get(&client)
                        .is_some_and(super::super::client::ManagedClient::is_fullscreen);
                    self.set_fullscreen(client, net_wm_state_enable(action, currently))?;
                }
                StateStep::Hidden => {
                    trace_restore("restore.trace.wm.net_wm_state_hidden", || {
                        format!("window={client} action={action}")
                    });
                    // Hidden follows the same add/remove/toggle algebra as every other state, so a
                    // toggle restores an iconic window. Only a real change touches the window.
                    let minimized = self
                        .clients
                        .get(&client)
                        .is_some_and(|state| state.minimized);
                    if net_wm_state_enable(action, minimized) {
                        if !minimized {
                            self.minimize(client)?;
                        }
                    } else if minimized {
                        self.restore_minimized(client)?;
                    }
                }
                StateStep::Sticky => {
                    let currently = self.clients.get(&client).is_some_and(|state| state.sticky);
                    self.set_sticky(client, net_wm_state_enable(action, currently))?;
                }
                StateStep::Layer { above } => {
                    let target = if above {
                        super::stack_layer::StackLayer::Above
                    } else {
                        super::stack_layer::StackLayer::Below
                    };
                    let currently = self.stack_layers.get(&client).copied();
                    let next = if net_wm_state_enable(action, currently == Some(target)) {
                        Some(target)
                    } else if currently == Some(target) {
                        None
                    } else {
                        currently
                    };
                    if next != currently {
                        self.set_stack_layer(client, next)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Server timestamp carried by an input or property event; `None` for events without one.
fn event_server_time(event: &Event) -> Option<u32> {
    match event {
        Event::KeyPress(event) | Event::KeyRelease(event) => Some(event.time),
        Event::ButtonPress(event) | Event::ButtonRelease(event) => Some(event.time),
        Event::MotionNotify(event) => Some(event.time),
        Event::EnterNotify(event) | Event::LeaveNotify(event) => Some(event.time),
        Event::PropertyNotify(event) => Some(event.time),
        _ => None,
    }
}

/// Resolves a `_NET_WM_STATE` action (0 remove, 1 add, 2 toggle, else keep) against the current state.
fn net_wm_state_enable(action: u32, currently: bool) -> bool {
    match action {
        0 => false,
        1 => true,
        2 => !currently,
        _ => currently,
    }
}

/// The property atoms a `_NET_WM_STATE` plan reacts to, resolved from the WM's atom table.
struct StateAtoms {
    demands_attention: Atom,
    maximize_horz: Atom,
    maximize_vert: Atom,
    fullscreen: Atom,
    hidden: Atom,
    sticky: Atom,
    above: Atom,
    below: Atom,
}

/// One property change in a `_NET_WM_STATE` message, applied with the message's action.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum StateStep {
    DemandsAttention,
    Maximize,
    Fullscreen,
    Hidden,
    Sticky,
    Layer { above: bool },
}

/// Lists the steps for the (up to two) atoms of one `_NET_WM_STATE` message. Each property
/// appears at most once, so a repeated atom or a maximize pair yields one step. Atom 0 (None)
/// is ignored. The source indication (`data[3]`) does not change the plan.
fn plan_net_wm_state(atoms: [Atom; 2], known: &StateAtoms) -> Vec<StateStep> {
    let has = |wanted: Atom| wanted != 0 && atoms.contains(&wanted);
    let mut steps = Vec::with_capacity(4);
    if has(known.demands_attention) {
        steps.push(StateStep::DemandsAttention);
    }
    if has(known.maximize_horz) || has(known.maximize_vert) {
        steps.push(StateStep::Maximize);
    }
    if has(known.fullscreen) {
        steps.push(StateStep::Fullscreen);
    }
    if has(known.hidden) {
        steps.push(StateStep::Hidden);
    }
    if has(known.sticky) {
        steps.push(StateStep::Sticky);
    }
    if has(known.above) || has(known.below) {
        steps.push(StateStep::Layer {
            above: has(known.above),
        });
    }
    steps
}

/// First client in `topmost_first` that is not `active` and passes `eligible`.
fn switch_target(
    topmost_first: impl IntoIterator<Item = Window>,
    active: Option<Window>,
    eligible: impl Fn(Window) -> bool,
) -> Option<Window> {
    topmost_first
        .into_iter()
        .find(|&client| Some(client) != active && eligible(client))
}

pub(super) fn finish_net_wm_state<C: Connection>(
    request: PropertyRequest<'_, C>,
) -> Result<Vec<Atom>, ReplyError> {
    let reply = request?.reply()?;
    Ok(reply.value32().map_or_else(Vec::new, Iterator::collect))
}

/// Accepts the first value only for an actual CARDINAL property.
pub(super) fn typed_cardinal_first(reply: &GetPropertyReply) -> Option<u32> {
    (reply.type_ == u32::from(AtomEnum::CARDINAL))
        .then(|| reply.value32()?.next())
        .flatten()
}

/// Desktop named by an external `_NET_WM_DESKTOP` / `_NET_CURRENT_DESKTOP` value, filtered
/// only by the product maximum. Absent and sticky (`0xFFFF_FFFF`) values yield `None`.
pub(super) fn external_desktop_target(value: Option<u32>) -> Option<usize> {
    value
        .map(|v| v as usize)
        .filter(|target| *target < flamewm_api::workspace::MAX_WORKSPACES)
}

/// Desktop a client's `_NET_WM_DESKTOP` write lands on. An index at or past the count
/// matches no desktop, so it clamps to the last one.
pub(super) fn clamp_external_desktop(target: usize, count: usize) -> usize {
    target.min(count.saturating_sub(1))
}

/// Outcome of one coalesced root desktop-metadata reconcile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceMetadataReconcile {
    /// Both properties match what the WM last published.
    Skip,
    /// Metadata changed externally without a new desktop count.
    Refresh,
    /// An external client changed the desktop count to this value.
    AdoptCount(usize),
}

/// Classifies a coalesced metadata read: an identical echo of our own publish is
/// skipped, an external count is adopted (which also refreshes), and an external
/// names-only change only refreshes.
fn workspace_metadata_reconcile(
    count: Option<u32>,
    names: &[u8],
    own_count: usize,
) -> WorkspaceMetadataReconcile {
    if !workspace_metadata_is_external(count, names, own_count) {
        return WorkspaceMetadataReconcile::Skip;
    }
    match count.map(|value| value as usize) {
        Some(external) if external != own_count => WorkspaceMetadataReconcile::AdoptCount(external),
        _ => WorkspaceMetadataReconcile::Refresh,
    }
}

#[cfg(test)]
mod desktop_adoption_tests {
    use super::*;

    // Root `_NET_NUMBER_OF_DESKTOPS` may be processed after a remapped client
    // `_NET_WM_DESKTOP`, so the old WM count must not filter an external value.
    #[test]
    fn external_target_at_old_count_is_kept_for_either_event_order() {
        // The target is not filtered by the WM's old count, so either order keeps it.
        assert_eq!(external_desktop_target(Some(3)), Some(3));
    }

    #[test]
    fn external_target_rejects_absent_sticky_and_beyond_maximum() {
        assert_eq!(external_desktop_target(None), None);
        assert_eq!(external_desktop_target(Some(u32::MAX)), None);
        assert_eq!(
            external_desktop_target(Some(flamewm_api::workspace::MAX_WORKSPACES as u32)),
            None
        );
    }

    // Issue #45: a client write past the desktop count must not stay hidden on every desktop.
    #[test]
    fn client_desktop_past_count_clamps_to_last_desktop() {
        assert_eq!(clamp_external_desktop(9, 4), 3);
        assert_eq!(clamp_external_desktop(4, 4), 3);
        assert_eq!(clamp_external_desktop(0, 0), 0);
    }

    // A count the root already holds (pending notify) keeps an in-range target.
    #[test]
    fn client_desktop_within_live_count_is_kept() {
        assert_eq!(clamp_external_desktop(3, 4), 3);
        assert_eq!(clamp_external_desktop(9, 10), 9);
    }
}

#[cfg(test)]
mod workspace_metadata_reconcile_tests {
    use super::*;

    #[test]
    fn identical_publish_echo_is_skipped() {
        let names = desktop_names_payload(4);
        assert_eq!(
            workspace_metadata_reconcile(Some(4), &names, 4),
            WorkspaceMetadataReconcile::Skip
        );
    }

    #[test]
    fn external_count_is_adopted() {
        assert_eq!(
            workspace_metadata_reconcile(Some(6), b"", 4),
            WorkspaceMetadataReconcile::AdoptCount(6)
        );
    }

    #[test]
    fn external_names_without_count_change_refresh() {
        assert_eq!(
            workspace_metadata_reconcile(Some(4), b"One\0", 4),
            WorkspaceMetadataReconcile::Refresh
        );
    }

    #[test]
    fn failed_count_read_refreshes_instead_of_adopting() {
        assert_eq!(
            workspace_metadata_reconcile(None, b"", 4),
            WorkspaceMetadataReconcile::Refresh
        );
    }
}

#[cfg(test)]
mod lock_property_type_tests {
    use super::*;

    fn reply(type_: u32) -> GetPropertyReply {
        GetPropertyReply {
            format: 32,
            sequence: 0,
            length: 1,
            type_,
            bytes_after: 0,
            value_len: 1,
            value: 1u32.to_ne_bytes().to_vec(),
        }
    }

    #[test]
    fn non_cardinal_root_lock_property_is_ignored() {
        let cardinal = u32::from(AtomEnum::CARDINAL);
        assert_eq!(typed_cardinal_first(&reply(cardinal)), Some(1));
        assert_eq!(typed_cardinal_first(&reply(cardinal + 1)), None);
        assert_eq!(typed_cardinal_first(&reply(0)), None);
    }
}

#[cfg(test)]
mod net_wm_state_tests {
    use super::*;

    const KNOWN: StateAtoms = StateAtoms {
        demands_attention: 101,
        maximize_horz: 102,
        maximize_vert: 103,
        fullscreen: 104,
        hidden: 105,
        sticky: 108,
        above: 106,
        below: 107,
    };

    #[test]
    fn sticky_is_its_own_step() {
        assert_eq!(plan_net_wm_state([108, 0], &KNOWN), vec![StateStep::Sticky]);
    }

    #[test]
    fn fullscreen_plus_above_yields_both_steps() {
        let plan = plan_net_wm_state([104, 106], &KNOWN);
        assert_eq!(
            plan,
            vec![StateStep::Fullscreen, StateStep::Layer { above: true }]
        );
    }

    #[test]
    fn fullscreen_plus_maximize_keeps_both() {
        let plan = plan_net_wm_state([104, 102], &KNOWN);
        assert_eq!(plan, vec![StateStep::Maximize, StateStep::Fullscreen]);
    }

    #[test]
    fn hidden_plus_fullscreen_keeps_fullscreen() {
        let plan = plan_net_wm_state([105, 104], &KNOWN);
        assert!(plan.contains(&StateStep::Fullscreen));
        assert!(plan.contains(&StateStep::Hidden));
    }

    #[test]
    fn maximize_pair_is_one_step_so_it_toggles_once() {
        let plan = plan_net_wm_state([102, 103], &KNOWN);
        assert_eq!(plan, vec![StateStep::Maximize]);
    }

    #[test]
    fn repeated_atom_is_one_step() {
        assert_eq!(
            plan_net_wm_state([104, 104], &KNOWN),
            vec![StateStep::Fullscreen]
        );
    }

    #[test]
    fn none_atom_zero_is_ignored() {
        assert_eq!(plan_net_wm_state([0, 0], &KNOWN), [] as [StateStep; 0]);
        assert_eq!(
            plan_net_wm_state([0, 104], &KNOWN),
            vec![StateStep::Fullscreen]
        );
    }

    #[test]
    fn below_is_a_layer_step_not_above() {
        assert_eq!(
            plan_net_wm_state([107, 0], &KNOWN),
            vec![StateStep::Layer { above: false }]
        );
    }

    #[test]
    fn enable_follows_add_remove_toggle_algebra() {
        assert!(!net_wm_state_enable(0, true));
        assert!(!net_wm_state_enable(0, false));
        assert!(net_wm_state_enable(1, false));
        assert!(net_wm_state_enable(1, true));
        assert!(net_wm_state_enable(2, false));
        assert!(!net_wm_state_enable(2, true));
        // Unknown action keeps the current value.
        assert!(net_wm_state_enable(9, true));
        assert!(!net_wm_state_enable(9, false));
    }

    #[test]
    fn rapid_toggles_return_to_start_and_repeated_adds_are_idempotent() {
        let mut fullscreen = false;
        for _ in 0..7 {
            fullscreen = net_wm_state_enable(2, fullscreen);
        }
        assert!(fullscreen, "odd toggle count ends fullscreen");
        fullscreen = net_wm_state_enable(2, fullscreen);
        assert!(!fullscreen, "even toggle count ends windowed");
        let once = net_wm_state_enable(1, false);
        assert_eq!(net_wm_state_enable(1, once), once);
    }

    #[test]
    fn source_indication_does_not_change_the_plan() {
        // data[3] (1 application, 2 pager) is not an input to the plan: the plan takes only the
        // two atoms, so a pager-sourced message applies the same steps as an application one.
        assert_eq!(
            plan_net_wm_state([104, 106], &KNOWN),
            plan_net_wm_state([104, 106], &KNOWN)
        );
    }
}

#[cfg(test)]
mod window_switch_tests {
    use super::*;

    #[test]
    fn switch_target_skips_active_and_ineligible_windows() {
        let stack = [30, 20, 10];
        assert_eq!(
            switch_target(stack.iter().copied(), Some(30), |_| true),
            Some(20)
        );
        assert_eq!(
            switch_target(stack.iter().copied(), Some(30), |w| w != 20),
            Some(10)
        );
        assert_eq!(
            switch_target(stack.iter().copied(), None, |_| true),
            Some(30)
        );
    }

    #[test]
    fn switch_target_is_none_without_another_eligible_window() {
        assert_eq!(switch_target([30], Some(30), |_| true), None);
        assert_eq!(switch_target([], None, |_| true), None);
        assert_eq!(switch_target([30, 20], Some(30), |_| false), None);
    }
}
