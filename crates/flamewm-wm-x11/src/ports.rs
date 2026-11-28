//! Window, workspace, input, application, session and shortcut ports plus the
//! window-snapshot responsibility for the X11 desktop adapter.
//!
//! Split from `lib.rs`: the facade keeps connection state, the shared property
//! helpers, and the pure derivation functions its tests exercise. `use super::*`
//! keeps the existing `X11Desktop` helpers and imports in scope; no behaviour or
//! visual result changes. This mirrors the facade pattern in
//! `.vendor/smithay-master/src/desktop/wayland/popup/mod.rs`
//! (`mod grab; mod manager; pub use grab::*; pub use manager::*;`).

use super::*;

impl X11Desktop {
    /// Reads one managed window's snapshot. The caller supplies the root-level
    /// context (display, workspace, focused window) so a full snapshot reads it once.
    /// Independent property requests are sent before the first reply is awaited.
    fn snapshot_window(
        &self,
        window: Window,
        display: &DisplaySnapshot,
        workspace: &WorkspaceSnapshot,
        active: Option<Window>,
    ) -> FlameResult<flamewm_api::window::WindowSnapshot> {
        let tree_cookie = self.conn.query_tree(window).map_err(FlameError::io)?;
        let states_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_STATE"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let types_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_WINDOW_TYPE"),
                AtomEnum::ATOM,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let desktop_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_DESKTOP"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let name_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atom("_NET_WM_NAME"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .ok();
        let class_cookie = self
            .conn
            .get_property(
                false,
                window,
                self.atom("WM_CLASS"),
                AtomEnum::ANY,
                0,
                u32::MAX,
            )
            .map_err(FlameError::io)?;
        let parent = tree_cookie.reply().map_err(FlameError::io)?.parent;
        let geometry_window = if parent == self.root { window } else { parent };
        let geometry_cookie = self
            .conn
            .get_geometry(geometry_window)
            .map_err(FlameError::io)?;
        let states: Vec<u32> = states_cookie
            .reply()
            .map_err(FlameError::io)?
            .value32()
            .map_or_else(Vec::new, Iterator::collect);
        let types: Vec<u32> = types_cookie
            .reply()
            .map_err(FlameError::io)?
            .value32()
            .map_or_else(Vec::new, Iterator::collect);
        let desktop = desktop_cookie
            .reply()
            .map_err(FlameError::io)?
            .value32()
            .and_then(|mut values| values.next())
            .unwrap_or(0);
        let title_bytes = match name_cookie.and_then(|cookie| cookie.reply().ok()) {
            Some(reply) => reply.value,
            None => self.property_bytes(window, "WM_NAME")?,
        };
        let title = shared::text_from_bytes(&title_bytes);
        let wm_class_bytes = class_cookie.reply().map_err(FlameError::io)?.value;
        let (wm_instance, wm_class) = parse_wm_class(&wm_class_bytes);
        let geometry = geometry_cookie.reply().map_err(FlameError::io)?;
        let outer = Rect::new(
            i32::from(geometry.x),
            i32::from(geometry.y),
            i32::from(geometry.width),
            i32::from(geometry.height),
        );
        let output = output_for_window_rect(&display.outputs, outer)
            .unwrap_or_else(|| OutputId::new("default"));
        let has = |name: &str| states.contains(&self.atom(name));
        // Utility, dock and splash windows are never tasks, whatever their state says.
        let untasked_type = [
            "_NET_WM_WINDOW_TYPE_DOCK",
            "_NET_WM_WINDOW_TYPE_UTILITY",
            "_NET_WM_WINDOW_TYPE_SPLASH",
        ]
        .iter()
        .any(|name| types.contains(&self.atom(name)));
        let state = if has("_NET_WM_STATE_FULLSCREEN") {
            flamewm_api::window::WindowState::Fullscreen
        } else if has("_NET_WM_STATE_HIDDEN") {
            flamewm_api::window::WindowState::Minimized
        } else if has("_NET_WM_STATE_MAXIMIZED_VERT") && has("_NET_WM_STATE_MAXIMIZED_HORZ") {
            flamewm_api::window::WindowState::Maximized
        } else {
            flamewm_api::window::WindowState::Normal
        };
        Ok(flamewm_api::window::WindowSnapshot {
            reference: WindowRef::new(u64::from(window), self.ensure_generation(window)),
            title,
            app_id: window_application_id(&self.catalog, &wm_instance, &wm_class),
            outer_geometry: outer,
            restore_geometry: outer,
            state,
            sticky: has("_NET_WM_STATE_STICKY"),
            focused: active == Some(window),
            workspace: WorkspaceRef::new(signed(desktop), workspace.revision),
            output,
            state_generation: self.generation_of(window),
            unresponsive: self.unresponsive.borrow().contains(&window),
            skip_taskbar: has("_NET_WM_STATE_SKIP_TASKBAR") || untasked_type,
            attention: has("_NET_WM_STATE_DEMANDS_ATTENTION"),
        })
    }
}

