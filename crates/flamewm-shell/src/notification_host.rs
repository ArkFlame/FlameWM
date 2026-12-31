use super::*;
use std::borrow::Cow;

#[path = "notification_placement.rs"]
mod placement;
use placement::{NotificationPlacement, TOAST_STACK_LIMIT};

pub(super) const NOTIFICATION_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-notification.rwr"));
const NOTIFICATION_WIDTH: u32 = 360;
const NOTIFICATION_HEIGHT: u32 = 148;
/// Toast height without action buttons: a two-line body plus the timeout bar. Actions add the row below.
const NOTIFICATION_COMPACT_HEIGHT: u32 = 112;
const NOTIFICATION_CENTER_ARTIFACT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-notification-center.rwr"));
const NOTIFICATION_CENTER_WIDTH: u32 = 380;
const NOTIFICATION_CENTER_HEIGHT: u32 = 520;
/// Once the startup burst (icon loads, backdrop decode, first paints) has settled, its freed
/// heap is handed back; later churn is trimmed on the minute clock tick.
pub(super) const STARTUP_HEAP_TRIM_DELAY: Duration = Duration::from_secs(10);
/// First retry delay for a degraded-start session control bus. Each consecutive failure doubles
/// it, up to [`BUS_RETRY_CAP`]. A successful attach stops the chain, so starting a fresh chain
/// begins again at this base.
pub(super) const BUS_RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// Upper bound on the control-bus retry delay: a long absence stops growing the cadence.
const BUS_RETRY_CAP: Duration = Duration::from_secs(300);

/// Caps the shift so `1 << shift` stays small; the delay itself is capped separately.
const BUS_RETRY_MAX_SHIFT: u32 = 6;

/// Delay before the attempt numbered `attempt` (0-based): doubles from [`BUS_RETRY_INTERVAL`]
/// and saturates at [`BUS_RETRY_CAP`]. Pure so the schedule is unit-testable without a reactor.
/// Mirrors `flamewm_shell::weather_host::weather_retry_delay`; kept local so main gains no import.
pub(super) fn bus_retry_delay(attempt: u32) -> Duration {
    BUS_RETRY_INTERVAL
        .saturating_mul(1_u32 << attempt.min(BUS_RETRY_MAX_SHIFT))
        .min(BUS_RETRY_CAP)
}

/// Panel node of the notification bell: the centre anchors to its root rect.
const BELL_NODE_ID: &str = "tray-notifications";

/// The taskbar the centre opened from: its output, and the bell's root rect on that panel.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CenterAnchor {
    output: flamewm_api::OutputId,
    icon: Option<flamewm_api::Rect>,
}

pub(super) struct NotificationHost {
    provider: flamewm_integrations_linux::notifications::NotificationProvider,
    /// One overlay surface per stack slot, nearest the panel edge first.
    toasts: Vec<SurfaceHandle>,
    /// The toasts on screen in stack order: `toasts[i]` shows `visible[i]`. Overflow is not listed.
    visible: Vec<flamewm_integrations_linux::notifications::NotificationView>,
    center: Option<SurfaceHandle>,
    /// Toast home: the primary output.
    placement: NotificationPlacement,
    /// Placement of the centre while it is open (or the last one it had).
    center_placement: NotificationPlacement,
    /// Where the centre opened. `None` means no taskbar origin, so it follows the primary output.
    center_anchor: Option<CenterAnchor>,
    center_open: bool,
    center_view: notification_center::CenterView,
    /// Latest popup backdrop percents for the centre, reapplied before each show.
    backdrop: Option<(u8, u8)>,
    /// Snapshot last projected into the centre and toast glass. A derived-only value change keeps
    /// the revision but must still reproject, so compare the whole snapshot, not just its revision.
    settings_projected: Option<SettingsSnapshot>,
    /// History revision the center was last projected from; `None` forces a projection.
    center_revision: Option<u64>,
    /// Active notification ids the center was last projected with; toast expiry changes them.
    center_active: Vec<u32>,
    /// Live action keys/default state, since an in-place replacement keeps its notification id.
    center_active_controls: Vec<notification_center::ActiveControls>,
    /// Tab-order row with keyboard focus; `None` when no row is focused.
    center_focus: Option<usize>,
    /// True when the provider queued a view change since the last projection. Only then is
    /// `active()` cloned; an unchanged turn costs no allocation.
    active_dirty: bool,
    /// Set when an outside press closed the centre; consumes the same click's opener release.
    closed_by_press: Option<Instant>,
    /// Loads toast icons by theme name; spawned at connect so its wake fd can be registered.
    icons: Option<IconLoader>,
    icon_root: PathBuf,
    /// Per stack slot: when its outstanding icon request was made; `None` when none is.
    icon_wait: [Option<Instant>; TOAST_STACK_LIMIT],
    /// True when the loader's wake fd is registered on the reactor, so icon arrival wakes the
    /// tick instead of a short poll. A loader spawned later has no registered source.
    icon_event_wake: bool,
    /// Earliest instant a failed loader spawn may be retried; `None` when no backoff is armed.
    icon_spawn_retry_at: Option<Instant>,
    /// Set by the shell's game mode. While true, `tick` does no projection, icon poll or deadline
    /// publish, so no periodic wake is armed; toasts queue in the provider until exit.
    game_active: bool,
    /// True when a suspended turn skipped work, so the exit edge owes one flush.
    game_deferred: bool,
    /// Set while the session is locked. Toasts keep queuing in the provider (and the history) but
    /// none is mapped, so an X11 lock never has notification text painted over or beside it.
    locked: bool,
    /// The toast the pointer rests on, if any. While set, the provider holds expiry for the whole stack.
    toast_hover: Option<SurfaceHandle>,
    /// Active toasts in the provider, shown or not. The stack shows "+N" for those it leaves out.
    toast_total: usize,
    /// Set when a toast surface call failed midway: the model and the surfaces may disagree, so the
    /// next pass reprojects every slot and hides every unused one instead of diffing.
    surfaces_stale: bool,
}

/// Template ids of the toast's action buttons, in client order. Fixed ids: a projection borrows
/// them instead of formatting one `String` per button. The array length ties them to
/// `MAX_VISIBLE_ACTIONS`, so raising that cap without adding ids fails to compile.
const TOAST_ACTION_IDS: [&str; notifications::MAX_VISIBLE_ACTIONS] = [
    "notification-action-1",
    "notification-action-2",
    "notification-action-3",
];

/// How long a toast waits for its named icon before keeping the fallback glyph.
const ICON_WAIT_LIMIT: Duration = Duration::from_secs(2);

/// True once an icon request has been outstanding for [`ICON_WAIT_LIMIT`].
fn icon_wait_expired(requested_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(requested_at) >= ICON_WAIT_LIMIT
}

/// Fine check step while a named icon is young: a quick loader answer shows within one step.
const ICON_FAST_POLL: Duration = Duration::from_millis(25);
/// Length of the fine-step window measured from the request.
const ICON_FAST_WINDOW: Duration = Duration::from_millis(100);
/// Middle check step for the window after the fine one; the loader is slow but not stuck.
const ICON_MID_POLL: Duration = Duration::from_millis(100);
/// End of the middle-step window, measured from the request.
const ICON_MID_WINDOW: Duration = Duration::from_millis(500);
/// Coarse check step once the middle window has passed; bounds the wakes of a stuck request.
const ICON_SLOW_POLL: Duration = Duration::from_millis(250);

/// Backoff between attempts to spawn the named-icon loader after a failed spawn. Same cadence as
/// the control-bus retry, so a fd or thread shortage costs one attempt per window, not per toast.
const ICON_SPAWN_RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// True when a loader spawn may be attempted now: no backoff is armed, or it has expired.
fn icon_spawn_due(retry_at: Option<Instant>, now: Instant) -> bool {
    retry_at.is_none_or(|at| now >= at)
}

/// Retry floor for a toast deadline that is already due when the wake is published. Expiry runs
/// before the publish, so a still-due instant means the provider could not make progress; retrying
/// at this floor keeps a failure bounded instead of turning dispatch into a busy loop.
const TOAST_RETRY_FLOOR: Duration = Duration::from_millis(50);

/// Delay before a failed toast pass runs again. It rides its own clock, so a stale stack converges
/// even when no other event wakes the host. Slower than the floor: a surface that keeps failing
/// costs a few wakes a second, not a spin.
const SURFACE_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// Next instant to check an unregistered icon loader, strictly after `now` and never past the
/// expiry limit, so the wait clears on schedule. The step backs off (25, 100, then 250 ms), so a
/// slow loader costs about a dozen wakes over the whole wait. A finished loader is collected by
/// the drain on the next wake, not by waiting out the step.
fn icon_poll_deadline(requested_at: Instant, now: Instant) -> Instant {
    let limit = requested_at + ICON_WAIT_LIMIT;
    let elapsed = now.saturating_duration_since(requested_at);
    let step = if elapsed < ICON_FAST_WINDOW {
        ICON_FAST_POLL
    } else if elapsed < ICON_MID_WINDOW {
        ICON_MID_POLL
    } else {
        ICON_SLOW_POLL
    };
    // Clamp to the limit first. The strictly-future guard only applies when the limit is already
    // behind `now`; `.max(now + step)` after the clamp let the final wake land up to one step past
    // the limit, so the expiry check ran late.
    let next = (now + step).min(limit);
    if next > now {
        next
    } else {
        now + ICON_FAST_POLL
    }
}

