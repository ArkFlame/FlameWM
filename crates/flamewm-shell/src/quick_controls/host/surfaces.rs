use super::*;

/// Pure helpers for the close-one/close-none contract: `take_close_target`
/// consumes open and yields the single kind to close (None = zero calls).
#[must_use]
pub fn take_close_target(open: Option<QuickControlKind>) -> Option<QuickControlKind> {
    open
}

pub struct HelperSurfaces {
    /// One lazily created surface per kind (see [`Self::slot`]). A surface is
    /// created on its first open and kept until shutdown: close only unmaps,
    /// and destroying a live display surface defers native library unloads.
    pub(crate) handles: [Option<SurfaceHandle>; 6],
    pub(crate) password_dialog: Option<SurfaceHandle>,
    pub(crate) password_identity: Option<(u64, u64)>,
    pub(crate) password_dismissed: Option<(u64, u64)>,
    pub(crate) password_focus: usize,
    pub(crate) network_work_area: Option<flamewm_api::Rect>,
    /// Output scale percent of the open Network popup; the Wi-Fi dialog lays out at it too.
    pub(crate) network_scale_percent: Option<u16>,
    pub open: Option<QuickControlKind>,
}

impl Default for HelperSurfaces {
    fn default() -> Self {
        Self::new()
    }
}

impl HelperSurfaces {
    #[must_use]
    pub fn new() -> Self {
        Self {
            handles: [None; 6],
            password_dialog: None,
            password_identity: None,
            password_dismissed: None,
            password_focus: 0,
            network_work_area: None,
            network_scale_percent: None,
            open: None,
        }
    }

    pub(crate) fn slot(kind: QuickControlKind) -> usize {
        match kind {
            QuickControlKind::Audio => 0,
            QuickControlKind::Network => 1,
            QuickControlKind::Bluetooth => 2,
            QuickControlKind::Calendar => 3,
            QuickControlKind::Battery => 4,
            QuickControlKind::Weather => 5,
        }
    }

    /// Existing surface for `kind`, if it has been created.
    #[must_use]
    pub fn handle(&self, kind: QuickControlKind) -> Option<SurfaceHandle> {
        self.handles[Self::slot(kind)]
    }

    /// Surface for `kind`, decoding its document and creating it on first use.
    pub fn ensure(
        &mut self,
        runtime: &mut SurfaceRuntime,
        kind: QuickControlKind,
    ) -> Result<SurfaceHandle, String> {
        if let Some(handle) = self.handle(kind) {
            return Ok(handle);
        }
        let (bytes, title) = match kind {
            QuickControlKind::Audio => (AUDIO_ARTIFACT, AUDIO_POPUP_TITLE),
            QuickControlKind::Network => (NETWORK_ARTIFACT, NETWORK_POPUP_TITLE),
            QuickControlKind::Bluetooth => (BLUETOOTH_ARTIFACT, BLUETOOTH_POPUP_TITLE),
            QuickControlKind::Calendar => (CALENDAR_ARTIFACT, CALENDAR_POPUP_TITLE),
            QuickControlKind::Battery => (BATTERY_ARTIFACT, BATTERY_POPUP_TITLE),
            QuickControlKind::Weather => (WEATHER_ARTIFACT, WEATHER_POPUP_TITLE),
        };
        let handle = create_surface(runtime, bytes, title)?;
        if kind == QuickControlKind::Audio {
            // A fresh document must not inherit the previous document's
            // projection digest (see the `LAST_AUDIO_PROJECTION` audit note).
            crate::projection::reset_audio_projection_cache();
        }
        self.handles[Self::slot(kind)] = Some(handle);
        Ok(handle)
    }

    /// Close only the currently open surface (open=kind). No-op when none
    /// is open (zero close calls). The real close span wraps the actual
    /// ungrab/unmap turn.
    /// Pure close-target selection: returns the single handle to close,
    /// or None when nothing is open (zero close calls). Keeps the
    /// close-one/close-none contract testable without an X11 runtime.
    pub fn close_handle(&mut self) -> Option<SurfaceHandle> {
        take_close_target(self.open.take()).and_then(|kind| self.handle(kind))
    }

