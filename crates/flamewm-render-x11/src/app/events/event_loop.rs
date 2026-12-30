use super::super::window_backdrop::configure_requires_refresh;
use super::*;

const PROPERTY_NOTIFY: c_int = 28;

thread_local! {
    /// Reusable storage for the batch-end action name; see `X11App::emit_batch_end`.
    static BATCH_END_NAME: std::cell::Cell<String> = const { std::cell::Cell::new(String::new()) };
}

#[repr(C)]
struct PropertyEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: Bool,
    display: *mut Display,
    window: Window,
    atom: Atom,
    time: Time,
    state: c_int,
}

/// Delivers a hover change: `leave` gets `inside == false`, `enter` gets `inside == true`.
/// Returns whether any owner handled one of the two notifications.
pub(crate) fn fire_hover_change<F>(
    app: &mut X11App,
    on_action: &mut F,
    document: &mut RuntimeDocument,
    buffers: &mut ActionBuffers,
    change: flamewm_render_core::hover::HoverChange,
    pointer: (i32, i32),
    time_ms: u64,
) -> Result<bool, String>
where
    F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
{
    let scale = document.ui_scale();
    let mut fired = false;
    if let Some(left) = change.leave {
        let mut event = action_event(
            scale,
            ActionPhase::Hover,
            0,
            pointer,
            false,
            time_ms,
            None,
            0,
        );
        fired |= fire_node(app, on_action, document, buffers, left, &mut event)?;
    }
    if let Some(entered) = change.enter {
        let mut event = action_event(
            scale,
            ActionPhase::Hover,
            0,
            pointer,
            true,
            time_ms,
            None,
            0,
        );
        fired |= fire_node(app, on_action, document, buffers, entered, &mut event)?;
    }
    Ok(fired)
}

/// A primary-button release as the event loop sees it: a real ButtonRelease, or a synthetic one for
/// a release that never arrived (`lost`).
#[derive(Clone, Copy)]
struct PrimaryRelease {
    button: u32,
    x: i32,
    y: i32,
    time: u64,
    state: u32,
    lost: bool,
}

/// The obscured state to report, or `None` when nothing changed. The first report always emits so
/// a window that maps visible (the default state) still delivers its initial visibility.
fn visibility_to_emit(announced: bool, previous: bool, obscured: bool) -> Option<bool> {
    (!announced || obscured != previous).then_some(obscured)
}

impl X11App {
    fn update_obscured(&mut self, fully_obscured: bool, hidden: bool) {
        let previous = self.visibility_fully_obscured || self.state_hidden;
        self.visibility_fully_obscured = fully_obscured;
        self.state_hidden = hidden;
        let obscured = fully_obscured || hidden;
        if let Some(obscured) = visibility_to_emit(self.visibility_announced, previous, obscured) {
            self.visibility_announced = true;
            self.pending_visibility = Some(obscured);
            if !obscured && previous {
                // Uncover from any source (VisibilityNotify, Expose, _NET_WM_STATE, map). Paints and
                // visual deadlines skipped while suspended left work pending; one latched Full repaint
                // runs refresh_window_backdrop, which recaptures when due or re-arms backdrop_deadline.
                self.mark_full();
            }
        }
    }

    /// Fully covered or hidden: nothing this window paints is visible, so purely visual deadlines
    /// (the backdrop refresh) are not waited on. Input and XDnd waits are never gated by this.
    pub(crate) fn visually_suspended(&self) -> bool {
        self.visibility_fully_obscured || self.state_hidden
    }

    unsafe fn read_state_hidden(&self) -> Option<bool> {
        let mut offset = 0;
        loop {
            let mut actual_type = 0;
            let mut format = 0;
            let mut count = 0;
            let mut remaining = 0;
            let mut data = std::ptr::null_mut();
            // SAFETY: the display and window are live and all output pointers are valid.
            let status = unsafe {
                crate::xlib_ext::XGetWindowProperty(
                    self.display,
                    self.window,
                    self.net_wm_state,
                    offset,
                    64,
                    0,
                    XA_ATOM,
                    &mut actual_type,
                    &mut format,
                    &mut count,
                    &mut remaining,
                    &mut data,
                )
            };
            let valid =
                status == 0 && (actual_type == 0 || (actual_type == XA_ATOM && format == 32));
            let found = valid
                && !data.is_null()
                && unsafe {
                    std::slice::from_raw_parts(data.cast::<Atom>(), count as usize)
                        .contains(&self.net_wm_state_hidden)
                };
            if !data.is_null() {
                // SAFETY: XGetWindowProperty allocated the buffer.
                unsafe { XFree(data.cast()) };
            }
            if !valid {
                return None;
            }
            if found {
                return Some(true);
            }
            if remaining == 0 {
                return Some(false);
            }
            if count == 0 {
                return None;
            }
            offset += count as std::os::raw::c_long;
        }
    }

