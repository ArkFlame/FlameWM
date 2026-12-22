//! Builds authoritative X11 resource snapshots from borrowed cached views.

use flamewm_api::resource_mailbox::Mailbox;
use flamewm_api::resource_policy::{
    App, Fact, MAX_SNAPSHOT_ITEMS, MemberSafety, Output, OutputId, Rect, SessionId, UnitId, Window,
    WindowKind, WindowResourceSnapshot,
};

/// Maximum number of `XRes` client-PID entries whose identity may be trusted in one snapshot.
pub const XRES_CACHE_CAP: usize = 256;

/// Borrowed output facts from the cached display state.
#[derive(Clone, Copy, Debug)]
pub struct OutputView<'a> {
    /// Stable output identity.
    pub id: &'a str,
    /// Power state; `Fact::Unknown` until a trusted per-connector source exists.
    pub powered: Fact,
    /// Root-coordinate output bounds, or `None` when unknown.
    pub bounds: Option<Rect>,
}

/// Borrowed window facts from the cached client state.
#[derive(Clone, Copy, Debug)]
pub struct WindowView {
    /// Whether the frame is mapped, or `Fact::Unknown`.
    pub mapped: Fact,
    /// Actual visibility; `Fact::Unknown` unless independently validated.
    pub visible: Fact,
    /// Whether the window holds accepted focus.
    pub focused: Fact,
    /// Whether `_NET_WM_STATE_FULLSCREEN` is set.
    pub fullscreen: Fact,
    /// Whether the window is maximized; never fullscreen coverage.
    pub maximized: Fact,
    /// Whether the window is borderless and detached; never fullscreen coverage.
    pub borderless_detached: Fact,
    /// Root-coordinate rectangle of the managed frame including decorations, or `None`.
    pub bounds: Option<Rect>,
}

/// A local-owner PID entry from the bounded `XRes` cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XresPid {
    /// Client PID reported by `XRes`; zero is never trusted.
    pub pid: u32,
    /// Kernel start time of the owning process at validation; zero when not validated.
    pub start_time: u64,
    /// Whether the cache entry is validated as the same local X server and owner.
    pub local_owner_validated: bool,
}

/// Borrowed app facts; `unit` is the verified resource unit for the app membership.
#[derive(Clone, Copy, Debug)]
pub struct AppView<'a> {
    /// Verified resource unit, or `None` when identity is unproven.
    pub unit: Option<&'a UnitId>,
    /// Safety of the represented membership.
    pub safety: MemberSafety,
    /// Whether the unit is excluded from control.
    pub excluded: bool,
    /// Whether the user listed the app in game-mode exclusions.
    pub game_mode_excluded: bool,
    /// Whether fullscreen boost is disabled for this app.
    pub fullscreen_opt_out: bool,
    /// `XRes` PID entry for the app's client window, when cached.
    pub pid: Option<XresPid>,
    /// Complete window inventory for this app.
    pub windows: &'a [WindowView],
}

/// Borrowed authoritative inputs for one snapshot.
#[derive(Clone, Copy, Debug)]
pub struct ResourceViews<'a> {
    /// Whether resource control is enabled.
    pub enabled: bool,
    /// Whether the session seat is active.
    pub seat_active: Fact,
    /// Whether the session is locked.
    pub locked: Fact,
    /// Complete output inventory, or `None` when unknown.
    pub outputs: Option<&'a [OutputView<'a>]>,
    /// Complete app inventory.
    pub apps: &'a [AppView<'a>],
}

/// Reasons a snapshot cannot be produced; the caller must invalidate the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    /// The inputs exceed the policy bounds.
    TooLarge,
    /// The generation counter would overflow.
    GenerationExhausted,
}