/// True when leaving game mode owes one flush: the host skipped work while suspended. Pure so the
/// exit edge is unit-testable; the host performs the single projection it names.
#[must_use]
fn game_exit_flush_due(was_active: bool, now_active: bool, deferred: bool) -> bool {
    was_active && !now_active && deferred
}

/// Append one diagnostics failure record when the notification daemon cannot start. Notifications
/// are the only lost capability: the shell, panel, dock and window management keep running.
fn record_notifications_unavailable(cause: String) {
    use flamewm_session_core::diagnostics::{
        append_record, current_user_fallback_log_path, session_log_path, BlastRadius, FailureCode,
        FailureRecord,
    };
    let fallback = current_user_fallback_log_path();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let log = session_log_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
        &fallback,
    );
    let record = FailureRecord::at_now(
        "notifications",
        FailureCode::SubsystemError,
        cause,
        BlastRadius::new(
            ["session", "shell", "wm", "panel", "dock"],
            ["notifications", "notification_center"],
        ),
        true,
    );
    if let Err(error) = append_record(&log, &record) {
        flamewm_api::diag_eprintln!(
            "flamewm-shell: notification failure record write failed: {error}"
        );
    }
}

/// Pure snapshot of the notification D-Bus startup handshake. No bus, timer or reactor resource is
/// held, so the degrade decision can be tested without a session bus.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NotificationStartup {
    /// Session bus connected and the `RequestName` call is queued. Its reply settles on a later
    /// turn, and either reply keeps the host (see `notification_degrade_cause`).
    Requested,
    /// Connected, but the name request could not be queued.
    NameRequestFailed(String),
    /// No session bus: the worker's connect failed.
    SessionBusUnavailable(String),
}

/// The one startup decision: `None` keeps the host; `Some(cause)` is the single notice to record
/// before degrading to `None`. A taken name is not a degradation: the provider keeps its
/// `NameOwnerChanged` watch and retries takeover when the current owner leaves, which is how a
/// stale daemon is displaced when `FlameWM` is the session desktop. Only a missing bus or a failed
/// request degrades, so either never aborts the shell, WM, panel or dock.
fn notification_degrade_cause(startup: &NotificationStartup) -> Option<String> {
    match startup {
        NotificationStartup::Requested => None,
        NotificationStartup::NameRequestFailed(message) => {
            Some(format!("notification D-Bus name request failed: {message}"))
        }
        NotificationStartup::SessionBusUnavailable(message) => Some(format!(
            "notification D-Bus session bus unavailable: {message}"
        )),
    }
}

/// Stack rank of a toast: critical before the rest, then the newest (highest id) first.
fn stack_rank(id: u32, critical: bool) -> (bool, std::cmp::Reverse<u32>) {
    (!critical, std::cmp::Reverse(id))
}

/// Keeps the toasts that the stack shows, in stack order: the best `TOAST_STACK_LIMIT` by rank.
fn stack_order(
    mut views: Vec<notifications::NotificationView>,
) -> Vec<notifications::NotificationView> {
    views.sort_by_key(|view| {
        stack_rank(
            view.id,
            view.urgency == notifications::NotificationUrgency::Critical,
        )
    });
    views.truncate(TOAST_STACK_LIMIT);
    views
}

/// The views game mode may show: critical only. Normal and low toasts stay queued in the provider
/// and the history until the game exits. Critical ones still show, as they do under Do Not Disturb.
fn game_mode_views(
    mut views: Vec<notifications::NotificationView>,
) -> Vec<notifications::NotificationView> {
    views.retain(|view| view.urgency == notifications::NotificationUrgency::Critical);
    views
}

/// Logical toast heights in stack order: a notification without actions gets the compact card.
fn stack_heights(views: &[notifications::NotificationView]) -> Vec<u32> {
    views
        .iter()
        .map(|view| {
            if view.actions.is_empty() {
                NOTIFICATION_COMPACT_HEIGHT
            } else {
                NOTIFICATION_HEIGHT
            }
        })
        .collect()
}

/// One toast surface for a stack slot: the notification template, sized to `toast` and scaled for
/// the output of its panel.
fn create_toast_surface(
    runtime: &mut SurfaceRuntime,
    toast: flamewm_api::Rect,
    scale_percent: u16,
) -> Result<SurfaceHandle, String> {
    let document = decode_document(NOTIFICATION_ARTIFACT)
        .map_err(|error| format!("decode notification UI: {error:?}"))?;
    let surface = runtime
        .create_surface(
            UiTemplate::new(document),
            SurfaceConfig {
                width: toast.width as u32,
                height: toast.height as u32,
                title: "FlameWM notification".to_owned(),
                role: SurfaceRole::Overlay,
                input: SurfaceInputMode::Interactive,
                initially_visible: false,
                x: toast.x,
                y: toast.y,
                identity: None,
            },
        )
        .map_err(|error| format!("create notification surface: {error:?}"))?;
    if let Err(error) = runtime.apply_output_scale(
        surface,
        flamewm_shell::runtime::panel_ui_scale(scale_percent),
    ) {
        let _ = runtime.destroy(surface);
        return Err(format!("scale notification surface: {error:?}"));
    }
    Ok(surface)
}

/// Writes one toast's text, action labels, state flags and progress into its surface.
fn project_toast_text(
    runtime: &mut SurfaceRuntime,
    toast: SurfaceHandle,
    notification: &notifications::NotificationView,
    app_line: &str,
) -> Result<(), String> {
    runtime
        .with_document(toast, |document| {
            document.text_ref("notification-app", app_line)?;
            document.text_ref(
                "notification-summary",
                &display_text(&notification.summary, 120),
            )?;
            document.text_ref("notification-body", &display_text(&notification.body, 500))?;
            document.visible("notification-actions", !notification.actions.is_empty())?;
            for (index, id) in TOAST_ACTION_IDS.into_iter().enumerate() {
                match notification.actions.get(index) {
                    Some(action) => {
                        document.visible(id, true)?;
                        document.text_ref(id, &display_text(&action.label, 24))?;
                    }
                    None => document.visible(id, false)?,
                }
            }
            // Mute needs a stable identity; an unidentified source can only be closed.
            document.visible("notification-mute", notification.app_key.is_some())?;
            document.visible("notification-progress", notification.progress.is_some())?;
            document.visible(
                "notification-urgency-critical",
                notification.urgency == notifications::NotificationUrgency::Critical,
            )?;
            document.visible(
                "notification-urgency-low",
                notification.urgency == notifications::NotificationUrgency::Low,
            )?;
            if let Some(progress) = notification.progress {
                document.size(
                    "notification-progress-fill",
                    3.32 * f32::from(progress),
                    4.0,
                )?;
            }
            Ok(())
        })
        .map_err(|error| format!("project notification: {error:?}"))
}

impl NotificationHost {
    pub(super) fn has_notifications(&self) -> bool {
        !self.provider.history().is_empty()
    }

    pub(super) const fn dnd_enabled(&self) -> bool {
        self.provider.history().dnd()
    }

    /// Builds the host over a session connection a worker opened (see `start_bus_dial`). It runs on
    /// the shell's first tick after the dial, the only place that holds the runtime the surfaces
    /// need. The name request is queued, so this never waits on the daemon: its reply settles on a
    /// later `on_ready`, and a refused name leaves the provider unavailable with its owner watch
    /// running.
    pub(super) fn connect_opened(
        runtime: &mut SurfaceRuntime,
        snapshot: &ShellSnapshot,
        icon_root: PathBuf,
        opened: flamewm_api::FlameResult<flamewm_dbus_reactor::BusPump>,
    ) -> Result<Option<Self>, String> {
        let mut provider = match opened {
            Ok(pump) => {
                flamewm_integrations_linux::notifications::NotificationProvider::from_pump(pump)
            }
            Err(error) => {
                let startup = NotificationStartup::SessionBusUnavailable(error.message);
                if let Some(cause) = notification_degrade_cause(&startup) {
                    record_notifications_unavailable(cause);
                }
                return Ok(None);
            }
        };
        let startup = match provider.request_name() {
            Ok(()) => NotificationStartup::Requested,
            Err(error) => NotificationStartup::NameRequestFailed(error.message),
        };
        if let Some(cause) = notification_degrade_cause(&startup) {
            record_notifications_unavailable(cause);
            return Ok(None);
        }
        let Some(placement) = placement::for_snapshot(snapshot) else {
            // Without a connected output there is nowhere to place the toast, so the host is not
            // created for this session. Record it like the other degrade causes: a silent drop
            // here would look like notifications that simply never arrive.
            record_notifications_unavailable(
                "notification host not started: no connected output in the startup snapshot"
                    .to_owned(),
            );
            let _ = provider.stop();
            return Ok(None);
        };
        let mut toasts: Vec<SurfaceHandle> = Vec::with_capacity(TOAST_STACK_LIMIT);
        for _ in 0..TOAST_STACK_LIMIT {
            match create_toast_surface(runtime, placement.toast, placement.scale_percent) {
                Ok(surface) => toasts.push(surface),
                Err(error) => {
                    for surface in toasts {
                        let _ = runtime.destroy(surface);
                    }
                    return Err(error);
                }
            }
        }
        // Spawn the named-icon loader here so its wake fd can be registered with the reactor
        // alongside the other fd sources. It stays idle until a toast asks for an icon.
        let icons = IconLoader::spawn(icon_root.clone(), String::new());
        let icon_spawn_retry_at = icons
            .is_none()
            .then(|| Instant::now() + ICON_SPAWN_RETRY_INTERVAL);
        let defaults = SettingsSnapshot::new(0);
        let backdrop = settings_projection::surface_backdrop_percents(&defaults);
        // The toast root is projected with the same defaults, so it is never an opaque CSS card
        // before the first settings snapshot arrives.
        for &toast in &toasts {
            if let Err(error) = runtime.with_document(toast, |document| {
                settings_projection::project(
                    document,
                    &defaults,
                    settings_projection::SurfaceKind::NotificationToast,
                )
            }) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification toast default projection failed (nonfatal): {error:?}"
                );
            }
            if let Err(error) = runtime.set_popup_backdrop(toast, Some(backdrop)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification toast backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        Ok(Some(Self {
            provider,
            toasts,
            visible: Vec::new(),
            center: None,
            placement,
            center_placement: placement,
            center_anchor: None,
            center_open: false,
            center_view: notification_center::CenterView::default(),
            backdrop: Some(backdrop),
            settings_projected: None,
            center_revision: None,
            center_active: Vec::new(),
            center_active_controls: Vec::new(),
            center_focus: None,
            active_dirty: true,
            closed_by_press: None,
            icon_event_wake: icons.is_some(),
            icon_spawn_retry_at,
            icons,
            icon_root,
            icon_wait: [None; TOAST_STACK_LIMIT],
            game_active: false,
            game_deferred: false,
            locked: false,
            toast_hover: None,
            toast_total: 0,
            surfaces_stale: false,
        }))
    }