impl WindowPort for X11Desktop {
    fn get(&self, reference: WindowRef) -> FlameResult<flamewm_api::window::WindowSnapshot> {
        let window = self.check_window(reference)?;
        let display = self.display_snapshot()?;
        let workspace = self.workspace_snapshot()?;
        let active = self
            .property32(self.root, "_NET_ACTIVE_WINDOW")?
            .first()
            .copied();
        self.snapshot_window(window, &display, &workspace, active)
    }
    fn snapshot(&self) -> FlameResult<Vec<flamewm_api::window::WindowSnapshot>> {
        let windows = self.managed_windows()?;
        // Root-level context is read once per snapshot, not once per window (the old
        // per-window get() re-scanned managed_windows and re-read the root each time).
        let (Ok(display), Ok(workspace), Ok(active)) = (
            self.display_snapshot(),
            self.workspace_snapshot(),
            self.property32(self.root, "_NET_ACTIVE_WINDOW"),
        ) else {
            return Ok(Vec::new());
        };
        let active = active.first().copied();
        Ok(windows
            .into_iter()
            .filter_map(|window| {
                self.snapshot_window(window, &display, &workspace, active)
                    .ok()
            })
            .collect())
    }
    fn activate(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        self.client_message(window, "_NET_ACTIVE_WINDOW", [2, CURRENT_TIME, 0, 0, 0])
    }
    fn minimize(&mut self, w: WindowRef) -> FlameResult<()> {
        // EWMH state route: ADD _NET_WM_STATE_HIDDEN so the in-WM minimize
        // path runs with ignore_unmap protection and stays managed. Raw
        // unmap would trigger handle_unmap -> unmanage (self-destruction).
        let window = self.check_window(w)?;
        self.bump_generation(window);
        self.send_state(
            window,
            self.atom("_NET_WM_STATE_HIDDEN"),
            FeatureAction::Add,
        )
    }
    fn maximize(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        for name in [
            "_NET_WM_STATE_MAXIMIZED_VERT",
            "_NET_WM_STATE_MAXIMIZED_HORZ",
        ] {
            self.send_state(window, self.atom(name), FeatureAction::Add)?;
        }
        Ok(())
    }
    fn restore(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        // Restore means unminimize. Maximize is an independent placement and must survive a
        // minimize/restore cycle: removing the MAXIMIZED atoms here would return the window
        // demaximized (taskbar click on a minimized maximized window).
        for name in RESTORE_REMOVED_STATES {
            self.send_state(window, self.atom(name), FeatureAction::Remove)?;
        }
        Ok(())
    }
    fn close(&mut self, w: WindowRef) -> FlameResult<()> {
        let window = self.check_window(w)?;
        self.bump_generation(window);
        self.generations.borrow_mut().remove(&window);
        self.client_message(window, "_NET_CLOSE_WINDOW", [CURRENT_TIME, 2, 0, 0, 0])
    }
    fn set_outer_geometry(&mut self, w: WindowRef, geometry: Rect) -> FlameResult<()> {
        let geometry = shared::window_geometry_aux(geometry)?;
        let window = self.check_window(w)?;
        self.bump_generation(window);
        self.conn
            .configure_window(window, &geometry)
            .map_err(FlameError::io)?
            .check()
            .map_err(FlameError::io)?;
        self.flush()
    }
    fn work_area(&self, _w: WindowRef) -> FlameResult<Rect> {
        self.root_work_area()
    }
    fn output(&self, w: WindowRef) -> FlameResult<OutputId> {
        Ok(self.get(w)?.output)
    }
    fn feature_snapshot(&self, w: WindowRef) -> FlameResult<WindowFeatureSnapshot> {
        let states = self.property32(self.check_window(w)?, "_NET_WM_STATE")?;
        Ok(shared::feature_snapshot(&states, |name| self.atom(name)))
    }
    fn apply_window_feature(
        &mut self,
        w: WindowRef,
        feature: WindowFeature,
        action: FeatureAction,
    ) -> FlameResult<()> {
        let atom = match feature {
            WindowFeature::Sticky => "_NET_WM_STATE_STICKY",
            WindowFeature::Modal => "_NET_WM_STATE_MODAL",
            WindowFeature::Shaded => "_NET_WM_STATE_SHADED",
            WindowFeature::SkipTaskbar => "_NET_WM_STATE_SKIP_TASKBAR",
            WindowFeature::SkipPager => "_NET_WM_STATE_SKIP_PAGER",
            WindowFeature::Above => "_NET_WM_STATE_ABOVE",
            WindowFeature::Below => "_NET_WM_STATE_BELOW",
            WindowFeature::DemandsAttention => "_NET_WM_STATE_DEMANDS_ATTENTION",
        };
        let window = self.check_window(w)?;
        self.bump_generation(window);
        self.send_state(window, self.atom(atom), action)
    }
}

