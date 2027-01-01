use super::*;

impl State {
    /// Whether this output needs a software tint for the current intensity.
    pub(crate) fn blue_light_veil_for(&self, output: &Output) -> bool {
        blue_light_veil_required(
            self.blue_light_intensity,
            &self.blue_light_lut_outputs,
            output,
        )
    }

    pub fn new(
        display: DisplayHandle,
        loop_signal: LoopSignal,
        socket_name: String,
        loop_handle: LoopHandle<'static, State>,
        startup_layout: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let compositor = CompositorState::new::<State>(&display);
        let session_lock = None;
        let locked_outputs = Vec::new();
        let xdg_shell = XdgShellState::new::<State>(&display);
        let _xdg_decoration = XdgDecorationState::new::<State>(&display);
        let layer_shell = WlrLayerShellState::new_with_filter::<State, _>(&display, |client| {
            crate::compat::global_visible(client, "zwlr_layer_shell_v1")
        });
        let shm = ShmState::new::<State>(&display, vec![]);
        let _outputs = OutputManagerState::new_with_xdg_output::<State>(&display);
        let mut seat_state = SeatState::new();
        let data_device = DataDeviceState::new::<State>(&display);
        let compat = crate::compat::CompatState::new(&display);
        let keyboard_shortcuts_inhibit =
            smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState::new::<State>(
                &display,
            );
        let _viewporter = ViewporterState::new::<State>(&display);
        let idle_notify = crate::idle_notify::init(&display, loop_handle.clone());
        let tearing_global = Some(crate::handlers::init_tearing_global(&display));
        crate::handlers::init_security_context(&display);
        crate::handlers::init_pointer_protocols(&display);
        crate::handlers::init_text_input_protocols(&display);
        crate::presentation_scale::init(&display);
        let foreign_toplevels =
            ForeignToplevelListState::new_with_filter::<State>(&display, |client| {
                crate::compat::global_visible(client, "ext_foreign_toplevel_list_v1")
            });
        let xwayland_shell = XWaylandShellState::new::<State>(&display);

        let output = Output::new(
            crate::backend::PENDING_OUTPUT_NAME.to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "FlameWM".to_owned(),
                model: "Nested".to_owned(),
            },
        );
        let output_global = Some(output.create_global::<State>(&display));

        let mut seat = seat_state.new_wl_seat(&display, "seat0");
        // Repeat comes from the saved `keyboardRepeatDelayMs` / `keyboardRepeatRate`; with no settings
        // file it is `DEFAULT_KEYBOARD_REPEAT`, KDE Plasma's 600 ms and 25/s. `add_keyboard` takes the
        // delay first, unlike `change_repeat_info`.
        let keyboard_repeat =
            crate::control::startup_settings().map_or(DEFAULT_KEYBOARD_REPEAT, |settings| {
                (
                    settings.keyboard_repeat_delay_ms,
                    settings.keyboard_repeat_rate,
                )
            });
        let (repeat_delay, repeat_rate) =
            (i32::from(keyboard_repeat.0), i32::from(keyboard_repeat.1));
        // The keymap is the startup layout: the login screen's in greeter mode, the saved one otherwise.
        // A refused keymap falls back to the default inside `install_seat_keyboard`, which returns the
        // layout that is live; only a failure of the default itself is fatal.
        let keyboard_layout = crate::input::install_seat_keyboard(
            &mut seat,
            startup_layout,
            repeat_delay,
            repeat_rate,
        )?;
        seat.add_pointer();

        let shortcuts = Shortcuts::from_bindings(ShortcutRegistry::default().bindings());
        let damage = OutputDamageTracker::from_output(&output);
        // `titlebars` and `windowMargin` are saved settings; without this the model draws a
        // titlebar and ignores the margin no matter what Settings holds.
        let (titlebars, window_margin) = crate::input::saved_model_settings();
        let (show_content_while_dragging, snap_preview_enabled) =
            crate::input::saved_drag_feedback();
        let aids = crate::input::aids::Aids::saved();
        let mut model = WindowModel::new(4);
        model.configure(titlebars, window_margin);
        let primary_name = output.name();