    /// Feeds automatic Do Not Disturb: the user's setting and the `fullscreen` verdict. The shell
    /// passes true for any state that silences popups on its own: a fullscreen focus or a locked
    /// session. Only new normal popups read it, so no projection or flush is due on a change.
    pub(super) fn set_auto_dnd(&mut self, enabled: bool, fullscreen: bool) {
        self.provider.set_auto_dnd(enabled, fullscreen);
    }

    /// Feeds the shell's game-mode state. Entering runs one critical-only pass: normal toasts on
    /// screen are hidden and stay in the history and the provider. Exiting, after suppressed turns,
    /// runs one flush: the toast, icon and centre are projected from the queued provider state in a
    /// single pass.
    pub(super) fn set_game_mode(&mut self, runtime: &mut SurfaceRuntime, active: bool) {
        let was_active = self.game_active;
        if was_active == active {
            return;
        }
        self.game_active = active;
        if active {
            self.active_dirty = true;
            if let Err(error) = self.tick(runtime, None) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification game-mode update failed: {error}"
                );
            }
            return;
        }
        if game_exit_flush_due(was_active, active, self.game_deferred) {
            self.game_deferred = false;
            self.active_dirty = true;
            self.center_revision = None;
            if let Err(error) = self.tick(runtime, None) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification game-mode flush failed: {error}"
                );
            }
        }
    }

    /// Feeds the session lock state. Locking closes the centre, unmaps the toast and stops
    /// projection; unlocking runs one flush from the queued provider state, like a game-mode exit.
    pub(super) fn set_session_locked(&mut self, runtime: &mut SurfaceRuntime, locked: bool) {
        if self.locked == locked {
            return;
        }
        self.locked = locked;
        if locked {
            if self.center_open {
                self.toggle_center(runtime);
            }
            for &toast in &self.toasts {
                if let Err(error) = runtime.hide(toast) {
                    // The model is cleared below: a surface that stayed mapped needs the full pass.
                    self.surfaces_stale = true;
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: notification hide on lock failed: {error:?}"
                    );
                }
            }
            self.visible.clear();
            self.set_toast_hover(None);
            self.game_deferred = true;
        } else if self.game_deferred && !self.game_active {
            self.game_deferred = false;
            self.active_dirty = true;
            self.center_revision = None;
            if let Err(error) = self.tick(runtime, None) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification unlock flush failed: {error}"
                );
            }
        }
    }

    pub(super) fn watch(&self) -> BusWatch {
        self.provider.watch()
    }

    /// Wake fd of the toast icon worker, registered on the shell reactor so a finished
    /// raster wakes the tick that applies it (no periodic poll while the icon is pending).
    pub(super) fn icon_wake_fd(&self) -> Option<std::os::unix::io::RawFd> {
        self.icons.as_ref().map(IconLoader::wake_fd)
    }

    /// Drains icon wake bytes in the fd callback. False means the worker is gone and the
    /// source must be unregistered so an EOF-readable fd cannot spin the reactor.
    pub(super) fn drain_icon_wake(&self) -> bool {
        self.icons.as_ref().is_some_and(IconLoader::wake_drain)
    }

    /// Hands the image decode wake's read end to the shell's reactor registration, once per
    /// provider. The registration owns it; see `ImageWake`.
    pub(super) fn take_image_wake(
        &mut self,
    ) -> Option<flamewm_integrations_linux::notifications::ImageWake> {
        self.provider.take_image_wake()
    }

    /// Applies the decodes that finished since the last turn. The image registration drains its
    /// wake before calling this.
    pub(super) fn apply_finished_images(&mut self) {
        self.provider
            .apply_finished_images(std::time::Instant::now());
    }

    pub(super) fn on_ready(&mut self) -> Result<(), String> {
        self.provider
            .on_ready()
            .map(|_| ())
            .map_err(|error| error.message)
    }

    /// Installs a provider over a session connection a worker already opened, so the reactor never
    /// dials. The dead provider is stopped first: its name is released and its history save is
    /// queued before the fresh provider loads the history file. Its toasts were closed by `stop`;
    /// the dirty flags make the next tick reproject the toasts and the centre. A failure leaves the
    /// stopped provider in place for the next retry.
    pub(super) fn reconnect_bus(
        &mut self,
        pump: flamewm_dbus_reactor::BusPump,
    ) -> Result<(), String> {
        if let Err(error) = self.provider.stop() {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: notification release before reconnect failed (nonfatal): {}",
                error.message
            );
        }
        let mut provider =
            flamewm_integrations_linux::notifications::NotificationProvider::from_pump(pump);
        // The request is queued, so this reactor turn never waits on the bus. Its reply settles on
        // a later turn; a refused name leaves the provider unavailable with its owner watch
        // running, so it is not a failure here.
        provider.request_name().map_err(|error| error.message)?;
        self.provider = provider;
        self.active_dirty = true;
        self.center_revision = None;
        Ok(())
    }

    /// Holds toast expiry while the pointer rests on a toast of the stack, and resumes it once the
    /// pointer is on none. `hover` names the toast under the pointer, `None` when on none. The
    /// pause covers the whole stack. Idempotent, so a repeated enter or leave costs nothing.
    fn set_toast_hover(&mut self, hover: Option<SurfaceHandle>) {
        if self.toast_hover == hover {
            return;
        }
        self.toast_hover = hover;
        self.provider
            .set_expiry_paused(hover.is_some(), Instant::now());
    }

    /// Stack slot that owns `surface`, when it is one of the toast surfaces.
    fn toast_slot(&self, surface: SurfaceHandle) -> Option<usize> {
        self.toasts.iter().position(|toast| *toast == surface)
    }

    /// Installs the centre's opt-in desktop-layer backdrop. The runtime expects it before each
    /// first show, so the open path reapplies it as well as settings updates.
    fn apply_backdrop(&self, runtime: &mut SurfaceRuntime) {
        let Some(center) = self.center else {
            return;
        };
        let Some(percents) = self.backdrop else {
            return;
        };
        if let Err(error) = runtime.set_popup_backdrop(center, Some(percents)) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: notification center backdrop failed (nonfatal): {error:?}"
            );
        }
    }

    /// Projects the centre root and refreshes its backdrop after a settings change. The shell tick
    /// calls this with its live snapshot, mirroring `apply_start_backdrop` for the Start group.
    pub(super) fn sync_settings(
        &mut self,
        runtime: &mut SurfaceRuntime,
        settings: Option<&SettingsSnapshot>,
    ) {
        let Some(settings) = settings else {
            return;
        };
        if self.settings_projected.as_ref() == Some(settings) {
            return;
        }
        self.settings_projected = Some(settings.clone());
        self.backdrop = Some(settings_projection::surface_backdrop_percents(settings));
        if let Some(center) = self.center {
            if let Err(error) = runtime.with_document(center, |document| {
                settings_projection::project(
                    document,
                    settings,
                    settings_projection::SurfaceKind::NotificationCenter,
                )
            }) {
                // Partly written: forget the key so the next settings pass retries it.
                self.settings_projected = None;
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification center settings projection failed (nonfatal): {error:?}"
                );
            }
        }
        let toast_backdrop = settings_projection::surface_backdrop_percents(settings);
        for &toast in &self.toasts {
            if let Err(error) = runtime.with_document(toast, |document| {
                settings_projection::project(
                    document,
                    settings,
                    settings_projection::SurfaceKind::NotificationToast,
                )
            }) {
                self.settings_projected = None;
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification toast settings projection failed (nonfatal): {error:?}"
                );
            }
            if let Err(error) = runtime.set_popup_backdrop(toast, Some(toast_backdrop)) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification toast backdrop failed (nonfatal): {error:?}"
                );
            }
        }
        self.apply_backdrop(runtime);
        for &toast in self.toasts.iter().take(self.visible.len()) {
            if let Err(error) = runtime.redraw(toast) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification toast redraw failed (nonfatal): {error:?}"
                );
            }
        }
        if self.center_open {
            if let Some(center) = self.center {
                let _ = runtime.redraw(center);
            }
        }
    }

    /// Reconcile retained notification windows with the live panel and output geometry.
    /// A failed native update is retried on the next shell turn.
    pub(super) fn sync_placement(
        &mut self,
        runtime: &mut SurfaceRuntime,
        snapshot: &ShellSnapshot,
    ) {
        let Some(placement) = placement::for_snapshot(snapshot) else {
            return;
        };
        // An open centre follows its anchor (the clicked output and bell); without one it follows
        // the primary output like the toasts.
        let center_placement = match self.center_anchor.as_ref() {
            Some(anchor) => placement::for_output(snapshot, Some(&anchor.output), anchor.icon)
                .unwrap_or(self.center_placement),
            None => placement,
        };
        if placement == self.placement && center_placement == self.center_placement {
            return;
        }
        let update = |runtime: &mut SurfaceRuntime,
                      surface,
                      scale_percent: u16,
                      rect: flamewm_api::Rect,
                      visible| {
            let scale = flamewm_shell::runtime::panel_ui_scale(scale_percent);
            runtime.apply_output_scale(surface, scale)?;
            runtime.move_resize(
                surface,
                rect.x,
                rect.y,
                rect.width as u32,
                rect.height as u32,
            )?;
            runtime.mark_full(surface)?;
            // A settings/display update may arrive without a native input event.
            // Paint visible surfaces now instead of waiting for a later X event.
            if visible {
                runtime.redraw(surface)?;
            }
            Ok::<(), flamewm_ui_x11::UiBackendError>(())
        };
        let rects = placement.toast_stack(&stack_heights(&self.visible));
        for (slot, &toast) in self.toasts.iter().enumerate() {
            // A slot the new stack no longer fits is hidden here; the next tick drops its toast.
            let rect = rects.get(slot).copied();
            let shown = rect.is_some() && slot < self.visible.len();
            if let Err(error) = update(
                runtime,
                toast,
                placement.scale_percent,
                rect.unwrap_or(placement.toast),
                shown,
            ) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification toast placement failed (nonfatal): {error:?}"
                );
                return;
            }
            if !shown && slot < self.visible.len() {
                if let Err(error) = runtime.hide(toast) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: notification toast hide failed (nonfatal): {error:?}"
                    );
                }
            }
        }
        if rects.len() < self.visible.len() {
            self.active_dirty = true;
        }
        if let Some(center) = self.center {
            if let Err(error) = update(
                runtime,
                center,
                center_placement.scale_percent,
                center_placement.center,
                self.center_open,
            ) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification center placement failed (nonfatal): {error:?}"
                );
                return;
            }
        }
        self.placement = placement;
        self.center_placement = center_placement;
    }

    /// Anchors the centre to the taskbar that received the bell click: its output, and the bell's
    /// root rect on `panel`, the surface the click came from. With no output, it follows the
    /// primary output.
    fn anchor_center(
        &mut self,
        runtime: &SurfaceRuntime,
        snapshot: &ShellSnapshot,
        origin: Option<&flamewm_api::OutputId>,
        panel: SurfaceHandle,
    ) {
        self.center_anchor = origin.map(|output| CenterAnchor {
            output: output.clone(),
            icon: flamewm_shell::runtime::retained_source_rect(runtime, panel, BELL_NODE_ID),
        });
        let anchored = self
            .center_anchor
            .as_ref()
            .and_then(|anchor| placement::for_output(snapshot, Some(&anchor.output), anchor.icon));
        self.center_placement = anchored
            .or_else(|| placement::for_snapshot(snapshot))
            .unwrap_or(self.placement);
    }

    /// Handles the centre and bell events the shell router must not see. `origin` is the output of
    /// the panel that received `event`, when it is a panel surface: the bell opens the centre there.
    pub(super) fn handle_event(
        &mut self,
        event: &SurfaceEvent,
        runtime: &mut SurfaceRuntime,
        snapshot: &ShellSnapshot,
        origin: Option<&flamewm_api::OutputId>,
    ) -> bool {
        if event.action.action == "notification.center.clear"
            && event.action.phase == flamewm_ui_x11::ActionPhase::Release
            && event.action.inside
        {
            self.apply_center_command(notification_center::Command::Clear, runtime);
            return true;
        }
        if event.action.phase == flamewm_ui_x11::ActionPhase::Release
            && self.center == Some(event.surface)
            && notification_center::outside_press_closes(
                &event.action.action,
                event.action.inside,
                self.center_open,
            )
        {
            // Observed root press: the centre closes and the click still reaches the window under it.
            self.closed_by_press = Some(Instant::now());
            self.toggle_center(runtime);
            return true;
        }
        if self.center_open
            && self.center == Some(event.surface)
            && event.action.phase == flamewm_ui_x11::ActionPhase::Press
            && event.action.action == "__flamewm.ui.key"
        {
            let payload = event.action.text.as_deref().unwrap_or_default();
            return self.center_key(payload, runtime);
        }
        if self.toast_slot(event.surface).is_some()
            && event.action.phase == flamewm_ui_x11::ActionPhase::Hover
        {
            // Any hover node of a toast counts: leaving the card for one of its buttons sends a
            // leave and then an enter in the same turn. A leave ends the pause only from the toast
            // the pointer was on, so the pause holds across the move between stacked toasts.
            let hover = if event.action.inside {
                Some(event.surface)
            } else {
                self.toast_hover.filter(|hover| *hover != event.surface)
            };
            self.set_toast_hover(hover);
            return false;
        }
        if event.action.phase != flamewm_ui_x11::ActionPhase::Release || !event.action.inside {
            return false;
        }
        if self.center_open
            && notification_center::is_escape_key(
                &event.action.action,
                event.action.text.as_deref(),
            )
        {
            let center_had_focus = self.center == Some(event.surface);
            self.toggle_center(runtime);
            // Escape still reaches the shell's own popups unless the center had focus.
            return center_had_focus;
        }
        if self.center == Some(event.surface) {
            if let Some(command) = notification_center::Command::parse(&event.action.action) {
                self.apply_center_command(command, runtime);
            }
            return true;
        }
        // Secondary release on the notification bell is owned by the taskbar context menu.
        // Keep primary releases on the normal center-toggle path below.
        if event.action.action == notification_center::OPEN_ACTION
            && event.action.phase == flamewm_ui_x11::ActionPhase::Release
            && !notification_center::opens_center_on_release(
                &event.action.action,
                event.action.button,
            )
        {
            self.closed_by_press = None;
            return false;
        }
        if event.action.action == notification_center::OPEN_ACTION {
            // Secondary belongs to the tray context menu: let the shell router open it.
            if !notification_center::opens_center_on_release(
                &event.action.action,
                event.action.button,
            ) {
                // A right-click release never opens the centre, so the outside-press latch
                // from a centre it just closed must not swallow the next primary bell click.
                self.closed_by_press = None;
                return false;
            }
            // The bell release that closed the centre by outside press is the same click.
            if !notification_center::latch_consumes_open(&mut self.closed_by_press, Instant::now())
            {
                if !self.center_open {
                    self.anchor_center(runtime, snapshot, origin, event.surface);
                }
                self.toggle_center(runtime);
            }
            return true;
        }
        let Some(slot) = self.toast_slot(event.surface) else {
            return false;
        };
        // The card body carries no action: a click on it changes nothing, not even dismissal.
        // Only the explicit close and mute controls and the client's own buttons act.
        if let Some(notification) = self.visible.get(slot) {
            let id = notification.id;
            let app_key = notification.app_key.clone();
            let outcome = match event.action.action.as_str() {
                "notification.close" => self.provider.dismiss(id).map(drop),
                "notification.mute" => {
                    if let Some(key) = app_key.as_deref() {
                        self.set_source_muted(key, true);
                    }
                    Ok(())
                }
                action => {
                    let Some(button) = action
                        .strip_prefix("notification.action.")
                        .and_then(|index| index.parse::<usize>().ok())
                        .and_then(|index| notification.actions.get(index.wrapping_sub(1)))
                    else {
                        return false;
                    };
                    self.provider.invoke_action(id, &button.key).map(drop)
                }
            };
            if let Err(error) = outcome {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification action failed: {}",
                    error.message
                );
            }
        } else if event.action.action != "notification.close" {
            return false;
        }
        if let Err(error) = self.tick(runtime, None) {
            flamewm_api::diag_eprintln!("flamewm-shell: notification update failed: {error}");
        }
        true
    }

    fn toggle_center(&mut self, runtime: &mut SurfaceRuntime) {
        if self.center_open {
            self.center_open = false;
            self.center_anchor = None;
            self.center_focus = None;
            self.center_revision = None;
            // The toasts were hidden while the centre was open: only a dirty stack re-shows them.
            self.active_dirty = true;
            self.center_active.clear();
            self.center_active_controls.clear();
            let Some(center) = self.center.take() else {
                return;
            };
            let _ = runtime.ungrab_pointer(center);
            if let Err(error) = runtime.destroy(center) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification center teardown failed: {error:?}"
                );
            }
            // The toast returns now that the centre is closed.
            if let Err(error) = self.tick(runtime, None) {
                flamewm_api::diag_eprintln!("flamewm-shell: notification update failed: {error}");
            }
            return;
        }
        let center = match self.create_center(runtime) {
            Ok(center) => center,
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification center creation failed: {error}"
                );
                return;
            }
        };
        self.center = Some(center);
        self.apply_backdrop(runtime);
        let shown = {
            let shown = runtime.show(center);
            // The pointer grab hands the override-redirect centre keyboard focus, so Escape
            // reaches it. A refused grab leaves the centre open without that focus.
            if shown.is_ok() {
                if let Err(error) = runtime.grab_pointer(center) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: notification center focus grab failed: {error:?}"
                    );
                }
            }
            shown
        };
        if let Err(error) = shown {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: notification center toggle failed: {error:?}"
            );
            self.center = None;
            if let Err(destroy_error) = runtime.destroy(center) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification center teardown failed: {destroy_error:?}"
                );
            }
            return;
        }
        self.center_open = true;
        self.center_focus = None;
        self.center_revision = None;
        // Opening hides the toasts; without a dirty stack the tick below would leave them up.
        self.active_dirty = true;
        // Opening after a toast may have expired: project against the live active set. A closed
        // centre keeps the last known ids; a queued provider update reprojects on the next tick.
        let active = self.center_open.then(|| self.provider.active());
        if let Err(error) = self.refresh_center(runtime, active.as_deref()) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: notification center update failed: {error}"
            );
        }
        // Hides the toast that the centre now covers.
        if let Err(error) = self.tick(runtime, None) {
            flamewm_api::diag_eprintln!("flamewm-shell: notification update failed: {error}");
        }
    }

    fn create_center(&self, runtime: &mut SurfaceRuntime) -> Result<SurfaceHandle, String> {
        let document = decode_document(NOTIFICATION_CENTER_ARTIFACT)
            .map_err(|error| format!("decode notification center UI: {error:?}"))?;
        let rect = self.center_placement.center;
        let center = runtime
            .create_surface(
                UiTemplate::new(document),
                SurfaceConfig {
                    width: rect.width as u32,
                    height: rect.height as u32,
                    title: "FlameWM notification center".to_owned(),
                    role: SurfaceRole::Overlay,
                    input: SurfaceInputMode::Interactive,
                    initially_visible: false,
                    x: rect.x,
                    y: rect.y,
                    identity: None,
                },
            )
            .map_err(|error| format!("create notification center surface: {error:?}"))?;
        if let Err(error) = runtime.apply_output_scale(
            center,
            flamewm_shell::runtime::panel_ui_scale(self.center_placement.scale_percent),
        ) {
            let _ = runtime.destroy(center);
            return Err(format!("scale notification center: {error:?}"));
        }
        let defaults;
        let settings = if let Some(settings) = &self.settings_projected {
            settings
        } else {
            defaults = SettingsSnapshot::new(0);
            &defaults
        };
        if let Err(error) = runtime.with_document(center, |document| {
            settings_projection::project(
                document,
                settings,
                settings_projection::SurfaceKind::NotificationCenter,
            )
        }) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: notification center settings projection failed (nonfatal): {error:?}"
            );
        }
        Ok(center)
    }

    /// Mutes or unmutes one source by identity. Muting also closes its live popups; nothing else
    /// (the source application, its tasks, other sources, history) is touched.
    fn set_source_muted(&mut self, app_key: &str, muted: bool) {
        if !self.provider.set_app_muted(app_key, muted) {
            flamewm_api::diag_eprintln!("flamewm-shell: notification mute list is full");
            return;
        }
        if muted {
            if let Err(error) = self.provider.dismiss_app(app_key) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: closing muted notifications failed: {}",
                    error.message
                );
            }
        }
    }

    fn apply_center_command(
        &mut self,
        command: notification_center::Command,
        runtime: &mut SurfaceRuntime,
    ) {
        use notification_center::Command;
        if command == Command::Clear {
            for notification in self.provider.active() {
                if let Err(error) = self.provider.dismiss(notification.id) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: dismiss notification {} during clear all failed: {}",
                        notification.id,
                        error.message
                    );
                }
            }
            self.provider.clear_history();
            self.center_focus = None;
            self.center_revision = None;
            // Drain the batch of close updates and reproject both surfaces once.
            if let Err(error) = self.tick(runtime, None) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification clear all update failed: {error}"
                );
            }
            return;
        }
        match command {
            Command::Clear => {}
            Command::ToggleDnd => {
                let enabled = !self.provider.history().dnd();
                self.provider.set_dnd(enabled);
            }
            Command::ToggleGroupMute(index) => {
                let target = self
                    .center_view
                    .groups
                    .get(index)
                    .and_then(|group| Some((group.app_key.clone()?, group.muted)));
                if let Some((key, muted)) = target {
                    self.set_source_muted(&key, !muted);
                }
            }
            Command::UnmuteApp(index) => {
                let key = self
                    .center_view
                    .muted_apps
                    .get(index)
                    .map(|app| app.app_key.clone());
                if let Some(key) = key {
                    self.set_source_muted(&key, false);
                }
            }
            Command::DismissItem { group, item } => {
                let target = self
                    .center_view
                    .groups
                    .get(group)
                    .and_then(|group| group.items.get(item))
                    .map(|item| (item.seq, item.notification_id));
                if let Some((seq, id)) = target {
                    // Dismissing the row also closes its live toast (a critical or timeout-0 toast
                    // would otherwise stay up, unreachable from the centre, and keep counting
                    // against the sender's admission cap). `Ok(false)`: no live toast, row only.
                    let closed = match self.provider.dismiss(id) {
                        Ok(closed) => closed,
                        Err(error) => {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: dismiss notification {id} from the centre failed: {}",
                                error.message
                            );
                            false
                        }
                    };
                    self.provider.remove_history_entry(seq);
                    if closed {
                        if let Err(error) = self.tick(runtime, None) {
                            flamewm_api::diag_eprintln!(
                                "flamewm-shell: notification update failed: {error}"
                            );
                        }
                    }
                }
            }
            Command::InvokeItemAction {
                group,
                item,
                action,
            } => {
                let target = self
                    .center_view
                    .groups
                    .get(group)
                    .and_then(|group| group.items.get(item))
                    .and_then(|item| {
                        let state =
                            notification_center::action_state(item, &self.center_active_controls);
                        notification_center::visible_action(item, state, action)
                            .map(|action| (item.seq, item.notification_id, action.key.clone()))
                    });
                if let Some((seq, id, key)) = target {
                    self.invoke_center_item(seq, id, &key, runtime);
                }
            }
            Command::InvokeItemDefault { group, item } => {
                let target = self
                    .center_view
                    .groups
                    .get(group)
                    .and_then(|group| group.items.get(item))
                    .filter(|item| {
                        notification_center::action_state(item, &self.center_active_controls)
                            .default_enabled()
                    })
                    .map(|item| (item.seq, item.notification_id));
                if let Some((seq, id)) = target {
                    self.invoke_center_item(seq, id, notifications::DEFAULT_ACTION_KEY, runtime);
                }
            }
        }
        self.center_revision = None;
        // A command (dismiss, mute, clear) changes the active set: project against it.
        let active = self.provider.active();
        if let Err(error) = self.refresh_center(runtime, Some(&active)) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: notification center update failed: {error}"
            );
        }
    }

    /// Invokes a centre row's action. The invoke emits `ActionInvoked` and closes the toast; the row
    /// closes too.
    fn invoke_center_item(&mut self, seq: u64, id: u32, key: &str, runtime: &mut SurfaceRuntime) {
        match self.provider.invoke_action(id, key) {
            Ok(true) => {
                self.provider.remove_history_entry(seq);
                if let Err(error) = self.tick(runtime, None) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: notification update failed: {error}"
                    );
                }
            }
            Ok(false) => {
                flamewm_api::diag_eprintln!("flamewm-shell: notification {id} is no longer active");
                self.refresh_after_failed_center_action(runtime);
            }
            Err(error) => {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification action failed: {}",
                    error.message
                );
                self.refresh_after_failed_center_action(runtime);
            }
        }
    }

    fn refresh_after_failed_center_action(&mut self, runtime: &mut SurfaceRuntime) {
        self.center_revision = None;
        let active = self.provider.active();
        if let Err(error) = self.refresh_center(runtime, Some(&active)) {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: notification center update failed: {error}"
            );
        }
    }

    /// Keyboard on the open centre: Up/Down and Tab walk rows, Delete dismisses the focused row,
    /// Ctrl+Shift+Delete clears all, and Enter invokes its default action.
    /// Returns whether the key was used.
    fn center_key(&mut self, payload: &str, runtime: &mut SurfaceRuntime) -> bool {
        let Some(action) =
            notification_center::key_action(payload, self.center_focus, &self.center_view)
        else {
            return false;
        };
        match action {
            notification_center::KeyAction::ClearAll => {
                self.apply_center_command(notification_center::Command::Clear, runtime);
            }
            notification_center::KeyAction::Focus(index) => {
                self.center_focus = Some(index);
                // A focus move changes only the ring: reuse the projected row model.
                if let Err(error) = self.focus_center(runtime) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: notification center update failed: {error}"
                    );
                }
            }
            notification_center::KeyAction::Dismiss { group, item } => {
                self.center_focus = None;
                let command = notification_center::Command::DismissItem { group, item };
                self.apply_center_command(command, runtime);
            }
            notification_center::KeyAction::UnmuteApp(index) => {
                self.center_focus = None;
                self.apply_center_command(notification_center::Command::UnmuteApp(index), runtime);
            }
            notification_center::KeyAction::InvokeDefault { group, item } => {
                let available = self
                    .center_view
                    .groups
                    .get(group)
                    .and_then(|group| group.items.get(item))
                    .is_some_and(|item| {
                        notification_center::action_state(item, &self.center_active_controls)
                            .default_enabled()
                    });
                if !available {
                    return false;
                }
                self.center_focus = None;
                let command = notification_center::Command::InvokeItemDefault { group, item };
                self.apply_center_command(command, runtime);
            }
        }
        true
    }

    /// Repaints only the focus ring after a focus move. The row model is unchanged, so it is
    /// reused from the last projection instead of rebuilding and re-clipping every row.
    fn focus_center(&self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        let Some(center) = self.center else {
            return Ok(());
        };
        let nodes = notification_center::focus_nodes(&self.center_view, self.center_focus);
        runtime
            .with_document(center, |document| {
                for node in &nodes {
                    if let notification_center::Node::Visible { id, shown } = node {
                        document.visible(id, *shown)?;
                    }
                }
                Ok(())
            })
            .map_err(|error| format!("project notification center focus: {error:?}"))
    }

    /// Re-projects the center only when it is open and something changed since the last
    /// projection. `active` is the freshly fetched active toast set when the provider queued an
    /// update; `None` reuses the ids of the last projection, so a history-only change (mute, DND,
    /// clear) reprojects without cloning every active view again.
    fn refresh_center(
        &mut self,
        runtime: &mut SurfaceRuntime,
        active: Option<&[notifications::NotificationView]>,
    ) -> Result<(), String> {
        if !self.center_open {
            return Ok(());
        }
        let Some(center) = self.center else {
            return Ok(());
        };
        let revision = self.provider.history().revision();
        // Compare the live set without materializing it first: an unchanged open centre
        // reprojects on every wake, and cloning its ids and action keys there allocated
        // needlessly.
        if self.center_revision == Some(revision) {
            let Some(views) = active else {
                return Ok(());
            };
            if views.len() == self.center_active.len()
                && views.len() == self.center_active_controls.len()
                && views
                    .iter()
                    .zip(&self.center_active)
                    .all(|(view, id)| view.id == *id)
                && views.iter().zip(&self.center_active_controls).all(
                    |(view, (id, actions, default_action))| {
                        view.id == *id
                            && view.default_action == *default_action
                            && view.actions.len() == actions.len()
                            && view
                                .actions
                                .iter()
                                .zip(actions)
                                .all(|(action, key)| action.key == *key)
                    },
                )
            {
                return Ok(());
            }
            // The history model did not change, only which actions the active set answers.
            // Patch the affected action rows from the cached view instead of rebuilding it.
            let controls: Vec<notification_center::ActiveControls> = views
                .iter()
                .map(|view| {
                    (
                        view.id,
                        view.actions
                            .iter()
                            .map(|action| action.key.clone())
                            .collect(),
                        view.default_action,
                    )
                })
                .collect();
            let nodes = notification_center::action_nodes(
                &self.center_view,
                &self.center_active_controls,
                &controls,
            );
            Self::write_center_nodes(runtime, center, &nodes)?;
            self.center_active = views.iter().map(|view| view.id).collect();
            self.center_active_controls = controls;
            return Ok(());
        }
        let fresh_ids: Option<Vec<u32>> =
            active.map(|views| views.iter().map(|view| view.id).collect());
        let fresh_controls: Option<Vec<notification_center::ActiveControls>> =
            active.map(|views| {
                views
                    .iter()
                    .map(|view| {
                        (
                            view.id,
                            view.actions
                                .iter()
                                .map(|action| action.key.clone())
                                .collect(),
                            view.default_action,
                        )
                    })
                    .collect()
            });
        // Reuse the stored controls when no fresh set was given: no clone per projection.
        let controls: &[notification_center::ActiveControls] = fresh_controls
            .as_deref()
            .unwrap_or(&self.center_active_controls);
        let view = notification_center::view(self.provider.history());
        let focus =
            notification_center::reconcile_focus(&self.center_view, &view, self.center_focus);
        let nodes = notification_center::nodes_with_actions(&view, focus, controls);
        Self::write_center_nodes(runtime, center, &nodes)?;
        self.center_focus = focus;
        self.center_view = view;
        self.center_revision = Some(revision);
        if let Some(ids) = fresh_ids {
            self.center_active = ids;
        }
        if let Some(controls) = fresh_controls {
            self.center_active_controls = controls;
        }
        Ok(())
    }

    /// Writes centre nodes to the open surface. Text uses the borrowed form, so an unchanged
    /// value allocates nothing and marks no damage.
    fn write_center_nodes(
        runtime: &mut SurfaceRuntime,
        center: SurfaceHandle,
        nodes: &[notification_center::Node],
    ) -> Result<(), String> {
        use std::fmt::Write as _;
        // Reused across meter rows so the fill id and aria value allocate nothing per row.
        let mut fill_id = String::new();
        let mut number = String::new();
        runtime
            .with_document(center, |document| {
                for node in nodes {
                    match node {
                        notification_center::Node::Text { id, value } => {
                            document.text_ref(id, value)?;
                        }
                        notification_center::Node::Visible { id, shown } => {
                            document.visible(id, *shown)?;
                        }
                        notification_center::Node::Meter { id, value } => {
                            document.visible(id, value.is_some())?;
                            if let Some(value) = value {
                                let width = notification_center::CENTER_METER_WIDTH
                                    * f32::from(*value)
                                    / 100.0;
                                fill_id.clear();
                                fill_id.push_str(id);
                                fill_id.push_str("-fill");
                                document.size(&fill_id, width, 4.0)?;
                                number.clear();
                                let _ = write!(number, "{value}");
                                document.attribute(id, "aria-valuenow", &number)?;
                            }
                        }
                    }
                }
                Ok(())
            })
            .map_err(|error| format!("project notification center: {error:?}"))
    }

    /// Shows the toast icon of the notification in stack `slot`: `image-data` pixels are already
    /// downscaled; a named icon is requested from the loader and shown when it arrives.
    fn project_icon(
        &mut self,
        runtime: &mut SurfaceRuntime,
        slot: usize,
        notification: Option<&notifications::NotificationView>,
    ) -> Result<(), String> {
        self.icon_wait[slot] = None;
        let Some(notification) = notification else {
            return self.set_icon(runtime, slot, None);
        };
        if let Some(image) = &notification.image {
            let icon = RuntimeImage {
                source: format!("notification-icon-{}", notification.id),
                width: image.width,
                height: image.height,
                // `RuntimeImage` owns a `Vec`, so the shared pixels are copied once here.
                pixels: image.rgba.to_vec(),
            };
            return self.set_icon(runtime, slot, Some(icon));
        }
        let Some(name) = notification.icon_name.as_deref() else {
            return self.set_icon(runtime, slot, None);
        };
        let now = Instant::now();
        if self.icons.is_none() && icon_spawn_due(self.icon_spawn_retry_at, now) {
            // A late loader has no registered fd, so keep the bounded poll for this instance
            // instead of waiting on a wake that will never come. A failed spawn is retried only
            // once per backoff window, not once per notification.
            self.icons = IconLoader::spawn(self.icon_root.clone(), String::new());
            self.icon_event_wake = false;
            self.icon_spawn_retry_at = self
                .icons
                .is_none()
                .then(|| now + ICON_SPAWN_RETRY_INTERVAL);
        }
        let Some(loader) = self.icons.as_mut() else {
            return self.set_icon(runtime, slot, None);
        };
        loader.request(
            IconTarget::TaskSlot(slot as u8),
            name,
            notifications::NOTIFICATION_ICON_EDGE,
            notifications::NOTIFICATION_ICON_EDGE,
        );
        self.icon_wait[slot] = Some(Instant::now());
        self.set_icon(runtime, slot, None)
    }

    /// Applies finished named icons to the stack slots that asked for them. With a registered
    /// wake fd, an icon's arrival schedules the tick that collects it; unregistered loaders keep
    /// the bounded short poll.
    fn poll_icon(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        if self.icon_wait.iter().all(Option::is_none) {
            return Ok(());
        }
        // A slot whose toast is gone, or no longer wants an icon, drops its wait: the outstanding
        // request belongs to a toast nobody can see. Stop the icon wake instead of polling until
        // the wait limit expires with nothing to update.
        for slot in 0..TOAST_STACK_LIMIT {
            let wanted = self
                .visible
                .get(slot)
                .and_then(|notification| notification.icon_name.as_deref());
            if wanted.is_none() {
                self.icon_wait[slot] = None;
            }
        }
        let Some(loader) = self.icons.as_mut() else {
            self.icon_wait = [None; TOAST_STACK_LIMIT];
            return Ok(());
        };
        let mut arrived = Vec::new();
        for result in loader.drain_ready() {
            let IconTarget::TaskSlot(target) = result.target else {
                continue;
            };
            let slot = usize::from(target);
            let wanted = self
                .visible
                .get(slot)
                .and_then(|notification| notification.icon_name.as_deref());
            let matches = slot < TOAST_STACK_LIMIT
                && wanted == Some(result.name.as_str())
                && result.width == notifications::NOTIFICATION_ICON_EDGE
                && result.height == notifications::NOTIFICATION_ICON_EDGE;
            if matches {
                arrived.push((slot, result.raster));
            }
        }
        for (slot, raster) in arrived {
            self.icon_wait[slot] = None;
            let icon = raster.map(RuntimeImage::from);
            // One failed slot must not leave the other arrivals' icons unapplied.
            if let Err(error) = self.set_icon(runtime, slot, icon) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: notification icon failed (nonfatal): {error}"
                );
            }
        }
        // The loader never answered (dropped or mismatched request): stop that slot's icon poll
        // and keep the fallback glyph instead of waking for as long as the toast is visible.
        // A request still inside its window is either woken by the icon worker's fd
        // (`icon_event_wake`) or polled on the schedule `next_wake` arms.
        let now = Instant::now();
        #[allow(clippy::needless_range_loop)] // the slot also indexes sibling arrays
        for slot in 0..TOAST_STACK_LIMIT {
            if let Some(requested_at) = self.icon_wait[slot] {
                if icon_wait_expired(requested_at, now) {
                    self.icon_wait[slot] = None;
                }
            }
        }
        Ok(())
    }

    fn set_icon(
        &mut self,
        runtime: &mut SurfaceRuntime,
        slot: usize,
        icon: Option<RuntimeImage>,
    ) -> Result<(), String> {
        let Some(&toast) = self.toasts.get(slot) else {
            return Ok(());
        };
        runtime
            .with_document(toast, |document| match icon {
                Some(icon) => {
                    document.image_rgba8("notification-icon", icon)?;
                    document.visible("notification-icon", true)
                }
                None => document.visible("notification-icon", false),
            })
            .map_err(|error| format!("project notification icon: {error:?}"))
    }

    pub(super) fn tick(
        &mut self,
        runtime: &mut SurfaceRuntime,
        wake: Option<&flamewm_reactor::WakeDeadline>,
    ) -> Result<(), String> {
        if self.game_active || self.locked {
            // Game mode and the lock: no expiry, icon poll, periodic projection or deadline wake.
            // The provider keeps its queued updates; the exit flush applies them all at once. The
            // one pass allowed here is the critical-only pass that game mode runs on entry, or
            // after a failure. The slot is private, so it is cleared rather than left armed.
            self.game_deferred = true;
            let pass_due =
                self.game_active && !self.locked && (self.active_dirty || self.surfaces_stale);
            let result = if pass_due {
                self.sync_toasts(runtime, true)
            } else {
                Ok(())
            };
            if let Some(wake) = wake {
                // A failed pass retries on its own clock; a clean one leaves no wake armed.
                wake.set(
                    result
                        .is_err()
                        .then(|| Instant::now() + SURFACE_RETRY_INTERVAL),
                );
            }
            return result;
        }
        // Publish one exact deadline after every path below, including a failed step: the slot
        // belongs to this host, so replacing it cannot clobber another owner, and clearing it
        // when nothing is pending is what keeps an idle shell from waking.
        let result = self.tick_toasts(runtime);
        if let Some(wake) = wake {
            wake.set(self.next_wake(Instant::now()));
        }
        result
    }

    /// Earliest instant this host must run again: the next toast expiry, the bounded icon poll, or
    /// the retry of a failed toast pass. An already-due instant is pushed one retry floor out, so a
    /// provider that cannot expire (or a loader that never answers) costs a bounded retry instead
    /// of a zero-timeout spin. `None` means no wake is armed at all.
    fn next_wake(&self, now: Instant) -> Option<Instant> {
        let toast = self.provider.next_deadline().map(|at| {
            if at > now {
                at
            } else {
                now + TOAST_RETRY_FLOOR
            }
        });
        let mut icon: Option<Instant> = None;
        if !self.icon_event_wake {
            for requested_at in self.icon_wait.iter().flatten().copied() {
                if !icon_wait_expired(requested_at, now) {
                    let at = icon_poll_deadline(requested_at, now);
                    icon = Some(icon.map_or(at, |best| best.min(at)));
                }
            }
        }
        let retry = self.surfaces_stale.then(|| now + SURFACE_RETRY_INTERVAL);
        [toast, icon, retry].into_iter().flatten().min()
    }

    fn tick_toasts(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        // `expire` only removes entries past their own deadline, so skipping it until the
        // earliest deadline is due is behavior-preserving.
        let now = std::time::Instant::now();
        let expiry_error = if self.provider.next_deadline().is_some_and(|at| at <= now) {
            self.provider.expire(now).err().map(|error| error.message)
        } else {
            None
        };
        // The provider queues one typed update per view change (upsert, close, reset), so an
        // empty drain means the toasts and their history are unchanged. A passive turn then
        // never clones the active views, whose icon pixels would be copied on every wake.
        if !self.provider.drain_ui_updates().is_empty() {
            self.active_dirty = true;
        }
        self.sync_toasts(runtime, false)?;
        expiry_error.map_or(Ok(()), Err)
    }

    /// Runs one surface pass. A failure leaves the surfaces in an unknown state, so it marks the
    /// stack stale and dirty: the next pass reprojects everything, and `next_wake` arms it.
    fn sync_toasts(
        &mut self,
        runtime: &mut SurfaceRuntime,
        suppressed: bool,
    ) -> Result<(), String> {
        let result = self.sync_toast_surfaces(runtime, suppressed);
        if result.is_err() {
            self.surfaces_stale = true;
            self.active_dirty = true;
        }
        result
    }

    /// Projects the provider state onto the toast stack and the open centre. `suppressed` is the
    /// game-mode pass: critical toasts only, and no icon poll. Its centre refresh runs only while
    /// the centre is already open.
    fn sync_toast_surfaces(
        &mut self,
        runtime: &mut SurfaceRuntime,
        suppressed: bool,
    ) -> Result<(), String> {
        if !suppressed {
            self.poll_icon(runtime)?;
        }
        let stale = std::mem::take(&mut self.surfaces_stale);
        if !self.active_dirty && !stale {
            if suppressed {
                return Ok(());
            }
            // History-only changes (dismiss, mute, DND, clear) still reproject the centre.
            return self.refresh_center(runtime, None);
        }
        self.active_dirty = false;
        // `active()` yields the BTreeMap values in ascending server-assigned id order, so the last
        // entry is the newest toast. A replacement or a coalesced repeat keeps its id and place by
        // design. The centre lists history newest-first, so the stack and the centre agree.
        // An open centre hides the toasts, as Windows does with the action centre: the
        // notification stays in the centre list and the toasts return when the centre closes.
        // Otherwise the stack takes the best views by rank and the rest count as "+N".
        let active = self.provider.active();
        let newest_id = active.iter().map(|view| view.id).max();
        let (mut next, total) = if self.center_open {
            // The centre lists every active toast, so it never sees the game-mode filter.
            self.refresh_center(runtime, Some(&active))?;
            (Vec::new(), 0)
        } else {
            let shown = if suppressed {
                game_mode_views(active)
            } else {
                active
            };
            let total = shown.len();
            (stack_order(shown), total)
        };
        // The stack keeps only the toasts its work area fits, nearest the panel edge first.
        let rects = self.placement.toast_stack(&stack_heights(&next));
        next.truncate(rects.len());
        if next.is_empty() {
            // A hidden toast reports no pointer leave, so the pause ends with the toasts.
            self.set_toast_hover(None);
        }
        if let Some(hover) = self.toast_hover {
            // A pointer on a slot the stack no longer shows gets no leave: release the pause.
            if self.toast_slot(hover).is_none_or(|slot| slot >= next.len()) {
                self.set_toast_hover(None);
            }
        }
        if !stale && self.visible == next && self.toast_total == total {
            return Ok(());
        }
        // "+N" is `total - shown`: it moves when the total changes or the shown count does. A stale
        // pass counts every shown slot as changed, since the surfaces may not show `visible`.
        let label_changed = stale || self.toast_total != total || self.visible.len() != next.len();
        let previous = std::mem::replace(&mut self.visible, next);
        self.toast_total = total;
        // A normal pass hides the slots it gave up. A stale pass hides every slot past the stack.
        let hide_end = if stale {
            TOAST_STACK_LIMIT
        } else {
            previous.len()
        };
        let previous = if stale { Vec::new() } else { previous };
        // Slots the stack no longer uses are hidden.
        for slot in self.visible.len()..hide_end {
            runtime
                .hide(self.toasts[slot])
                .map_err(|error| format!("hide notification: {error:?}"))?;
            self.icon_wait[slot] = None;
        }
        // Project what changed in each shown slot. The views are cloned out of `visible` so that
        // the icon path can borrow the host mutably.
        let clock = self
            .provider
            .newest_active_received_ms()
            .and_then(clock_text);
        let shown = self.visible.len();
        let overflow = total.saturating_sub(shown);
        for slot in 0..shown {
            let Some(notification) = self.visible.get(slot).cloned() else {
                continue;
            };
            let changed = previous.get(slot) != Some(&notification);
            if changed {
                self.project_icon(runtime, slot, Some(&notification))?;
            }
            if changed || label_changed {
                // "App · 18:34 · +2": the newest toast shows its local receive time; the last
                // toast of the stack shows how many active toasts the stack leaves out.
                let stamp = if Some(notification.id) == newest_id {
                    clock.as_deref()
                } else {
                    None
                };
                let more = if slot + 1 == shown && overflow > 0 {
                    format!(" · +{overflow}")
                } else {
                    String::new()
                };
                let app_name = display_text(&notification.app_name, 80);
                let app_line = match stamp {
                    Some(stamp) => format!("{app_name} · {stamp}{more}"),
                    None => format!("{app_name}{more}"),
                };
                project_toast_text(runtime, self.toasts[slot], &notification, &app_line)?;
            }
        }
        // Each shown toast takes its stacked rect and comes up; `rects` has one entry per toast.
        for (slot, rect) in rects.iter().enumerate() {
            let toast = self.toasts[slot];
            runtime
                .move_resize(toast, rect.x, rect.y, rect.width as u32, rect.height as u32)
                .map_err(|error| format!("resize notification: {error:?}"))?;
            runtime
                .show(toast)
                .map_err(|error| format!("show notification: {error:?}"))?;
        }
        Ok(())
    }
}