impl WorkspacePort for X11Desktop {
    fn workspace_snapshot(&self) -> FlameResult<WorkspaceSnapshot> {
        let count = self
            .property32(self.root, "_NET_NUMBER_OF_DESKTOPS")?
            .first()
            .copied()
            .unwrap_or(1) as usize;
        let active_index = self
            .property32(self.root, "_NET_CURRENT_DESKTOP")?
            .first()
            .copied()
            .unwrap_or(0) as usize;
        let bytes = self.property_bytes(self.root, "_NET_DESKTOP_NAMES")?;
        Ok(shared::workspace_snapshot(
            count,
            active_index,
            &bytes,
            workspace_generation(),
        ))
    }
    fn activate_workspace(&mut self, index: usize, expected_revision: u64) -> FlameResult<()> {
        // Only the desktop count is needed here; reading the full snapshot
        // costs three blocking GetProperty round trips. The revision is checked
        // against the workspace generation counter, not a second snapshot fetch.
        let count = self
            .property32(self.root, "_NET_NUMBER_OF_DESKTOPS")?
            .first()
            .copied()
            .unwrap_or(1)
            .max(1) as usize;
        if expected_revision != workspace_generation() {
            return Err(FlameError::stale("workspace revision changed"));
        }
        if index >= count {
            return Err(FlameError::invalid("workspace index is outside topology"));
        }
        self.client_message(
            self.root,
            "_NET_CURRENT_DESKTOP",
            [index as u32, CURRENT_TIME, 0, 0, 0],
        )?;
        Ok(())
    }
    fn move_window_to_workspace(&mut self, w: WindowRef, target: usize) -> FlameResult<()> {
        let current = self.workspace_snapshot()?;
        if target >= current.count {
            return Err(FlameError::invalid("workspace index is outside topology"));
        }
        let window = self.check_window(w)?;
        self.bump_generation(window);
        self.client_message(
            window,
            "_NET_WM_DESKTOP",
            [target as u32, CURRENT_TIME, 0, 0, 0],
        )
    }
    fn switch_workspace_with_window(
        &mut self,
        _w: WindowRef,
        _target: usize,
        _revision: u64,
    ) -> FlameResult<()> {
        Err(unsupported(
            "X11 EWMH has no atomic workspace-and-window transaction",
        ))
    }
    fn apply_workspace_plan(&mut self, plan: &WorkspacePlan) -> FlameResult<()> {
        plan.validate()?;
        if matches!(plan.kind, WorkspacePlanKind::Activate) {
            return self.activate_workspace(plan.new_active, plan.expected_revision);
        }
        // The WM observes these root writes as an external change and adopts the
        // topology, bumping the workspace generation once (see events.rs).
        flamewm_x11_desktop::apply_workspace_plan_to_root(&self.conn, self.root, plan)
    }
}

impl InputPort for X11Desktop {
    fn root_pointer(&self) -> FlameResult<PointerPosition> {
        shared::root_pointer(&self.conn, self.root, || self.display_snapshot())
    }
}

impl ApplicationPort for X11Desktop {
    fn launch(
        &mut self,
        app: &DesktopAppId,
        options: &ApplicationLaunchOptions,
    ) -> FlameResult<()> {
        // Shared catalog with refresh-on-miss: an app installed after WM start still launches.
        flamewm_applications::launch_application_resolved(app, options)
    }
    fn launch_uri(&mut self, uri: &str) -> FlameResult<()> {
        flamewm_applications::spawn_reaped(Command::new("xdg-open").arg(uri)).map(|_| ())
    }
}