        // `mut` is only needed by the drm-only `arm_idle_timer` call below.
        #[cfg_attr(not(feature = "drm"), allow(unused_mut))]
        let mut state = Self {
            session_lock,
            locked_outputs,
            lock_cover: crate::lock_cover::LockCover::default(),
            session_locked: false,
            pending_lock: None,
            lock_cover_presented: false,
            gesture_open: Default::default(),
            capture_resync_pending: None,
            switcher_active: false,
            screencopy_pending: Vec::new(),
            display,
            loop_signal,
            socket_name,
            compositor,
            xdg_shell,
            layer_shell,
            shm,
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            output_global,
            pending_dmabufs: Vec::new(),
            mode_lease: Default::default(),
            seat_state,
            data_device,
            compat,
            keyboard_shortcuts_inhibit,
            active_shortcuts_inhibitor: None,
            popups: PopupManager::default(),
            popup_grab: None,
            shell_dismiss_pending: false,
            seat,
            keyboard_layout: keyboard_layout.to_owned(),
            keyboard_repeat,
            output,
            output_size: Size::from((1280, 800)),
            primary_name,
            preferred_primary: None,
            cached_work_areas: Vec::new(),
            layer_layout_dirty: Cell::new(true),
            arranged_output_size: Cell::new((0, 0)),
            dock_reserve: None,
            damage,
            model,
            blue_light_intensity: 0,
            output_brightness: crate::output_brightness::OutputBrightness::load(),
            blue_light_lut_outputs: Vec::new(),
            gamma: Default::default(),
            toplevels: Vec::new(),
            layer_surfaces: Vec::new(),
            surface_window_cache: RefCell::default(),
            next_id: 1,
            focused: None,
            unclicked_focus: None,
            foreign_toplevels,
            foreign_toplevel_handles: HashMap::new(),
            shortcuts,
            pointer: Point::from((0.0, 0.0)),
            raw_pointer: Point::from((0.0, 0.0)),
            pointer_hit: None,
            focus_revision: FocusRevision::default(),
            lock_hint: None,
            pointer_layout: Vec::new(),
            layout_outputs: Vec::new(),
            output_handles: Vec::new(),
            output_scale_slots: Vec::new(),
            drm_layout_initialized: false,
            surface_outputs: Default::default(),
            output_scales: Vec::new(),
            layout_displaced: Default::default(),
            monitor_focus_cursor: None,
            debug_outputs: Default::default(),
            client_cursor_status: CursorImageStatus::default_named(),
            decor_cursor: None,
            cursor_status: CursorImageStatus::default_named(),
            cursors: crate::cursor::Cursors::from_env(),
            dnd_icon: None,
            decorations: RefCell::default(),
            grab: None,
            pressed_hit: None,
            pending_configure: None,
            geometry_txn: GeometryTransaction::default(),
            holds: Default::default(),
            geometry_timer_armed: Cell::new(false),
            relative_motion: RelativeCoalescer::default(),
            snap_preview: Default::default(),
            launch_badge: RefCell::new(Default::default()),
            desktop_marquee: Default::default(),
            show_content_while_dragging,
            snap_preview_enabled,
            switcher_all_workspaces: false,
            sticky: flamewm_platform::sticky_keys::StickyKeys::new(aids.sticky_keys),
            pointer_controls: aids.pointer,
            workspace_wrap: aids.workspace_wrap,
            switch_workspace_on_edge_drag: aids.switch_workspace_on_edge_drag,
            shake: crate::input::shake_locate::ShakeState::new(aids.shake_to_locate),
            hot_corner: crate::input::hot_corner::HotCornerState::new(aids.hot_corners),
            overview: crate::overview::OverviewState::default(),
            desktop_edge: crate::input::desktop_edge::DesktopEdgeState::default(),
            colour_filter: Default::default(),
            colour_program: None,
            zoom_level: flamewm_api::settings::ZOOM_LEVEL_MIN,
            zoom_follow: Default::default(),
            zoom_origin: None,
            fullscreen_scaling: crate::control::startup_settings()
                .map_or_else(Default::default, |settings| {
                    settings.effective().fullscreen_scaling
                }),
            output_power: Default::default(),
            output_power_objects: Default::default(),
            idle_off_after: flamewm_wm_wayland::output_power::idle_off_after(
                crate::control::startup_settings()
                    .map_or(0, |settings| settings.effective().idle_display_off_minutes),
            ),
            idle_dim_after: flamewm_api::output_brightness::idle_dim_after(
                crate::control::startup_settings().map_or(
                    flamewm_api::settings::IDLE_DIM_MINUTES_DEFAULT,
                    |settings| settings.effective().idle_dim_minutes,
                ),
            ),
            locked_off_after: flamewm_wm_wayland::output_power::idle_off_after(
                crate::control::startup_settings().map_or(0, |settings| {
                    let saver = settings.effective();
                    let ribbons = saver.screensaver_mode.as_str() == "ribbons";
                    match (
                        saver.screensaver_enabled,
                        saver.screensaver_after_lock_minutes,
                    ) {
                        (false, _) | (_, 0) => 0,
                        (true, after) if !ribbons => after,
                        (true, _) if saver.screensaver_display_off_minutes == 0 => 0,
                        (true, after) => after + saver.screensaver_display_off_minutes,
                    }
                }),
            ),
            idle_lock_after: flamewm_wm_wayland::output_power::idle_lock_after(
                crate::control::startup_settings()
                    .map_or(0, |settings| settings.effective().lock_timeout_minutes),
            ),
            idle_lock_latched: false,
            idle_lock_retry_at: None,
            idle_last_input: std::time::Instant::now(),
            idle_timer: None,
            last_title_click: None,
            focus_follows_mouse: crate::input::saved_focus_follows_mouse(),
            super_tap: false,
            super_forwarded: false,
            swallowed_keys: Vec::new(),
            kbd_grab: None,
            backend: None,
            dump: None,
            dumped: false,
            exit_after_dump: false,
            // The first frame is always painted.
            redraw_dirty: Cell::new(true),
            scene_dirty: Cell::new(true),
            stamp_generation: Cell::new(1),
            phase_action_at: Cell::new(None),
            winit_frame_at: Cell::new(None),
            winit_frame_armed: Cell::new(false),
            mirror_dirty: Cell::new(true),
            last_invalidation: RefCell::new(None),
            invalidation_revision: Cell::new(0),
            resize_pacing: Cell::new(resize_pacing::ResizePaintGate::default()),
            output_grids: RefCell::default(),
            resize_paint_timer: Cell::new(None),
            startup_failure: Cell::new(None),
            drm_waker: None,
            idle_notify,
            tearing_global,
            tearing_policy: flamewm_wm_wayland::protocols::tearing::TearingPolicy::from_env_value(
                std::env::var("FLAMEWM_TEARING").ok().as_deref(),
            ),
            async_flip_supported: false,
            swipe: Default::default(),
            loop_handle,
            xwayland_shell,
            xwm: None,
            retired_xwm: None,
            xsettings: Default::default(),
            x11: Vec::new(),
            x11_minimized_revision: 0,
            titles: HashMap::new(),
            unmanaged: Vec::new(),
            cover_owners: RefCell::new(Vec::new()),
            display_number: None,
            props: None,
            xwayland_client: None,
            xdnd: None,
            autostart: std::env::var("FLAMEWM_WAYLAND_AUTOSTART")
                .map(|value| {
                    value
                        .split(':')
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            component_owner: None,
            pending_exit: None,
            children: RefCell::new(Vec::new()),
            control: None,
            #[cfg(feature = "drm")]
            drm_syncobj: None,
            #[cfg(feature = "drm")]
            drm_syncobj_device: None,
        };
        // Arm the idle-off clock at startup so an untouched session still idles off.
        #[cfg(feature = "drm")]
        state.arm_idle_timer();
        Ok(state)
    }

    /// Collects exited children. Called from the pidfd wake-up and before each spawn, so a child
    /// whose pidfd watch failed is still reaped instead of lingering as a zombie.
    pub fn reap_children(&self) {
        self.children
            .borrow_mut()
            .retain_mut(|live| match live.child.try_wait() {
                Ok(None) => true,
                Ok(Some(status)) => {
                    // A failed launch otherwise leaves no trace; log it under the program's name.
                    let lived = live.started.elapsed();
                    if let Some(report) = process::exit_report(&live.program, status, lived) {
                        flamewm_api::diag_eprintln!("flamewm-wayland: {report}");
                        // Dying within the early window means the launch itself failed: show it.
                        if lived < process::EARLY_EXIT_WINDOW {
                            self.notify_launch_failure(&live.program, &report);
                        }
                    }
                    // A launch that exits non-zero withdraws its feedback now, as X11 does.
                    if !status.success() {
                        self.withdraw_feedback(live.startup_id.take().as_deref());
                    } else if let Some(baseline) = live.window_baseline.take() {
                        // A clean exit of a GUI launch is judged by the window that must follow it.
                        self.await_launch_window(&live.program, baseline, live.startup_id.take());
                    } else if let Some(id) = live.startup_id.take() {
                        // A non-window launch has nothing left to show once its process is gone.
                        self.launch_badge.borrow_mut().finish(&id);
                    }
                    false
                }
                Err(error) => {
                    flamewm_api::diag_eprintln!(
                        "flamewm-wayland: {} exit status unknown: {error}",
                        live.program
                    );
                    false
                }
            });
    }

    /// Accepts every dmabuf waiting for the renderer. Called when the native session is
    /// quiesced: the renderer cannot test them, and refusing would kill `create_immed` clients.
    pub(crate) fn release_pending_dmabufs(&mut self) {
        for (_, notifier) in std::mem::take(&mut self.pending_dmabufs) {
            crate::dmabuf::accept_untested::<Self>(notifier);
        }
    }

    /// Replaces the primary output with one carrying the name of the backend that really started
    /// (a DRM connector such as `eDP-1`, `winit`, `headless`). Smithay outputs cannot be renamed, so
    /// the old global is withdrawn and a new one created; backends call this before any client can
    /// have bound the output. A no-op when the name already matches.
    #[allow(clippy::items_after_statements)]
    pub fn rename_primary_output(&mut self, name: &str, model: &str, size_mm: (i32, i32)) {
        // `primary_name` is the cached copy of `output.name()` (updated below on every rename), so
        // the no-op check costs no `Output` lock and no `String` clone.
        if self.primary_name == name {
            return;
        }
        // Every surface tagged with the old name (toplevels, popups, layers) moves to the new one. The
        // old object's enter is undone before it is dropped, and the new object's is sent after the swap.
        use smithay::reexports::wayland_server::Resource as _;
        let moved = self.surface_outputs.retag(&self.primary_name, name);
        let surfaces: Vec<WlSurface> = moved
            .into_iter()
            .filter_map(|key| WlSurface::from_id(&self.display, key).ok())
            .collect();
        let output = Output::new(
            name.to_owned(),
            PhysicalProperties {
                size: size_mm.into(),
                subpixel: Subpixel::Unknown,
                make: "FlameWM".to_owned(),
                model: model.to_owned(),
            },
        );
        if let Some(old) = self.output_global.take() {
            self.display.remove_global::<State>(old);
        }
        self.output_global = Some(output.create_global::<State>(&self.display));
        self.damage = OutputDamageTracker::from_output(&output);
        for wl in &surfaces {
            self.output.leave(wl);
        }
        self.output = output;
        for wl in &surfaces {
            self.output.enter(wl);
        }
        self.bump_stamp_generation();
        // The cache is documented as the primary output's name: a backend rename must refresh it,
        // or every primary-name comparison falls back to a full handle scan.
        name.clone_into(&mut self.primary_name);
    }

    /// Output resized by the nested host window: update the mode and re-fit fullscreen windows.
    pub fn on_resized(&mut self, width: i32, height: i32) {
        let mode = smithay::output::Mode {
            size: (width, height).into(),
            refresh: 60_000,
        };
        self.output
            .change_current_state(Some(mode), None, None, None);
        self.output.set_preferred(mode);
        // Layout is logical: the mode is physical, so divide by the output scale.
        let percent = (self.output_scale() * 100.0).round() as u16;
        let (w, h) = crate::output_layout::logical_size((width, height), percent);
        self.output_size = Size::from((w, h));
        self.bump_stamp_generation();
        // Includes fullscreen and maximized windows on inactive workspaces, and keeps the
        // fullscreen restore rect in step with the output and current layer/dock reservations.
        self.reflow_if_work_area_changed();
        self.request_redraw();
    }

    /// Advances the stamp generation every non-model `SceneCache` input changed under. Sites
    /// that assign `output_size`, the layout/scales rows, a Dock row or the flat-glass flag
    /// call this once per change batch; a no-op call is harmless (one exact re-compare).
    pub(crate) fn bump_stamp_generation(&self) {
        // Skip the reserved 0: wrapping past `u64::MAX` lands on 1, never on a value a
        // `Default` cache could carry.
        let next = self.stamp_generation.get().wrapping_add(1);
        self.stamp_generation.set(if next == 0 { 1 } else { next });
    }

    /// Current stamp generation. Paired with `model.revision()` it keys the DRM scene cache's
    /// fast-path stamp check; 0 is reserved and never returned here.
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn stamp_generation(&self) -> u64 {
        self.stamp_generation.get()
    }

    pub fn window_title(&self, id: WindowId) -> &str {
        self.titles.get(&id).map_or("FlameWM", String::as_str)
    }

    /// Records a live title change (X11 `_NET_WM_NAME`/`WM_NAME`, or an xdg `set_title`) and repaints the
    /// bar. An empty title drops the entry, so the bar shows the same fallback a window without a title gets.
    pub(crate) fn store_window_title(&mut self, id: WindowId, title: String) {
        if title.is_empty() {
            if self.titles.remove(&id).is_some() {
                self.request_mirror_sync();
                self.request_full_redraw();
            }
            return;
        }
        if self
            .titles
            .get(&id)
            .is_some_and(|current| *current == title)
        {
            return;
        }
        self.titles.insert(id, title);
        self.request_mirror_sync();
        self.request_full_redraw();
    }

    pub fn alloc_id(&mut self) -> WindowId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn toplevel(&self, id: WindowId) -> Option<&ToplevelSurface> {
        // `toplevels` is kept sorted by id: ids come from the monotonic `alloc_id`, entries are
        // appended in that order and only ever removed, so a binary search replaces the linear
        // scan this runs on every commit and every scene walk.
        self.toplevels
            .binary_search_by_key(&id, |(wid, _)| *wid)
            .ok()
            .map(|index| &self.toplevels[index].1)
    }

    /// The client's declared `xdg_toplevel` `(min, max)` sizes, `(0, 0)` per axis when it set none.
    /// Windows without a toplevel (`XWayland`) report no limits.
    pub(crate) fn client_size_limits(&self, id: WindowId) -> ((i32, i32), (i32, i32)) {
        if let Some(surface) = self.toplevel(id) {
            return smithay::wayland::compositor::with_states(surface.wl_surface(), |states| {
                let mut cached = states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                let current = cached.current();
                (
                    (current.min_size.w, current.min_size.h),
                    (current.max_size.w, current.max_size.h),
                )
            });
        }
        // XWayland: the ICCCM `WM_NORMAL_HINTS` minimum and maximum, parsed by smithay.
        self.x11_window(id).map_or(((0, 0), (0, 0)), |window| {
            let size = |s: Option<smithay::utils::Size<i32, smithay::utils::Logical>>| {
                s.map_or((0, 0), |s| (s.w, s.h))
            };
            (size(window.min_size()), size(window.max_size()))
        })
    }

    /// Escape during a pointer move or resize: puts the window back at its pre-grab rect and ends
    /// the grab. Only a window that started floating is restored; a snapped, maximized or
    /// fullscreen start (already detached by the first motion) is left to the normal release, and
    /// `false` lets the key reach its usual consumers.
    pub(crate) fn cancel_pointer_grab(&mut self) -> bool {
        let (id, start, restore, moved) = match self.grab {
            Some(Grab::Move {
                id,
                start,
                start_mode: Mode::Normal,
                restore,
                ..
            }) => (id, start, restore, true),
            Some(Grab::Resize { id, start, .. }) => (id, start, start, false),
            _ => return false,
        };
        self.grab = None;
        self.refresh_cursor_status();
        self.snap_preview.hide();
        self.last_title_click = None;
        if moved {
            self.model.restore_grab_start(id, start, restore);
        } else {
            self.model.set_rect(id, start);
        }
        self.apply_geometry(id);
        if self.pending_configure == Some(id) {
            self.pending_configure = None;
        }
        if moved {
            self.refresh_window_outputs();
        }
        self.request_paint();
        self.resolve_pointer_hover();
        true
    }

    /// A resize that starts on a maximized window returns it to the placement it had before maximize
    /// first, so the grab measures from that rect rather than leaving the window maximized.
    pub(crate) fn detach_maximized_for_resize(&mut self, id: WindowId) {
        if self.model.detach_maximized(id) {
            self.apply_geometry(id);
        }
    }

    /// An interactive resize rectangle snapped to an X11 client's resize grid, then held inside the
    /// client's declared size limits. Both move/resize paths (pointer and button release) use it.
    pub(crate) fn limit_resize(
        &self,
        id: WindowId,
        edge: ResizeEdge,
        start: Rect,
        rect: Rect,
    ) -> Rect {
        let rect = match self.client_resize_grid(id) {
            Some(grid) => edge.snapped_to_grid(start, rect, grid),
            None => rect,
        };
        let (min, max) = self.client_size_limits(id);
        edge.limited(start, rect, min, max)
    }

    /// Announces a new window to `ext-foreign-toplevel-list` clients.
    pub fn foreign_toplevel_open(&mut self, id: WindowId, facts: ToplevelFacts) {
        let shown = foreign_facts_visible(self.session_locked, &facts).into_owned();
        let handle = self
            .foreign_toplevels
            .new_toplevel::<State>(shown.title.as_str(), shown.app_id.as_str());
        handle.send_done();
        self.foreign_toplevel_handles
            .insert(id, (handle, shown, facts));
    }

    /// Sends only the fields that changed since the last announcement, then one `done`.
    pub fn foreign_toplevel_sync(&mut self, id: WindowId, facts: ToplevelFacts) {
        let locked = self.session_locked;
        let Some((handle, sent, real)) = self.foreign_toplevel_handles.get_mut(&id) else {
            return;
        };
        *real = facts;
        push_foreign_facts(handle, sent, real, locked);
    }

    /// Re-sends every foreign-toplevel handle after the session lock turned on or off, so titles
    /// are blanked while locked and the real values come back on unlock. Call after the flag moves.
    pub fn foreign_toplevel_lock_changed(&mut self) {
        let locked = self.session_locked;
        for (handle, sent, real) in self.foreign_toplevel_handles.values_mut() {
            push_foreign_facts(handle, sent, real, locked);
        }
    }

    /// Tells `ext-foreign-toplevel-list` clients that a window is gone.
    pub fn foreign_toplevel_close(&mut self, id: WindowId) {
        if let Some((handle, _, _)) = self.foreign_toplevel_handles.remove(&id) {
            self.foreign_toplevels.remove_toplevel(&handle);
        }
    }

    /// Cover-flip detector for the redraw path. True when the fullscreen window covering any output
    /// differs from the last call, or the output count changed. Commits under a cover owe no repaint
    /// (`surface_is_hidden`), so the caller requests a full redraw on a flip: the uncovered layers and
    /// docks then paint their latest buffers. Allocation-free per frame: the table is sized once and
    /// compared, and a frame with no fullscreen window and no recorded cover returns early.
    pub(crate) fn cover_flipped(&self) -> bool {
        let outputs = self.output_handles.len().max(1);
        let mut owners = self.cover_owners.borrow_mut();
        let resized = owners.len() != outputs;
        if resized {
            owners.clear();
            owners.resize(outputs, None);
        }
        if !resized
            && owners.iter().all(Option::is_none)
            && !self
                .model
                .managed()
                .iter()
                .any(|window| window.mode == Mode::Fullscreen)
        {
            return false;
        }
        let mut flipped = resized;
        for (index, slot) in owners.iter_mut().enumerate() {
            let output = self.output_handles.get(index).unwrap_or(&self.output);
            // The walk's cover, not `covering_fullscreen`: that one runs `xwayland_occlusion::update` while
            // `cover_owners` is borrowed, and it would flip on a windowless cover that hides nothing.
            // Activation is part of the slot: a focus move that un-activates a game reveals its panels.
            let now = crate::scene::walk_cover_on(self, output)
                .map(|id| (id, crate::scene::cover_active_on(self, output, id)));
            if *slot != now {
                *slot = now;
                flipped = true;
            }
        }
        flipped
    }

    /// Cached lookup for commit classification. The first lookup of a surface scans the managed
    /// windows once; later commits answer from the map. A model revision change (map, unmap,
    /// destroy, workspace, minimise) or a managed-set change drops stale answers, and an X11
    /// window still awaiting `wl_surface` association keeps every answer provisional so the
    /// surface it gains is found on its next commit.
    pub(crate) fn window_for_surface_cached(&self, surface: &WlSurface) -> Option<WindowId> {
        let key = surface.id();
        let model_revision = self.model.revision();
        let managed_count = self.toplevels.len() + self.x11.len();
        if let SurfaceWindowLookup::Hit(window) =
            self.surface_window_cache
                .borrow()
                .get(&key, model_revision, managed_count)
        {
            return window;
        }
        let window = self.window_for_surface(surface);
        let pending_associations = self
            .x11
            .iter()
            .filter(|(_, window)| window.wl_surface().is_none())
            .count();
        self.surface_window_cache.borrow_mut().insert(
            key,
            CachedSurfaceWindow {
                window,
                model_revision,
                managed_count,
                pending_associations,
            },
        );
        window
    }

    /// Records a managed window's surface at map time so its first commit needs no scan.
    pub(crate) fn cache_surface_window(&self, surface: &WlSurface, id: WindowId) {
        let pending_associations = self
            .x11
            .iter()
            .filter(|(_, window)| window.wl_surface().is_none())
            .count();
        self.surface_window_cache.borrow_mut().insert(
            surface.id(),
            CachedSurfaceWindow {
                window: Some(id),
                model_revision: self.model.revision(),
                managed_count: self.toplevels.len() + self.x11.len(),
                pending_associations,
            },
        );
    }

    /// Forgets one surface so the next lookup rescans (unmap, destroy, reassociation).
    pub(crate) fn invalidate_surface_window(&self, surface: &WlSurface) {
        self.surface_window_cache
            .borrow_mut()
            .invalidate(&surface.id());
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<WindowId> {
        self.toplevels
            .iter()
            .find(|(_, top)| top.wl_surface() == surface)
            .map(|(id, _)| *id)
            .or_else(|| {
                self.x11
                    .iter()
                    .find(|(_, window)| window.wl_surface().as_ref() == Some(surface))
                    .map(|(id, _)| *id)
            })
    }

    /// Surface drawn for a managed window, whichever protocol it arrived on.
    pub fn window_wl_surface(&self, id: WindowId) -> Option<WlSurface> {
        match self.toplevel(id) {
            Some(top) => Some(top.wl_surface().clone()),
            None => self.x11_window(id)?.wl_surface(),
        }
    }
}