/// Local `HH:MM` for a receive time in Unix milliseconds; `None` when it is out of range.
fn clock_text(received_at_ms: u64) -> Option<String> {
    let time = chrono::DateTime::from_timestamp_millis(i64::try_from(received_at_ms).ok()?)?;
    Some(
        time.with_timezone(&chrono::Local)
            .format("%H:%M")
            .to_string(),
    )
}

pub(super) fn display_text(value: &str, max_chars: usize) -> Cow<'_, str> {
    // Borrow unchanged text; only an actually clipped label needs a new string.
    match value.char_indices().nth(max_chars) {
        None => Cow::Borrowed(value),
        Some((end, _)) => Cow::Owned(format!("{}…", &value[..end])),
    }
}

#[cfg(test)]
mod bus_retry_tests {
    use super::*;

    #[test]
    fn delay_doubles_until_the_cap_and_never_overflows() {
        assert_eq!(bus_retry_delay(0), Duration::from_secs(30));
        assert_eq!(bus_retry_delay(1), Duration::from_secs(60));
        assert_eq!(bus_retry_delay(2), Duration::from_secs(120));
        assert_eq!(bus_retry_delay(3), Duration::from_secs(240));
        assert_eq!(bus_retry_delay(4), Duration::from_secs(300));
        assert_eq!(bus_retry_delay(5), Duration::from_secs(300));
        assert_eq!(bus_retry_delay(u32::MAX), Duration::from_secs(300));
    }
}