/// Owned snapshot content; generation is excluded so unchanged content is detected.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Content {
    enabled: bool,
    seat_active: Fact,
    locked: Fact,
    outputs: Option<Vec<OutputKey>>,
    apps: Vec<AppKey>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OutputKey {
    id: OutputId,
    powered: Fact,
    bounds: Option<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowKey {
    mapped: Fact,
    visible: Fact,
    focused: Fact,
    kind: WindowKind,
    bounds: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AppKey {
    unit: Option<UnitId>,
    safety: MemberSafety,
    excluded: bool,
    game_mode_excluded: bool,
    fullscreen_opt_out: bool,
    /// Raw `XRes` entry, so a PID or validation change re-emits even when the unit is unchanged.
    pid: Option<XresPid>,
    windows: Vec<WindowKey>,
}

/// Emits a generation-stamped snapshot only when authoritative content changes.
pub struct ResourceSnapshotBuilder {
    session: SessionId,
    generation: u64,
    last: Option<Content>,
}

impl ResourceSnapshotBuilder {
    /// Creates a builder for one session epoch; the first emit is always changed.
    #[must_use]
    pub fn new(session: SessionId) -> Self {
        Self {
            session,
            generation: 0,
            last: None,
        }
    }

    /// Posts the next snapshot to the mailbox when content changed; returns whether it posted.
    pub fn emit<U>(
        &mut self,
        views: &ResourceViews<'_>,
        mailbox: &Mailbox<WindowResourceSnapshot, U>,
    ) -> Result<bool, SnapshotError> {
        let Some(snapshot) = self.next_snapshot(views)? else {
            return Ok(false);
        };
        mailbox.post_latest(snapshot);
        Ok(true)
    }

    fn next_snapshot(
        &mut self,
        views: &ResourceViews<'_>,
    ) -> Result<Option<WindowResourceSnapshot>, SnapshotError> {
        let content = collect_content(views)?;
        if self.last.as_ref() == Some(&content) {
            return Ok(None);
        }
        let generation = self
            .generation
            .checked_add(1)
            .ok_or(SnapshotError::GenerationExhausted)?;
        let snapshot = content.to_snapshot(&self.session, generation);
        self.generation = generation;
        self.last = Some(content);
        Ok(Some(snapshot))
    }
}

fn collect_content(views: &ResourceViews<'_>) -> Result<Content, SnapshotError> {
    let output_count = views.outputs.map_or(0, <[OutputView<'_>]>::len);
    let window_count = views
        .apps
        .iter()
        .fold(0usize, |sum, app| sum.saturating_add(app.windows.len()));
    if output_count > MAX_SNAPSHOT_ITEMS
        || views.apps.len() > MAX_SNAPSHOT_ITEMS
        || window_count > MAX_SNAPSHOT_ITEMS
    {
        return Err(SnapshotError::TooLarge);
    }
    let xres_entries = views.apps.iter().filter(|app| app.pid.is_some()).count();
    let cache_bounded = xres_entries <= XRES_CACHE_CAP;
    Ok(Content {
        enabled: views.enabled,
        seat_active: views.seat_active,
        locked: views.locked,
        outputs: views
            .outputs
            .map(|outputs| outputs.iter().map(output_key).collect()),
        apps: views
            .apps
            .iter()
            .map(|app| app_key(app, cache_bounded))
            .collect(),
    })
}

fn output_key(view: &OutputView<'_>) -> OutputKey {
    OutputKey {
        id: OutputId(view.id.to_owned()),
        powered: view.powered,
        bounds: view.bounds,
    }
}

fn app_key(view: &AppView<'_>, cache_bounded: bool) -> AppKey {
    AppKey {
        unit: trusted_unit(view, cache_bounded),
        safety: view.safety,
        excluded: view.excluded,
        game_mode_excluded: view.game_mode_excluded,
        fullscreen_opt_out: view.fullscreen_opt_out,
        pid: view.pid,
        windows: view.windows.iter().map(window_key).collect(),
    }
}

/// Grants a unit only when the bounded `XRes` entry is a validated local owner with nonzero PID.
fn trusted_unit(view: &AppView<'_>, cache_bounded: bool) -> Option<UnitId> {
    let local_owner = view
        .pid
        .is_some_and(|entry| entry.pid != 0 && entry.local_owner_validated);
    if cache_bounded && local_owner {
        view.unit.cloned()
    } else {
        None
    }
}

fn window_key(view: &WindowView) -> WindowKey {
    WindowKey {
        mapped: view.mapped,
        visible: view.visible,
        focused: view.focused,
        kind: window_kind(view),
        bounds: view.bounds,
    }
}

/// Fullscreen only when set and not maximized or borderless-detached; any unknown fact stays unknown.
fn window_kind(view: &WindowView) -> WindowKind {
    if view.fullscreen == Fact::No
        || view.maximized == Fact::Yes
        || view.borderless_detached == Fact::Yes
    {
        return WindowKind::Other;
    }
    match (view.fullscreen, view.maximized, view.borderless_detached) {
        (Fact::Yes, Fact::No, Fact::No) => WindowKind::Fullscreen,
        _ => WindowKind::Unknown,
    }
}

impl Content {
    fn to_snapshot(&self, session: &SessionId, generation: u64) -> WindowResourceSnapshot {
        WindowResourceSnapshot {
            session: session.clone(),
            generation,
            enabled: self.enabled,
            seat_active: self.seat_active,
            locked: self.locked,
            outputs: self.outputs.as_ref().map(|outputs| {
                outputs
                    .iter()
                    .map(|output| Output {
                        id: output.id.clone(),
                        powered: output.powered,
                        bounds: output.bounds,
                    })
                    .collect()
            }),
            apps: self
                .apps
                .iter()
                .map(|app| App {
                    unit: app.unit.clone(),
                    safety: app.safety,
                    excluded: app.excluded,
                    game_mode_excluded: app.game_mode_excluded,
                    fullscreen_opt_out: app.fullscreen_opt_out,
                    windows: app
                        .windows
                        .iter()
                        .map(|window| Window {
                            mapped: window.mapped,
                            visible: window.visible,
                            focused: window.focused,
                            kind: window.kind,
                            bounds: window.bounds,
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}