    /// Ends a primary-button press the way ButtonRelease always has: an active range drag emits its
    /// final value, then the pressed node gets its Release. A lost release takes the same path with
    /// `inside == false`, so owners treat it as a cancel and no click fires. Returns the hit under the
    /// release point and the node that received the Release.
    fn end_primary_press<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
        buffers: &mut ActionBuffers,
        release: PrimaryRelease,
    ) -> Result<(Option<u32>, Option<u32>), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        let scale = document.ui_scale();
        self.scrollbar_drag = None;
        if let Some((drag_index, track_x, track_w, min, max)) = self.range_drag.take() {
            let mut text = std::mem::take(&mut buffers.payload);
            range_drag_text(
                track_x,
                track_w,
                min,
                max,
                release.x as f32 / scale,
                &mut text,
            );
            let mut event = action_event(
                scale,
                ActionPhase::Release,
                release.button,
                (release.x, release.y),
                !release.lost,
                release.time,
                Some(text),
                release.state,
            );
            fire_node(self, on_action, document, buffers, drag_index, &mut event)?;
            reclaim_payload(buffers, &mut event);
        }
        self.pointer_button = None;
        let hit = self.hit_test(document, release.x as f32, release.y as f32);
        let dispatch = self.interaction.active.take();
        if let Some(index) = dispatch {
            let mut event = action_event(
                scale,
                ActionPhase::Release,
                release.button,
                (release.x, release.y),
                !release.lost && hit == Some(index),
                release.time,
                None,
                release.state,
            );
            fire_node(self, on_action, document, buffers, index, &mut event)?;
        }
        Ok((hit, dispatch))
    }

    /// Takes the hover change queued by a post-layout re-test and delivers it. Returns true when
    /// an owner handled the change, so the caller repaints the owners' response once. Also called
    /// by the reactor turn, which would otherwise block on a final hover state queued by its paint.
    pub(super) fn flush_pending_hover<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
        buffers: &mut ActionBuffers,
    ) -> Result<bool, String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        let pending = std::mem::take(&mut self.pending_hover);
        if pending.is_empty() {
            return Ok(false);
        }
        let pointer = self.pointer_pos.unwrap_or((0, 0));
        let fired = fire_hover_change(self, on_action, document, buffers, pending, pointer, 0)?;
        // No owner handled the change: the changed node has no action, so no document edit or
        // damage exists and an input repaint would only rebuild the command list to skip it.
        if fired {
            self.mark_input_repaint();
        }
        Ok(fired)
    }

    /// Ends a drained input burst: deliver the owner's held batch actions, paint the coalesced
    /// damage, then deliver the hover and resize work that paint queued and paint their response.
    /// Shared by the event-loop tail and the input paths that return early before it runs.
    ///
    /// # Safety
    ///
    /// The caller owns the live X11 display, window and backbuffer for this app.
    unsafe fn settle_input_burst<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
        buffers: &mut ActionBuffers,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        self.emit_batch_end(document, on_action)?;
        unsafe { self.redraw_if_dirty(document)? };
        // A post-layout re-test may have moved hover: deliver it, then repaint once for the
        // owners' response. The repaint is input-only, so it cannot re-test again.
        if self.flush_pending_hover(document, on_action, buffers)? {
            unsafe { self.redraw_if_dirty(document)? };
        }
        unsafe { self.flush_pending_window_resize(document, on_action)? };
        // The settled-size hand-off latches a full repaint: paint it here, once.
        unsafe { self.redraw_if_dirty(document)? };
        Ok(())
    }

    /// Reports the end of a drained X batch to the reactor owner, when this app has one. The action
    /// carries no input: the owner delivers what it held back during the batch.
    fn emit_batch_end<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        if !crate::runtime::BatchEndScope::owns(self) {
            return Ok(());
        }
        // The action name is owned by `ActionEvent`, so the buffer is taken from a thread-local
        // slot, filled in place and returned after the callback. After the first batch end the
        // slot keeps its capacity and no allocation happens per batch.
        let mut action = BATCH_END_NAME.with(|slot| slot.take());
        action.clear();
        action.push_str(crate::runtime::BATCH_END_ACTION);
        let mut event = ActionEvent {
            action,
            phase: ActionPhase::Release,
            button: 0,
            modifiers: 0,
            x: 0.0,
            y: 0.0,
            inside: false,
            time_ms: 0,
            text: None,
        };
        let scale = document.ui_scale();
        let result = self.with_callback_text(scale, || on_action(&event, document));
        let action = std::mem::take(&mut event.action);
        BATCH_END_NAME.with(|slot| slot.set(action));
        result
    }

    /// Batch end for an early single-event return: reported only when the X queue has drained.
    fn end_batch_if_drained<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        // SAFETY: the display is live; the queue probe does not consume events.
        if unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } <= 0 {
            self.emit_batch_end(document, on_action)
        } else {
            Ok(())
        }
    }

    pub(crate) unsafe fn event_loop<F>(
        &mut self,
        document: &mut RuntimeDocument,
        on_action: &mut F,
    ) -> Result<(), String>
    where
        F: FnMut(&ActionEvent, &mut RuntimeDocument) -> Result<(), String>,
    {
        // No unconditional redraw on entry: presenters start from the
        // retained scene; damage/expose drive paints via redraw_if_dirty.
        let mut buffers = ActionBuffers::default();
        loop {
            let mut event = MaybeUninit::<XEvent>::uninit();
            // SAFETY: XNextEvent initializes the supplied XEvent storage before returning.
            unsafe { XNextEvent(self.display, event.as_mut_ptr()) };
            // SAFETY: XNextEvent wrote a complete XEvent into the MaybeUninit storage.
            let mut event = unsafe { event.assume_init() };
            // The input method sees every event first. One it consumes (a dead key, a Compose
            // prefix, an IME key, or XIM protocol traffic) is not dispatched.
            if self.text_input.filter(&mut event) {
                if self.single_event {
                    self.end_batch_if_drained(document, on_action)?;
                    return Ok(());
                }
                continue;
            }
            // Root raw presses carry no window of ours; handle them before the window filter.
            // SAFETY: type_ is the common discriminator at the start of every XEvent variant.
            if unsafe { event.type_ } == GENERIC_EVENT {
                if Some(unsafe { generic_cookie(&event) }.extension)
                    == self.press_selection.opcode()
                {
                    // SAFETY: the event is a GenericEvent of the selected XI extension.
                    unsafe { self.record_raw_press(&event) };
                }
                if self.single_event {
                    self.end_batch_if_drained(document, on_action)?;
                    return Ok(());
                }
                continue;
            }
            if unsafe { crate::app::cursor::sync_cursor_resource_event(self.display, &event) } {
                if self.single_event {
                    self.end_batch_if_drained(document, on_action)?;
                    return Ok(());
                }
                continue;
            }
            // The compositor republished the device scale on the root (or removed it): re-read it and
            // re-lay out. Handled before the window filter, which would put the root event back.
            if self.follow_device_scale
                && unsafe { crate::device_scale::is_scale_event(self.display, &event) }
            {
                unsafe { self.apply_device_scale_change(document)? };
                if self.single_event {
                    self.end_batch_if_drained(document, on_action)?;
                    return Ok(());
                }
                continue;
            }
            // Root stacking changes and damage on frames behind a live window backdrop carry no
            // window of ours; handle them before the window filter, which would put them back.
            if self.note_live_backdrop_event(&event) {
                if self.single_event {
                    self.end_batch_if_drained(document, on_action)?;
                    return Ok(());
                }
                continue;
            }
            // SAFETY: type_ is the common discriminator at the start of every XEvent variant.
            if unsafe { event.type_ } == MAPPING_NOTIFY {
                // Keymap changed (layout switch, setxkbmap, xmodmap). Refresh Xlib's cache so
                // later KeyPress decoding uses the new keysyms. Mapping events carry no window,
                // so they are handled before the window filter, which would put them back forever
                // in single-event mode.
                // SAFETY: the discriminator selects XMappingEvent; the copy is a valid event.
                let mut mapping = unsafe { event.xmapping };
                if mapping.request != MAPPING_POINTER {
                    // SAFETY: the display and event are live; Xlib only updates its keymap cache.
                    unsafe { XRefreshKeyboardMapping(&mut mapping) };
                }
                if self.single_event {
                    self.end_batch_if_drained(document, on_action)?;
                    return Ok(());
                }
                continue;
            }
            // SAFETY: xany is the common XEvent prefix and is valid for every event type.
            if self.single_event && unsafe { event.xany.window } != self.window {
                // Nothing else reads this display, so an event for another window is dropped.
                // Putting it back would hand the same event to the next pass forever: the loop
                // spins at full CPU and never reads input, paints or resizes again.
                note_foreign_event_dropped(&event);
                self.end_batch_if_drained(document, on_action)?;
                return Ok(());
            }
            // SAFETY: type_ is the common discriminator at the start of every XEvent variant.
            match unsafe { event.type_ } {
                EXPOSE => {
                    // The bound backbuffer already restored the exposed pixels when it holds the
                    // last frame at the current size. Otherwise a retained scene can predate a size
                    // or document change (a shrink), so the last Expose of a run relayouts and
                    // repaints. Coalesce counts.
                    // Latch the repaint instead of painting per run: a drained batch of Expose
                    // runs paints once at the queue-empty point below. Every Expose rect is merged
                    // (the batch may split one area into several events), and mark_dirty keeps
                    // damage pending, so the reactor wait stays at zero until that paint consumes it.
                    if unsafe { event.xexpose.count } == 0 && self.visibility_fully_obscured {
                        // An Expose means pixels are visible again: clear a stale fully-obscured flag
                        // so a paint gated by a lost VisibilityNotify cannot freeze the window.
                        self.update_obscured(false, self.state_hidden);
                        self.mark_full();
                    }
                    if !self.exposure_restored_by_background() {
                        // SAFETY: type_ selects the XExposeEvent variant of the union.
                        let (x, y, width, height) = unsafe {
                            (
                                event.xexpose.x,
                                event.xexpose.y,
                                event.xexpose.width,
                                event.xexpose.height,
                            )
                        };
                        let rect = Rect::new(x as f32, y as f32, width as f32, height as f32);
                        self.pending_expose = Some(
                            self.pending_expose
                                .unwrap_or(SurfaceDamage::None)
                                .merge(SurfaceDamage::Region(rect)),
                        );
                        self.mark_dirty(SurfaceDamage::Region(rect));
                    }
                }
                VISIBILITY_NOTIFY => {
                    // Every window selects VisibilityChangeMask (window_event_mask). Dispatched with the other
                    // window-level hand-offs below, so the host sees the latest verdict per turn.
                    // SAFETY: type_ selects the XVisibilityEvent variant of the union.
                    let state = unsafe { event.xvisibility.state };
                    let was_covered = self.visibility_fully_obscured;
                    let fully_obscured = state == VISIBILITY_FULLY_OBSCURED;
                    // The uncover is the recovery point for the hidden flag: re-read it so a missed
                    // PropertyNotify cannot keep a painted-out window gated.
                    let hidden = if !fully_obscured && self.state_hidden {
                        unsafe { self.read_state_hidden() }.unwrap_or(self.state_hidden)
                    } else {
                        self.state_hidden
                    };
                    self.update_obscured(fully_obscured, hidden);
                    if was_covered && !self.visibility_fully_obscured {
                        // Paints skipped while covered left their damage latched; the uncover
                        // repaints the whole scene once.
                        self.mark_full();
                    }
                }
                PROPERTY_NOTIFY if self.net_wm_state != 0 => {
                    // SAFETY: PropertyNotify has the XPropertyEvent layout.
                    let property = unsafe { &*(&event as *const XEvent).cast::<PropertyEvent>() };
                    if property.window == self.window && property.atom == self.net_wm_state {
                        // SAFETY: this app owns the live display and window.
                        if let Some(hidden) = unsafe { self.read_state_hidden() } {
                            self.update_obscured(self.visibility_fully_obscured, hidden);
                        }
                    }
                }
                FOCUS_OUT => {
                    // SAFETY: type_ selects the XFocusChangeEvent variant of the union.
                    let focus = unsafe { event.xfocus };
                    // Grab transitions (pointer or keyboard grab, menus) are not focus loss, and focus
                    // moving into a child window of ours is not loss either.
                    if focus_out_is_focus_loss(focus.mode, focus.detail) {
                        self.pending_focus = Some(false);
                        // A press in progress can lose its release to focus loss: end it now as a
                        // lost release at the last known pointer position. A pointer crossing is not
                        // that loss: the held press still gets its real release (see `focus_out_ends_press`).
                        if let Some(button) = self
                            .pointer_button
                            .filter(|_| focus_out_ends_press(focus.mode, focus.detail))
                        {
                            let (x, y) = self.pointer_pos.unwrap_or((0, 0));
                            self.end_primary_press(
                                document,
                                on_action,
                                &mut buffers,
                                PrimaryRelease {
                                    button,
                                    x,
                                    y,
                                    time: 0,
                                    state: 0,
                                    lost: true,
                                },
                            )?;
                            self.mark_input_repaint();
                        }
                    }
                }
                FOCUS_IN => {
                    // SAFETY: type_ selects the XFocusChangeEvent variant of the union.
                    let focus = unsafe { event.xfocus };
                    // The exact mirror of the loss filter: a grab (menu, pointer grab) is not a
                    // real focus gain, and focus moving to a child window is not a gain either.
                    if focus_in_is_focus_gain(focus.mode, focus.detail) {
                        self.pending_focus = Some(true);
                    }
                }
                MAP_NOTIFY => {
                    // Native presenter: MapNotify advances Painted -> Mapped.
                    // Stray MapNotify in any other state is ignored, never an error.
                    let _ = self.note_mapped();
                    // A map starts the window uncovered until the server reports otherwise, so the
                    // first paint after a remap is never gated by a stale covered flag from before
                    // the unmap. The server's VisibilityNotify after the map corrects it.
                    // SAFETY: the XMapEvent prefix is the common XAnyEvent window field.
                    if unsafe { event.xany.window } == self.window {
                        self.mapped_window_backdrop();
                        let hidden = if self.net_wm_state != 0 {
                            unsafe { self.read_state_hidden() }.unwrap_or(false)
                        } else {
                            false
                        };
                        self.update_obscured(false, hidden);
                    }
                }
                CONFIGURE_NOTIFY => {
                    // Any configure may be a move: the cached root origin is stale until re-queried.
                    self.root_origin = None;
                    // Reconcile-only: adopt the WM-driven size into retained
                    // state (recreate backbuffer, mark Full, shape follows).
                    // No XMoveResizeWindow echo: the native move is owned by
                    // SurfaceController::move_resize only.
                    // Coalesce: a drag queues many ConfigureNotify; only the newest size is adopted.
                    let window = self.window;
                    let display = self.display;
                    let configure = newest_configure(unsafe { event.xconfigure }, || {
                        if unsafe { XEventsQueued(display, QUEUED_AFTER_READING) } <= 0 {
                            return None;
                        }
                        let mut peeked = MaybeUninit::<XEvent>::uninit();
                        // SAFETY: XPeekEvent initializes the supplied XEvent storage.
                        unsafe { XPeekEvent(display, peeked.as_mut_ptr()) };
                        // SAFETY: XPeekEvent wrote a complete XEvent into the storage.
                        let peeked = unsafe { peeked.assume_init() };
                        // SAFETY: type_ and xany are the common XEvent prefix.
                        if unsafe { peeked.type_ } != CONFIGURE_NOTIFY
                            // SAFETY: xany is valid after checking the common prefix.
                            || unsafe { peeked.xany.window } != window
                        {
                            return None;
                        }
                        let mut queued = MaybeUninit::<XEvent>::uninit();
                        // SAFETY: XNextEvent removes the exact event XPeekEvent reported.
                        unsafe { XNextEvent(display, queued.as_mut_ptr()) };
                        // SAFETY: the removed event was checked as CONFIGURE_NOTIFY above.
                        Some(unsafe { queued.assume_init().xconfigure })
                    });
                    let width = configure.width.max(1) as u32;
                    let height = configure.height.max(1) as u32;
                    if let Some(state) = self.window_backdrop.as_mut() {
                        let key = (
                            configure.x,
                            configure.y,
                            width,
                            height,
                            configure.above as u64,
                        );
                        if configure_requires_refresh(state.last_configure, key) {
                            state.last_configure = Some(key);
                            self.mark_window_backdrop_stale();
                            self.request_window_backdrop_refresh();
                        }
                    }
                    if width != self.width || height != self.height {
                        let (old_width, old_height) = (self.width, self.height);
                        self.width = width;
                        self.height = height;
                        // SAFETY: The display, window, and retained backbuffer belong to this app.
                        if let Err(error) = unsafe { self.recreate_backbuffer() } {
                            // Keep the stored size equal to the last good backbuffer. The next
                            // configure then differs from it and recreates again.
                            self.width = old_width;
                            self.height = old_height;
                            return Err(error);
                        }
                        // Sync the engine's live viewport cell now, at adoption, so later
                        // events in this same batch (e.g. keyboard reveal) read the new
                        // extent instead of waiting for the settle redraw (render.rs).
                        let scale = document.ui_scale();
                        document.set_live_viewport((
                            self.width as f32 / scale,
                            self.height as f32 / scale,
                        ));
                        self.pending_window_resize = Some((width, height));
                        // Shrink only once the resize has settled (no queued X events).
                        // SAFETY: display is live; the queue probe does not consume events.
                        if unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } <= 0 {
                            unsafe { self.shrink_backbuffer_if_settled()? };
                        }
                        self.mark_full();
                        // SAFETY: window and display are live; mask follows resize.
                        unsafe { self.refresh_shape_mask(document) };
                    }
                }
                MOTION_NOTIFY => {
                    // Pointer motion can arrive much faster than a full scene redraw.
                    // Always consume the newest queued motion for this window before
                    // mutating layout/painting so interaction never trails behind the
                    // physical pointer by a backlog of stale coordinates.
                    // SAFETY: The discriminator identifies XMotionEvent in this match arm.
                    let mut motion = unsafe { event.xmotion };
                    loop {
                        // Only coalesce contiguous MotionNotify events. Do not
                        // search past ButtonRelease/other events, because doing
                        // so would violate X event ordering and could extend a
                        // drag beyond its release point. QUEUED_AFTER_READING also
                        // pulls already-arrived socket input into Xlib when the
                        // in-memory queue empties, preventing a nested X server
                        // from feeding us stale motion one packet at a time.
                        // SAFETY: self.display is the live display used by this event loop.
                        if unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } <= 0 {
                            break;
                        }
                        let mut peeked = MaybeUninit::<XEvent>::uninit();
                        // SAFETY: XPeekEvent initializes the supplied XEvent storage.
                        unsafe { XPeekEvent(self.display, peeked.as_mut_ptr()) };
                        // SAFETY: XPeekEvent wrote a complete XEvent into the storage.
                        let peeked = unsafe { peeked.assume_init() };
                        // SAFETY: type_ and xany are the common XEvent prefix.
                        if unsafe { peeked.type_ } != MOTION_NOTIFY
                            // SAFETY: xany is valid for the event after checking its common prefix.
                            || unsafe { peeked.xany.window } != self.window
                        {
                            break;
                        }
                        let mut queued = MaybeUninit::<XEvent>::uninit();
                        // SAFETY: XNextEvent initializes the supplied XEvent storage.
                        unsafe { XNextEvent(self.display, queued.as_mut_ptr()) };
                        // SAFETY: The peeked event established a contiguous same-window motion
                        // event; XNextEvent removes that exact event from the queue.
                        let queued = unsafe { queued.assume_init() };
                        // SAFETY: The contiguous event was checked as MOTION_NOTIFY above.
                        motion = unsafe { queued.xmotion };
                    }
                    // A recorded press whose release never arrived: the state mask of this motion says the
                    // button is up, so end the press before this motion is delivered. Held buttons pass.
                    if let Some(button) = self.pointer_button
                        && !button_still_held(
                            u8::try_from(button).unwrap_or(u8::MAX),
                            motion.state as u16,
                        )
                    {
                        self.end_primary_press(
                            document,
                            on_action,
                            &mut buffers,
                            PrimaryRelease {
                                button,
                                x: motion.x,
                                y: motion.y,
                                time: motion.time as u64,
                                state: motion.state,
                                lost: true,
                            },
                        )?;
                        self.mark_input_repaint();
                    }
                    // Scrollbar thumb drag: track the pointer for the held button, without hover
                    // dispatch, and clamp the offset from the same track/thumb geometry paint uses.
                    if let Some(drag) = self.scrollbar_drag {
                        let scale = document.ui_scale();
                        let (sx, sy) =
                            pointer_sample_point(motion.x as f32, motion.y as f32, scale);
                        let moved = self.layout.as_ref().is_some_and(|layout| {
                            apply_scrollbar_drag(layout, document, drag, sx, sy)
                        });
                        self.pointer_pos = Some((motion.x, motion.y));
                        if moved {
                            self.mark_input_repaint();
                        }
                        if !self.input_backlog() {
                            unsafe { self.settle_input_burst(document, on_action, &mut buffers)? };
                            if self.single_event {
                                return Ok(());
                            }
                        }
                        continue;
                    }
                    // A duplicate motion at the same coordinates cannot change the hit result:
                    // `pointer_pos` is only ever stored together with a hit test of that position,
                    // and document-driven changes are retested after paint (retest_hover_after_paint).
                    let hover = if self.pointer_pos == Some((motion.x, motion.y)) {
                        self.interaction.hover
                    } else {
                        self.hit_test(document, motion.x as f32, motion.y as f32)
                    };
                    let previous_hover = self.interaction.hover;
                    let changed = hover != previous_hover;
                    self.interaction.hover = hover;
                    self.pointer_pos = Some((motion.x, motion.y));
                    // The cursor shape is a pure function of the hovered node: re-resolving it
                    // on every motion event is wasted work when the hover target did not move.
                    if changed {
                        self.update_cursor(document, hover);
                    }
                    // Range drag: active node is a slider track; emit semantic
                    // delta via existing ActionEvent path (Motion, text=value).
                    if let Some((drag_index, track_x, track_w, min, max)) = self.range_drag {
                        let scale = document.ui_scale();
                        let mut text = std::mem::take(&mut buffers.payload);
                        // Centre-sampled like the hit test and the scrollbar drag, so the value
                        // matches the node the hover was computed from.
                        let (sample_x, _) =
                            pointer_sample_point(motion.x as f32, motion.y as f32, scale);
                        range_drag_text(track_x, track_w, min, max, sample_x, &mut text);
                        let mut event = action_event(
                            scale,
                            ActionPhase::Motion,
                            self.pointer_button.unwrap_or(1),
                            (motion.x, motion.y),
                            hover == Some(drag_index),
                            motion.time as u64,
                            Some(text),
                            motion.state,
                        );
                        let fired = fire_node(
                            self,
                            on_action,
                            document,
                            &mut buffers,
                            drag_index,
                            &mut event,
                        )?;
                        reclaim_payload(&mut buffers, &mut event);
                        if fired {
                            // Coverage of a fired slider action by a document revision or damage bump
                            // cannot be proven from this path, so the input repaint is owed when it fired.
                            self.mark_input_repaint();
                            // A burst coalesces until the queue drains; the drained hand-off must
                            // run here because `continue` skips the event-loop tail.
                            if !self.input_backlog() {
                                unsafe {
                                    self.settle_input_burst(document, on_action, &mut buffers)?
                                };
                                if self.single_event {
                                    return Ok(());
                                }
                            }
                            continue;
                        }
                    }
                    if let (Some(button), Some(index)) =
                        (self.pointer_button, self.interaction.active)
                    {
                        let mut event = action_event(
                            document.ui_scale(),
                            ActionPhase::Motion,
                            button,
                            (motion.x, motion.y),
                            hover == Some(index),
                            motion.time as u64,
                            None,
                            motion.state,
                        );
                        // fire_node reports dispatch, not a visible change; see `motion_needs_repaint`.
                        fire_node(self, on_action, document, &mut buffers, index, &mut event)?;
                        if motion_needs_repaint(changed) {
                            self.mark_input_repaint();
                        }
                    } else {
                        // The node the pointer left gets its leave before the new node's hover,
                        // so a list owner clears the stale row on the surface that painted it.
                        if changed {
                            fire_hover_change(
                                self,
                                on_action,
                                document,
                                &mut buffers,
                                flamewm_render_core::hover::HoverChange {
                                    leave: previous_hover,
                                    enter: None,
                                },
                                (motion.x, motion.y),
                                motion.time as u64,
                            )?;
                        }
                        // Hover is a *pointer-position* event, not only an enter event.
                        // Radial controls can cross distinct polar sectors while hit-testing
                        // the same retained node. Dispatch on each motion and let semantic
                        // owners deduplicate unchanged state. Only changes of hovered node
                        // force a renderer redraw; actual document mutations carry damage.
                        if let Some(index) = hover.filter(|index| {
                            let owner_tracks_position = hover_owner_tracks_position(
                                &document.compiled().nodes[*index as usize].action,
                            );
                            hover_dispatch_needed(changed, owner_tracks_position)
                        }) {
                            let mut event = action_event(
                                document.ui_scale(),
                                ActionPhase::Hover,
                                0,
                                (motion.x, motion.y),
                                true,
                                motion.time as u64,
                                None,
                                motion.state,
                            );
                            fire_node(self, on_action, document, &mut buffers, index, &mut event)?;
                        }
                        if motion_needs_repaint(changed) {
                            self.mark_input_repaint();
                        }
                    }
                }
                ENTER_NOTIFY => {
                    // SAFETY: The discriminator identifies XCrossingEvent in this match arm.
                    let crossing = unsafe { event.xcrossing };
                    // Grab crossings are not pointer movement over an item; skip them like
                    // the press/release path does, and let the next motion or retest settle hover.
                    if crossing_tracks_hover(crossing.mode) {
                        // Same hit-test/changed/repaint path as MOTION_NOTIFY, so a still pointer
                        // resting on an item hovers as soon as the pointer enters the window.
                        self.pointer_pos = Some((crossing.x, crossing.y));
                        let hover = self.hit_test(document, crossing.x as f32, crossing.y as f32);
                        let changed = hover != self.interaction.hover;
                        self.interaction.hover = hover;
                        if changed {
                            self.update_cursor(document, hover);
                        }
                        if self.pointer_button.is_none()
                            && let Some(index) = hover
                        {
                            let mut event = action_event(
                                document.ui_scale(),
                                ActionPhase::Hover,
                                0,
                                (crossing.x, crossing.y),
                                true,
                                crossing.time as u64,
                                None,
                                crossing.state,
                            );
                            fire_node(self, on_action, document, &mut buffers, index, &mut event)?;
                        }
                        if changed {
                            self.mark_input_repaint();
                        }
                    }
                }
                LEAVE_NOTIFY => {
                    // SAFETY: The discriminator identifies XCrossingEvent in this match arm.
                    let crossing = unsafe { event.xcrossing };
                    // A grab activating (menu popup, file drag) can leave the pointer resting where it
                    // was, and the paired EnterNotify(NotifyUngrab) is ignored above, so that leave is
                    // skipped. A NotifyUngrab leave is real: the pointer is elsewhere when the grab ends.
                    if crossing_tracks_leave(crossing.mode) {
                        // A queued hover enter must reach its owner before the leave, or it would
                        // fire after the pointer left and leave a stuck highlight. Deliver it
                        // while the last inside position is still known, not at (0, 0).
                        self.flush_pending_hover(document, on_action, &mut buffers)?;
                        self.pointer_pos = None;
                        let left = self.interaction.hover.take();
                        self.set_cursor(CursorKind::Default);
                        if let Some(index) = left {
                            // Leave is a hover with `inside == false` on the node that was
                            // hovered, so owners reset their per-list highlight without a new
                            // action kind.
                            let mut event = action_event(
                                document.ui_scale(),
                                ActionPhase::Hover,
                                0,
                                (crossing.x, crossing.y),
                                false,
                                crossing.time as u64,
                                None,
                                crossing.state,
                            );
                            fire_node(self, on_action, document, &mut buffers, index, &mut event)?;
                            self.mark_input_repaint();
                        }
                    }
                }
                KEY_PRESS => {
                    // SAFETY: The discriminator identifies XKeyEvent in this match arm.
                    let key = unsafe { event.xkey };
                    // SAFETY: The discriminator identifies XKeyEvent in this match arm.
                    let (symbol, typed_symbol) = unsafe { key_symbols(&key) };
                    // Text from the input method (dead keys, Compose, Unicode, IME commits). None
                    // falls back to the keysym's own character.
                    let input_text = self.text_input.lookup(&key);
                    emit_typed_key(
                        self,
                        &key,
                        typed_symbol,
                        input_text.as_deref(),
                        ActionPhase::Press,
                        document,
                        on_action,
                        &mut buffers,
                    )?;
                    self.sync_keyboard_focus(document);
                    let ctrl = key.state & CONTROL_MASK != 0;
                    let alt = key.state & MOD1_MASK != 0;
                    let super_key = key.state & MOD4_MASK != 0;
                    let action = if alt && symbol == XK_TAB {
                        self.super_chord_used |= super_key;
                        Some("keyboard.alt-tab")
                    } else if ctrl && !alt && !super_key && symbol == XK_SPACE {
                        Some("keyboard.start.1")
                    } else if ctrl && super_key {
                        self.super_chord_used = true;
                        match symbol {
                            XK_LEFT => Some("keyboard.desktop.left.0"),
                            XK_RIGHT => Some("keyboard.desktop.right.0"),
                            XK_UP => Some("keyboard.desktop.up.0"),
                            XK_DOWN => Some("keyboard.desktop.down.0"),
                            _ => None,
                        }
                    } else if alt && !ctrl && !super_key {
                        match symbol {
                            XK_LEFT => Some("keyboard.desktop.left.1"),
                            XK_RIGHT => Some("keyboard.desktop.right.1"),
                            XK_UP => Some("keyboard.desktop.up.1"),
                            XK_DOWN => Some("keyboard.desktop.down.1"),
                            _ => None,
                        }
                    } else {
                        if super_key && symbol != XK_SUPER_L && symbol != XK_SUPER_R {
                            self.super_chord_used = true;
                        }
                        None
                    };
                    if let Some(action) = action {
                        let mut event = action_event(
                            document.ui_scale(),
                            ActionPhase::Release,
                            0,
                            (key.x, key.y),
                            true,
                            key.time as u64,
                            None,
                            key.state,
                        );
                        fire_static(self, on_action, document, &mut buffers, action, &mut event)?;
                        self.mark_input_repaint();
                    } else if inserts_text(key.state)
                        && let Some(text) = keyboard_text(typed_symbol, input_text.as_deref())
                    {
                        let mut event = action_event(
                            document.ui_scale(),
                            ActionPhase::Release,
                            0,
                            (key.x, key.y),
                            true,
                            key.time as u64,
                            Some(text),
                            key.state,
                        );
                        fire_static(
                            self,
                            on_action,
                            document,
                            &mut buffers,
                            "keyboard.input",
                            &mut event,
                        )?;
                        self.mark_input_repaint();
                    }
                }
                KEY_RELEASE => {
                    // SAFETY: The discriminator identifies XKeyEvent in this match arm.
                    let key = unsafe { event.xkey };
                    // SAFETY: The discriminator identifies XKeyEvent in this match arm.
                    let (symbol, typed_symbol) = unsafe { key_symbols(&key) };
                    emit_typed_key(
                        self,
                        &key,
                        typed_symbol,
                        None,
                        ActionPhase::Release,
                        document,
                        on_action,
                        &mut buffers,
                    )?;
                    // A release can change the app's state (Escape clears a search) without any
                    // paint path marking damage; repaint through the planner so the screen follows.
                    // The planner bounds the repaint to the changed commands; a Full latch here
                    // would repaint the whole window for every key release.
                    self.mark_input_repaint();
                    if symbol == XK_SUPER_L || symbol == XK_SUPER_R {
                        if !self.super_chord_used {
                            let mut event = action_event(
                                document.ui_scale(),
                                ActionPhase::Release,
                                0,
                                (key.x, key.y),
                                true,
                                key.time as u64,
                                None,
                                key.state,
                            );
                            fire_static(
                                self,
                                on_action,
                                document,
                                &mut buffers,
                                "keyboard.start.0",
                                &mut event,
                            )?;
                            self.mark_input_repaint();
                        }
                        self.super_chord_used = false;
                    }
                }
                BUTTON_PRESS => {
                    // SAFETY: The discriminator identifies XButtonEvent in this match arm.
                    let button = unsafe { event.xbutton };
                    let raw = pointer_button_from_raw(button.button);
                    if desktop_takes_focus_on_press(self.role, button.button) {
                        // SAFETY: The X11App owns the live display and mapped
                        // desktop window; focus changes only after a real
                        // primary button press, never on ordinary mouse motion.
                        unsafe {
                            crate::surface_controller::raw_press::XSetInputFocus(
                                self.display,
                                self.window,
                                crate::surface_controller::raw_press::REVERT_TO_POINTER_ROOT,
                                button.time,
                            );
                        }
                    }
                    // Wheel Button4/5: scroll delta via existing ActionEvent path
                    // (semantic "scroll" action, Motion phase), no press state.
                    if let Some((dx, dy)) = wheel_scroll_delta(raw) {
                        let scale = document.ui_scale();
                        if let Some(layout) = self.layout.as_ref() {
                            let (sx, sy) =
                                pointer_sample_point(button.x as f32, button.y as f32, scale);
                            apply_wheel_scroll(
                                layout,
                                document,
                                self.interaction,
                                sx,
                                sy,
                                (dx, dy),
                            );
                        }
                        // The delta text reuses the payload buffer, so a wheel tick allocates nothing.
                        let mut text = std::mem::take(&mut buffers.payload);
                        text.clear();
                        let _ = write!(text, "{dx},{dy}");
                        let mut event = action_event(
                            scale,
                            ActionPhase::Motion,
                            button.button,
                            (button.x, button.y),
                            true,
                            button.time as u64,
                            Some(text),
                            button.state,
                        );
                        fire_static(
                            self,
                            on_action,
                            document,
                            &mut buffers,
                            "scroll",
                            &mut event,
                        )?;
                        // Same tick, same event shape, under the hit node's action name.
                        let hit = self.hit_test(document, button.x as f32, button.y as f32);
                        if let Some(index) = wheel_node_target(self.node_wheel_targets, hit) {
                            fire_node(self, on_action, document, &mut buffers, index, &mut event)?;
                        }
                        reclaim_payload(&mut buffers, &mut event);
                        self.mark_input_repaint();
                        // A wheel burst shares one paint: defer while more input is queued. The
                        // drained hand-off runs here because `continue` skips the event-loop tail.
                        if !self.input_backlog() {
                            unsafe { self.settle_input_burst(document, on_action, &mut buffers)? };
                            if self.single_event {
                                return Ok(());
                            }
                        }
                        continue;
                    }
                    if self.keyboard_focus_held {
                        // A press on a card takes back the typed-input focus that a click on
                        // another window moved away. Re-setting focus does not change the handoff.
                        // SAFETY: the X11App owns the live display and its mapped window.
                        unsafe {
                            crate::surface_controller::raw_press::XSetInputFocus(
                                self.display,
                                self.window,
                                crate::surface_controller::raw_press::REVERT_TO_POINTER_ROOT,
                                button.time,
                            );
                        }
                    }
                    let hit = self.hit_test(document, button.x as f32, button.y as f32);
                    if button.button == 1 {
                        let scale = document.ui_scale();
                        let (sx, sy) =
                            pointer_sample_point(button.x as f32, button.y as f32, scale);
                        let scrollbar = self.layout.as_ref().and_then(|layout| {
                            apply_scrollbar_press(layout, document, self.interaction, sx, sy)
                        });
                        if let Some(press) = scrollbar {
                            self.scrollbar_drag = match press {
                                ScrollbarPress::Drag(drag) => Some(drag),
                                ScrollbarPress::Paged => None,
                            };
                            self.last_title_press = None;
                            self.interaction.active = None;
                            self.pointer_button = Some(button.button);
                            self.pointer_pos = Some((button.x, button.y));
                            self.mark_input_repaint();
                        } else {
                            if let Some(index) = hit {
                                let now = button.time as u64;
                                let name: &str = &document.compiled().nodes[index as usize].action;
                                let is_title_move =
                                    name.starts_with("window.") && name.ends_with(".move");
                                let double_title = is_title_move
                                    && self.last_title_press.is_some_and(
                                        |(last_index, last_time)| {
                                            last_index == index
                                                && now.saturating_sub(last_time) <= 350
                                        },
                                    );
                                if double_title {
                                    let maximize = name
                                        .strip_prefix("window.")
                                        .and_then(|rest| rest.strip_suffix(".move"))
                                        .map(|prefix| format!("{prefix}.maximize"));
                                    self.last_title_press = None;
                                    self.interaction.active = None;
                                    self.pointer_button = None;
                                    if let Some(maximize) = maximize {
                                        let mut event = action_event(
                                            document.ui_scale(),
                                            ActionPhase::Release,
                                            button.button,
                                            (button.x, button.y),
                                            true,
                                            button.time as u64,
                                            None,
                                            button.state,
                                        );
                                        fire_static(
                                            self,
                                            on_action,
                                            document,
                                            &mut buffers,
                                            &maximize,
                                            &mut event,
                                        )?;
                                    }
                                    self.mark_input_repaint();
                                    // Only the single-event pump returns per event. Returning from
                                    // the full loop here would end `event_loop` and stop the window
                                    // from processing any further X event after a double title click.
                                    if !self.input_backlog() {
                                        unsafe {
                                            self.settle_input_burst(
                                                document,
                                                on_action,
                                                &mut buffers,
                                            )?
                                        };
                                        if self.single_event {
                                            return Ok(());
                                        }
                                    }
                                    continue;
                                }
                                if is_title_move {
                                    self.last_title_press = Some((index, now));
                                } else {
                                    self.last_title_press = None;
                                }
                            } else {
                                self.last_title_press = None;
                            }
                            self.interaction.active = hit;
                            self.pointer_button = Some(button.button);
                            if let Some(index) = hit {
                                let mut event = action_event(
                                    document.ui_scale(),
                                    ActionPhase::Press,
                                    button.button,
                                    (button.x, button.y),
                                    true,
                                    button.time as u64,
                                    None,
                                    button.state,
                                );
                                fire_node(
                                    self,
                                    on_action,
                                    document,
                                    &mut buffers,
                                    index,
                                    &mut event,
                                )?;
                            }
                            // Range drag arm: action names starting with "range." or
                            // "slider." capture the press as a slider drag; pointer
                            // geometry comes from the retained layout box.
                            if let Some(index) = hit {
                                let press_action: &str =
                                    &document.compiled().nodes[index as usize].action;
                                if (press_action.starts_with("range.")
                                    || press_action.starts_with("slider."))
                                    && let Some(rect) = self.node_global_rect(document, index)
                                {
                                    self.range_drag = Some((
                                        index,
                                        rect.x / document.ui_scale(),
                                        rect.width / document.ui_scale(),
                                        0.0,
                                        100.0,
                                    ));
                                }
                            }
                            self.mark_input_repaint();
                        }
                    }
                }
                BUTTON_RELEASE => {
                    // SAFETY: The discriminator identifies XButtonEvent in this match arm.
                    let button = unsafe { event.xbutton };
                    let had_active = self.interaction.active;
                    let hover_before = self.interaction.hover;
                    // Primary button: range drag end, then the pressed node's Release (shared with
                    // the lost-release path). Buttons 2/3 dispatch on the hit node; others do nothing.
                    let (hit, dispatch) = if button.button == 1 {
                        self.end_primary_press(
                            document,
                            on_action,
                            &mut buffers,
                            PrimaryRelease {
                                button: button.button,
                                x: button.x,
                                y: button.y,
                                time: button.time as u64,
                                state: button.state,
                                lost: false,
                            },
                        )?
                    } else {
                        let hit = self.hit_test(document, button.x as f32, button.y as f32);
                        let dispatch = if button.button == 2 || button.button == 3 {
                            hit
                        } else {
                            None
                        };
                        if let Some(index) = dispatch {
                            let mut event = action_event(
                                document.ui_scale(),
                                ActionPhase::Release,
                                button.button,
                                (button.x, button.y),
                                hit == Some(index),
                                button.time as u64,
                                None,
                                button.state,
                            );
                            fire_node(self, on_action, document, &mut buffers, index, &mut event)?;
                        }
                        (hit, dispatch)
                    };
                    // Only a dispatch can mutate the document before this point; without one the
                    // first hit-test is still exact, so reuse it instead of testing again.
                    let hover = if dispatch.is_some() {
                        self.hit_test(document, button.x as f32, button.y as f32)
                    } else {
                        hit
                    };
                    // A release that dispatched nothing, ended no press and kept the same hover
                    // cannot change a pixel; marking input would rebuild the whole scene for a
                    // frame the planner then skips.
                    if dispatch.is_some() || had_active.is_some() || hover != hover_before {
                        self.mark_input_repaint();
                    }
                    self.interaction.hover = hover;
                    self.pointer_pos = Some((button.x, button.y));
                    self.update_cursor(document, hover);
                }
                SELECTION_NOTIFY => {
                    // SAFETY: The discriminator identifies a SelectionNotify on this display.
                    unsafe { self.handle_xdnd_selection_notify(&event, document, on_action)? };
                }
                CLIENT_MESSAGE => {
                    // SAFETY: The discriminator identifies XClientMessageEvent in this arm.
                    let client = unsafe { event.xclient };
                    // SAFETY: The client message is a live XClientMessageEvent on this display.
                    let xdnd = unsafe { self.handle_xdnd_message(&client, document, on_action)? };
                    if !xdnd && self.wm_delete != 0
                        && client.format == 32
                        // SAFETY: XClientMessageEvent format 32 selects the initialized long data
                        // representation used by the WM_DELETE protocol.
                        && u64::try_from(unsafe { client.data.l[0] }).unwrap_or(0)
                            == u64::from(self.wm_delete)
                    {
                        self.close_requested = true;
                    }
                }
                _ => {}
            }
            // Coalesce: paint only once the X queue is drained, so a burst of input shares one frame.
            // Damage marks above merge (max coverage); Expose presented directly. The reactor turn
            // paints any damage left by an early return once the queue is empty. One probe feeds
            // both the paint and the settled-size flush: painting cannot add X input events.
            let queue_empty = unsafe { XEventsQueued(self.display, QUEUED_AFTER_READING) } <= 0;
            if queue_empty {
                // The batch ends here: the owner delivers its held motion before the paint below.
                unsafe { self.settle_input_burst(document, on_action, &mut buffers)? };
            }
            if let Some(gained) = self.pending_focus.take() {
                let action = if gained {
                    WINDOW_FOCUS_GAINED_ACTION
                } else {
                    WINDOW_FOCUS_LOST_ACTION
                };
                let focus = ActionEvent {
                    action: action.to_string(),
                    phase: flamewm_render_core::ActionPhase::Release,
                    button: 0,
                    modifiers: 0,
                    x: 0.0,
                    y: 0.0,
                    inside: true,
                    time_ms: 0,
                    text: None,
                };
                let scale = document.ui_scale();
                self.with_callback_text(scale, || on_action(&focus, document))?;
            }
            if let Some(obscured) = self.pending_visibility.take() {
                let visibility = ActionEvent {
                    action: WINDOW_VISIBILITY_ACTION.to_string(),
                    phase: flamewm_render_core::ActionPhase::Release,
                    button: 0,
                    modifiers: 0,
                    x: if obscured { 1.0 } else { 0.0 },
                    y: 0.0,
                    inside: true,
                    time_ms: 0,
                    text: None,
                };
                let scale = document.ui_scale();
                self.with_callback_text(scale, || on_action(&visibility, document))?;
            }
            if self.single_event {
                return Ok(());
            }
        }
    }
}