#[cfg(test)]
mod toast_stack_tests {
    use super::*;

    #[test]
    fn critical_toasts_lead_then_the_newest_first() {
        let mut keys = vec![(1_u32, false), (3, true), (2, false), (4, true)];
        keys.sort_by_key(|&(id, critical)| stack_rank(id, critical));
        assert_eq!(keys, vec![(4, true), (3, true), (2, false), (1, false)]);
    }

    fn view(
        id: u32,
        urgency: notifications::NotificationUrgency,
    ) -> notifications::NotificationView {
        notifications::NotificationView {
            id,
            app_name: String::new(),
            app_key: None,
            summary: String::new(),
            body: String::new(),
            urgency,
            progress: None,
            actions: Vec::new(),
            default_action: false,
            image: None,
            icon_name: None,
        }
    }

    #[test]
    fn game_mode_keeps_only_critical_toasts_in_stack_order() {
        use notifications::NotificationUrgency as Urgency;
        let views = vec![
            view(1, Urgency::Normal),
            view(2, Urgency::Critical),
            view(3, Urgency::Low),
            view(4, Urgency::Critical),
            view(5, Urgency::Normal),
        ];
        let kept: Vec<u32> = stack_order(game_mode_views(views))
            .iter()
            .map(|view| view.id)
            .collect();
        assert_eq!(kept, vec![4, 2]);
        assert_eq!(game_mode_views(vec![view(6, Urgency::Low)]).len(), 0);
    }
}