impl SessionPort for X11Desktop {
    fn session_capabilities(&self) -> SessionCapabilities {
        SessionCapabilities {
            lock: Path::new("/usr/bin/loginctl").exists(),
            logout: flamewm_x11_desktop::session_logout_supported(),
            suspend: Path::new("/usr/bin/systemctl").exists(),
            reboot: Path::new("/usr/bin/systemctl").exists(),
            shutdown: Path::new("/usr/bin/systemctl").exists(),
        }
    }
    fn perform_session_action(&mut self, action: SessionAction) -> FlameResult<()> {
        let (program, args): (&str, &[&str]) = match action {
            SessionAction::Lock => return flamewm_x11_desktop::start_lock_screen(),
            SessionAction::LockPreview => return flamewm_x11_desktop::start_lock_preview(),
            SessionAction::ScreensaverPreview => {
                return flamewm_x11_desktop::start_screensaver_preview();
            }
            SessionAction::Logout => {
                if !flamewm_x11_desktop::session_logout_supported() {
                    return Err(FlameError::new(
                        ErrorCode::Unavailable,
                        "logout requires a managed FlameWM session",
                    ));
                }
                flamewm_x11_desktop::request_session_logout();
                return Ok(());
            }
            SessionAction::Suspend => ("systemctl", &["suspend"]),
            SessionAction::Reboot => ("systemctl", &["reboot"]),
            SessionAction::Shutdown => ("systemctl", &["poweroff"]),
        };
        // `systemctl suspend|reboot|poweroff` can block for the whole power transition, so it
        // runs reaped and off the WM loop; only a spawn failure is reported to the caller.
        flamewm_applications::spawn_reaped(Command::new(program).args(args)).map(|_| ())
    }
}

/// Process-wide passive-grab state for Settings hotkeys. `X11Desktop` is
/// rebuilt per event, so the grab set must not live on the instance.
static SHORTCUT_GRABS: Mutex<ShortcutGrabs> = Mutex::new(ShortcutGrabs::new());

fn shortcut_grabs() -> MutexGuard<'static, ShortcutGrabs> {
    SHORTCUT_GRABS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Resolves a `KeyPress` (keycode and modifier state) to the active action id.
pub(crate) fn shortcut_action_for_key(keycode: u8, state: u16) -> Option<String> {
    let matched = shortcut_grabs()
        .action_for_key(keycode, state)
        .map(str::to_owned);
    if wm::key_diag_enabled() {
        // Same masking as ShortcutGrabs::action_for_key: NumLock/CapsLock ignored.
        let lock_bits =
            flamewm_x11_desktop::shortcuts::MOD_LOCK | flamewm_x11_desktop::shortcuts::MOD_NUM_LOCK;
        eprintln!(
            "flamewm: shortcut lookup keycode={} masked_state={:04x} grab_matched={} action={}",
            keycode,
            state & !lock_bits,
            matched.is_some(),
            matched.as_deref().unwrap_or("none")
        );
    }
    matched
}

impl ShortcutPort for X11Desktop {
    fn prepare_shortcuts(&mut self, desired: &BTreeMap<String, KeyBinding>) -> FlameResult<()> {
        let table = read_keyboard_table(&*self.conn)?;
        shortcut_grabs().prepare(desired, &table)
    }
    fn commit_shortcuts(&mut self) -> FlameResult<()> {
        let mut backend = XGrabBackend::new(&*self.conn, self.root);
        shortcut_grabs().commit(&mut backend)
    }
    fn rollback_shortcuts(&mut self) {
        let mut backend = XGrabBackend::new(&*self.conn, self.root);
        shortcut_grabs().rollback(&mut backend);
    }
}

/// Diagnostic only (`FLAMEWM_KEY_DIAG=1)`: one line per committed startup binding
/// (the effective set, persisted hotkeys over defaults) with the keysym and
/// every keycode the server maps that keysym to. The grab itself is performed by
/// `PlatformHost::commit_startup_shortcuts` through `ShortcutPort`.
pub(crate) fn log_committed_startup_shortcuts(
    port: &X11Desktop,
    bindings: &BTreeMap<String, KeyBinding>,
) {
    if !wm::key_diag_enabled() {
        return;
    }
    let table = match read_keyboard_table(&*port.conn) {
        Ok(table) => table,
        Err(error) => {
            eprintln!(
                "flamewm: shortcut commit diag: keyboard table unreadable: {}",
                error.message
            );
            return;
        }
    };
    for (action, binding) in bindings {
        let Some(value) = binding.0.as_deref() else {
            eprintln!("flamewm: shortcut committed action={action} binding=unbound");
            continue;
        };
        match flamewm_x11_desktop::shortcuts::parse_binding(value) {
            Ok(chord) => {
                let keycodes = flamewm_x11_desktop::shortcuts::KeycodeLookup::keycodes_for(
                    &table,
                    chord.keysym,
                );
                eprintln!(
                    "flamewm: shortcut committed action={action} binding={value} keysym=0x{:04x} keycodes={keycodes:?}",
                    chord.keysym
                );
            }
            Err(error) => eprintln!(
                "flamewm: shortcut committed action={action} binding={value} parse_error={}",
                error.message
            ),
        }
    }
}