/// Whether an EnterNotify `mode` should drive hover. Grab and ungrab crossings come from a
/// pointer grab starting or ending, not from the pointer moving over an item.
pub(crate) fn crossing_tracks_hover(mode: c_int) -> bool {
    mode != NOTIFY_GRAB && mode != NOTIFY_UNGRAB
}

/// Whether a LeaveNotify `mode` ends hover. `NotifyUngrab` must: after a drag from this window is
/// released over another one, it is the last event saying the pointer is gone; dropping it leaves
/// `pointer_pos` at the release point, and every later paint re-highlights the item under it.
pub(crate) fn crossing_tracks_leave(mode: c_int) -> bool {
    mode != NOTIFY_GRAB
}

/// Whether a pointer motion owes the renderer an input repaint. Only a move of the hovered node
/// does: a handler's dispatch is not proof of a visible change, and document edits already reach
/// the planner through revision and damage (`redraw_if_dirty`).
pub(crate) fn motion_needs_repaint(hover_changed: bool) -> bool {
    hover_changed
}

/// Default for hover owners that need every pointer position (radial wheels, terminal pointer,
/// dock magnification, drags and scrolls): every hover dispatches. `hover_owner_tracks_position`
/// clears it only for owners proven to key on the node identity alone.
pub(crate) const HOVER_OWNERS_TRACK_POSITION: bool = true;