#[cfg(test)]
mod game_mode_tests {
    use super::game_exit_flush_due;

    #[test]
    fn only_a_real_exit_with_deferred_work_flushes_once() {
        // Exit after suppressed turns flushes exactly once (the caller clears `deferred`).
        assert!(game_exit_flush_due(true, false, true));
        // Nothing was skipped while active: no flush.
        assert!(!game_exit_flush_due(true, false, false));
        // Entering or staying active never flushes.
        assert!(!game_exit_flush_due(false, true, true));
        assert!(!game_exit_flush_due(true, true, true));
        // Staying inactive never flushes.
        assert!(!game_exit_flush_due(false, false, true));
    }
}

#[cfg(test)]
mod icon_wait_tests {
    use super::*;

    #[test]
    fn icon_wait_expires_only_after_the_limit() {
        let start = Instant::now();
        assert!(!icon_wait_expired(start, start));
        assert!(!icon_wait_expired(
            start,
            start + Duration::from_millis(1999)
        ));
        assert!(icon_wait_expired(start, start + Duration::from_secs(2)));
        // A clock that appears to go backwards never counts as expired.
        assert!(!icon_wait_expired(start + Duration::from_secs(5), start));
    }

    #[test]
    fn icon_poll_steps_are_fine_then_coarse_and_end_at_the_limit() {
        let start = Instant::now();
        // Quick answers keep the 25 ms step: the first check lands inside the fast window.
        assert_eq!(icon_poll_deadline(start, start), start + ICON_FAST_POLL);
        // Past the fast window the step widens to 100 ms, then 250 ms after the middle window.
        let later = start + Duration::from_millis(200);
        assert_eq!(icon_poll_deadline(start, later), later + ICON_MID_POLL);
        let late = start + Duration::from_millis(600);
        assert_eq!(icon_poll_deadline(start, late), late + ICON_SLOW_POLL);
        // Simulated wait: wakes stay bounded and the last one is the expiry limit.
        let mut now = start;
        let mut wakes = 0;
        while !icon_wait_expired(start, now) {
            let next = icon_poll_deadline(start, now);
            assert!(next > now, "every wake must be strictly in the future");
            assert!(next <= start + ICON_WAIT_LIMIT);
            now = next;
            wakes += 1;
            assert!(wakes < 100, "poll schedule must stay bounded");
        }
        assert_eq!(now, start + ICON_WAIT_LIMIT);
        assert!(wakes <= 50, "fast then coarse steps; got {wakes} wakes");
        // A coarse step that would overshoot the limit lands exactly on it, never past it.
        let near = start + Duration::from_millis(1990);
        assert_eq!(icon_poll_deadline(start, near), start + ICON_WAIT_LIMIT);
    }