    pub fn close(&mut self, runtime: &mut SurfaceRuntime) {
        self.hide_password_dialog(runtime);
        self.network_work_area = None;
        self.network_scale_percent = None;
        let Some(surface) = self.close_handle() else {
            return;
        };
        let _span = crate::runtime::shell_span("shell.quick.close/ungrab/unmap").start();
        let _ = close_helper(runtime, surface);
    }

    /// Shutdown path: close the open surface (the shared close owner performs
    /// ungrab/unmap/present/flush), then destroy all helpers. Every failure is
    /// diagnosed and returned so the process owner can choose nonzero exit.
    pub fn shutdown(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), UiBackendError> {
        let mut first_error = None;
        self.hide_password_dialog(runtime);
        if let Some(surface) = self.password_dialog.take() {
            if let Err(error) = runtime.destroy(surface) {
                first_error = Some(error);
            }
        }
        if let Some(surface) = self.close_handle() {
            let _span = crate::runtime::shell_span("shell.quick.close/ungrab/unmap").start();
            if let Err(error) = close_helper(runtime, surface) {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: popup close during shutdown failed: {error}"
                );
                first_error = Some(UiBackendError::Renderer(error.to_string()));
            }
        }
        for surface in self.handles.iter_mut().filter_map(Option::take) {
            if let Err(error) = runtime.destroy(surface) {
                flamewm_api::diag_eprintln!(
                    "flamewm-quick-control: surface destroy during shutdown failed: {error:?}"
                );
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

pub(crate) fn create_surface(
    runtime: &mut SurfaceRuntime,
    bytes: &'static [u8],
    title: &str,
) -> Result<SurfaceHandle, String> {
    let document = decode_document(bytes)?;
    runtime
        .create_surface(
            UiTemplate::new(document),
            SurfaceConfig {
                width: 1,
                height: 1,
                title: title.to_owned(),
                role: SurfaceRole::PopupMenu,
                input: SurfaceInputMode::Interactive,
                initially_visible: false,
                x: 0,
                y: 0,
                identity: None,
            },
        )
        .map_err(|error| format!("{error:?}"))
}

/// Parent-side helper: restart the supervisor with the J07 static span
/// (`shell.quick_control.restart`). Failures are nonfatal: the caller logs
/// and keeps the shell running without quick-control popups.
pub fn poll_supervisor_nonfatal(supervisor: &mut QuickControlSupervisor) {
    let _span = crate::runtime::shell_span("shell.quick_control.restart").start();
    match supervisor.poll() {
        Ok(_) => {}
        Err(SupervisorError::RestartBudgetExhausted) => {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: quick-control restart budget exhausted; continuing without helper"
            );
        }
        Err(error) => {
            flamewm_api::diag_eprintln!("flamewm-shell: quick-control poll: {error}");
        }
    }
}

/// Parent-side open: compute the retained anchor + work area + edge and
/// forward to the supervisor, then return immediately. Nonfatal on
/// failure: the shell loop survives and the popup simply stays closed.
pub fn open_via_supervisor_nonfatal(
    supervisor: &mut QuickControlSupervisor,
    kind: QuickControlKind,
    anchor: flamewm_api::Rect,
    work_area: flamewm_api::Rect,
    panel_edge: flamewm_api::PanelEdge,
    dock: Option<flamewm_api::Rect>,
) {
    let _span = crate::runtime::shell_span("shell.quick_control.open_request").start();
    if let Err(error) = supervisor.open(super::super::protocol::OpenRequest {
        kind,
        anchor,
        work_area,
        panel_edge,
        dock,
        scope: None,
        scale_percent: None,
    }) {
        flamewm_api::diag_eprintln!("flamewm-shell: quick-control open failed (nonfatal): {error}");
    }
}

pub fn open_via_supervisor_scoped_nonfatal(
    supervisor: &mut QuickControlSupervisor,
    request: super::super::protocol::OpenRequest,
    scope: super::super::protocol::OpenScope,
) -> bool {
    let _span = crate::runtime::shell_span("shell.quick_control.open_request").start();
    match supervisor.open_scoped(request, scope) {
        Ok(()) => true,
        Err(error) => {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: quick-control open failed (nonfatal): {error}"
            );
            false
        }
    }
}