/// Whether the owner behind a node action needs a Hover dispatch per pointer position. The
/// Start/launcher panel rows encode their slot or row in the action and their handlers ignore
/// the coordinates, deduplicating by identity (`hover_start_slot`, `hover_start_session_row`,
/// `LauncherModel::hover_slot`), so an unchanged hovered node owes them nothing. Every other
/// owner keeps per-motion dispatch: the radial wheel derives its sector from the coordinates
/// within one node, the dock derives its magnified slot likewise, and terminal/drag/scroll
/// owners extend by cell from the pointer position.
pub(crate) fn hover_owner_tracks_position(action: &str) -> bool {
    let position_independent = action.starts_with("launcher.app.")
        || action.starts_with("start.app.")
        || matches!(
            action,
            "session.lock"
                | "session.logout"
                | "session.suspend"
                | "session.hibernate"
                | "session.reboot"
                | "session.shutdown"
        );
    !position_independent && HOVER_OWNERS_TRACK_POSITION
}

/// Whether a motion over a node must dispatch a Hover action. A moved hover always dispatches;
/// an unchanged hover only when its owner needs per-position updates.
pub(crate) fn hover_dispatch_needed(hover_changed: bool, owner_tracks_position: bool) -> bool {
    hover_changed || owner_tracks_position
}