    #[test]
    fn failed_icon_spawn_is_retried_once_per_backoff_window() {
        let start = Instant::now();
        // No failure recorded yet: the first named icon may spawn the loader.
        assert!(icon_spawn_due(None, start));
        // A failure at `start` arms the window. 100 toasts inside it must not retry the spawn.
        let retry_at = start + ICON_SPAWN_RETRY_INTERVAL;
        let attempts = (0..100_u64)
            .filter(|i| icon_spawn_due(Some(retry_at), start + Duration::from_millis(*i * 9)))
            .count();
        assert_eq!(attempts, 0);
        // The window ends exactly at the interval, and a backwards clock never counts as due.
        assert!(!icon_spawn_due(
            Some(retry_at),
            retry_at.checked_sub(Duration::from_millis(1)).unwrap()
        ));
        assert!(icon_spawn_due(Some(retry_at), retry_at));
        assert!(!icon_spawn_due(
            Some(retry_at),
            start.checked_sub(Duration::from_secs(1)).unwrap()
        ));
    }
}

#[cfg(test)]
mod notification_startup_tests {
    use super::*;

    #[test]
    fn queued_name_request_keeps_the_host_and_each_failure_degrades_with_one_notice() {
        // A queued request keeps the host whatever the daemon answers later: a taken name is retried
        // when its owner leaves, via the registered NameOwnerChanged watch.
        assert_eq!(
            notification_degrade_cause(&NotificationStartup::Requested),
            None
        );

        // Each failure degrades with exactly one notice and never an abort path.
        let failures = [
            (
                NotificationStartup::NameRequestFailed("request failed".to_owned()),
                "notification D-Bus name request failed: request failed",
            ),
            (
                NotificationStartup::SessionBusUnavailable("no session bus".to_owned()),
                "notification D-Bus session bus unavailable: no session bus",
            ),
        ];
        for (startup, cause) in failures {
            assert_eq!(notification_degrade_cause(&startup).as_deref(), Some(cause));
        }
    }
}