/// Whether a FocusOut is a real loss of keyboard focus. Grab modes (NotifyGrab, NotifyWhileGrabbed)
/// are temporary pointer/keyboard grabs, and NotifyInferior means focus went to a child window.
pub(crate) fn focus_out_is_focus_loss(mode: c_int, detail: c_int) -> bool {
    mode != NOTIFY_GRAB && mode != NOTIFY_WHILE_GRABBED && detail != NOTIFY_INFERIOR
}

/// Whether a focus loss ends a press in progress as a lost release. Under pointer-driven focus the
/// X server reports `NotifyPointer` when the pointer crosses out of the focused window mid-press (a
/// drag that steps onto a non-X surface). That is not the window losing its keyboard focus, and the
/// press's real ButtonRelease still follows; synthesising a release here ended the desktop's first
/// drag after one motion step.
pub(crate) fn focus_out_ends_press(mode: c_int, detail: c_int) -> bool {
    focus_out_is_focus_loss(mode, detail) && detail != NOTIFY_POINTER
}

/// Whether a FocusIn is a real focus gain: grabs and child-window focus are excluded, exactly
/// like `focus_out_is_focus_loss` (the same filter, mirrored on the gaining side).
pub(crate) fn focus_in_is_focus_gain(mode: c_int, detail: c_int) -> bool {
    focus_out_is_focus_loss(mode, detail)
}

/// Whether a pointer button recorded at press time is still down, judged by the `state` mask of a
/// later event. Button1/2/3 map to Button1Mask/2/3 (0x100/0x200/0x400). Any other button (wheel,
/// extra buttons) counts as held, so only a recorded primary-button release can be declared lost.
pub(crate) fn button_still_held(pointer_button: u8, state_bits: u16) -> bool {
    const BUTTON1_MASK: u16 = 1 << 8;
    const BUTTON2_MASK: u16 = 1 << 9;
    const BUTTON3_MASK: u16 = 1 << 10;
    let mask = match pointer_button {
        1 => BUTTON1_MASK,
        2 => BUTTON2_MASK,
        3 => BUTTON3_MASK,
        _ => return true,
    };
    state_bits & mask != 0
}

#[cfg(test)]
mod crossing_hover_tests {
    use super::*;

    #[test]
    fn normal_crossings_drive_hover_and_grab_crossings_do_not() {
        assert!(crossing_tracks_hover(0)); // NotifyNormal
        assert!(crossing_tracks_hover(3)); // NotifyWhileGrabbed: pointer is still over the window
        assert!(!crossing_tracks_hover(NOTIFY_GRAB));
        assert!(!crossing_tracks_hover(NOTIFY_UNGRAB));
        assert!(crossing_tracks_leave(0));
        assert!(crossing_tracks_leave(NOTIFY_UNGRAB));
        assert!(!crossing_tracks_leave(NOTIFY_GRAB));
    }

    #[test]
    fn motion_repaints_only_when_the_hovered_node_moved() {
        assert!(motion_needs_repaint(true));
        assert!(!motion_needs_repaint(false));
    }

    #[test]
    // The constant is the wiring under test; asserting it documents the current choice.
    #[allow(clippy::assertions_on_constants)]
    fn hover_dispatch_fires_on_change_and_for_position_owners_only() {
        assert!(hover_dispatch_needed(true, false));
        assert!(hover_dispatch_needed(true, true));
        assert!(hover_dispatch_needed(false, true));
        assert!(!hover_dispatch_needed(false, false));
        // Current wiring keeps per-motion dispatch until owners declare they are position-insensitive.
        assert!(HOVER_OWNERS_TRACK_POSITION);
    }

    #[test]
    fn session_rows_dedupe_hover_by_identity() {
        for action in [
            "session.lock",
            "session.logout",
            "session.suspend",
            "session.hibernate",
            "session.reboot",
            "session.shutdown",
        ] {
            assert!(!hover_owner_tracks_position(action), "{action}");
        }
    }

    #[test]
    fn configure_refresh_requires_a_changed_key_or_first_event() {
        let key = (10, 20, 300, 200, 7);
        assert!(configure_requires_refresh(None, key));
        assert!(!configure_requires_refresh(Some(key), key));
        assert!(configure_requires_refresh(Some(key), (11, 20, 300, 200, 7)));
        assert!(configure_requires_refresh(Some(key), (10, 20, 301, 200, 7)));
        assert!(configure_requires_refresh(Some(key), (10, 20, 300, 200, 8)));
    }

    #[test]
    fn focus_out_ignores_grabs_and_inferior_focus_moves() {
        assert!(focus_out_is_focus_loss(0, 0)); // NotifyNormal, NotifyAncestor: real loss
        assert!(!focus_out_is_focus_loss(NOTIFY_GRAB, 0));
        assert!(!focus_out_is_focus_loss(NOTIFY_WHILE_GRABBED, 0));
        assert!(!focus_out_is_focus_loss(0, NOTIFY_INFERIOR));
    }

    #[test]
    fn pointer_crossing_focus_out_does_not_end_a_held_press() {
        assert!(focus_out_ends_press(0, 0)); // real keyboard focus loss ends the press
        assert!(focus_out_ends_press(0, 3)); // NotifyNonlinear: focus moved to another window
        assert!(!focus_out_ends_press(0, NOTIFY_POINTER)); // pointer crossed mid-press: keep it
        assert!(!focus_out_ends_press(NOTIFY_GRAB, 0));
    }

    #[test]
    fn button_still_held_maps_primary_buttons_to_their_masks() {
        assert!(button_still_held(1, 0x100));
        assert!(!button_still_held(1, 0x200)); // Button2 down, Button1 up
        assert!(!button_still_held(1, 0));
        assert!(button_still_held(2, 0x200));
        assert!(!button_still_held(2, 0x100));
        assert!(button_still_held(3, 0x400));
        assert!(!button_still_held(3, 0x100));
    }

    #[test]
    fn button_still_held_ignores_modifiers_and_treats_unknown_buttons_as_held() {
        assert!(!button_still_held(1, 0x1 | 0x4)); // Shift|Control only, no Button1Mask
        assert!(button_still_held(1, 0x100 | 0x1)); // Button1 plus Shift
        assert!(button_still_held(4, 0)); // wheel buttons never gate a release
        assert!(button_still_held(9, 0));
        assert!(button_still_held(0, 0));
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::visibility_to_emit;

    #[test]
    fn initial_visible_state_is_emitted_once() {
        assert_eq!(visibility_to_emit(false, false, false), Some(false));
        assert_eq!(visibility_to_emit(true, false, false), None);
    }

    #[test]
    fn initial_hidden_state_is_emitted_once() {
        assert_eq!(visibility_to_emit(false, false, true), Some(true));
        assert_eq!(visibility_to_emit(true, true, true), None);
    }

    #[test]
    fn changes_are_emitted_after_initial_state() {
        assert_eq!(visibility_to_emit(true, false, true), Some(true));
        assert_eq!(visibility_to_emit(true, true, false), Some(false));
        assert_eq!(visibility_to_emit(true, true, true), None);
    }
}
