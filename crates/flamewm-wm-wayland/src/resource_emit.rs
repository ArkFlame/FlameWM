//! Feeds the resource scheduler mailbox from authoritative compositor state after each dispatch.
//!
//! Facts without an authoritative source are passed as `Unknown` or `None`, never as a negative
//! fact. A window's app carries a unit only when its Wayland client's launcher scope is proven from
//! the client's peer credentials; every other window sits in an untouchable app without a unit.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use flamewm_api::resource_mailbox::Mailbox;
use flamewm_api::resource_policy::{Fact, Rect, UnitId, WindowKind, WindowResourceSnapshot};
use flamewm_api::resource_status::{StatusCell, StatusPublisher, StatusSlot};
use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_integrations_linux::process_identity::{
    app_excluded, classify_scope, user_listed, window_unit,
};
use flamewm_integrations_linux::resource_conflicts::ResourceConflicts;
use flamewm_integrations_linux::resource_facts::LinuxFactSource;
use flamewm_integrations_linux::resource_runner::{self, RunnerHandle};
use flamewm_platform::settings::{ProductSettings, ResourceSchedulerPrefs, load_settings};
use flamewm_wm_wayland::resource_snapshot::{
    AppView, OutputView, ResourceSnapshotBuilder, SessionView, UnitView, WindowView,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;

use crate::model::{FullscreenPhase, Mode, Rect as ModelRect, WindowId};
use crate::state::State;

/// The mailbox queues eight urgent releases; the ninth post collapses the queue into release-all.
const RELEASE_ALL_POSTS: usize = 9;

/// Wayland clients whose launcher scope is cached at once.
const CLIENT_SCOPE_CAP: usize = 64;

/// Owns the snapshot builder and the mailbox sender for one compositor session.
pub(crate) struct ResourceEmitter {
    builder: ResourceSnapshotBuilder,
    mailbox: Mailbox<WindowResourceSnapshot, ()>,
    session: String,
    runner: RunnerHandle,
    scopes: ClientScopes,
    /// User game-mode exclusions, applied per window on every emit.
    exclusions: Vec<String>,
    /// Last committed settings revision used for exclusions.
    settings_revision: Option<u64>,
    /// Written by the runner, read by the control server through `status_publisher`.
    status: StatusSlot,
    /// Latest session lock fact from `emit`; the control server treats it as the lock source.
    locked: Rc<Cell<bool>>,
}

impl ResourceEmitter {
    /// Returns `None` when adaptive priority is off or the runner cannot start, so no snapshot is
    /// ever built or posted.
    pub(crate) fn start(prefs: &ResourceSchedulerPrefs) -> Option<Self> {
        flamewm_applications::set_app_scopes(prefs.adaptive_priority);
        if !prefs.adaptive_priority {
            return None;
        }
        let mailbox = Mailbox::new();
        let status: StatusSlot = Arc::new(StatusCell::default());
        let runner_prefs = prefs.runner_prefs();
        let runner = match resource_runner::spawn(
            runner_prefs,
            mailbox.receiver(),
            LinuxFactSource::new(ResourceConflicts::default()),
            Arc::clone(&status),
        ) {
            Ok(runner) => runner,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm: resource runner start failed: {error}");
                return None;
            }
        };
        Some(Self {
            builder: ResourceSnapshotBuilder::new(),
            mailbox,
            session: session_epoch(),
            runner,
            scopes: ClientScopes::default(),
            exclusions: prefs.exclusions.0.clone(),
            settings_revision: None,
            status,
            // Unknown lock state counts as locked until the first emit reports it.
            locked: Rc::new(Cell::new(true)),
        })
    }

    /// Status publisher for the control server. Present only while the emitter exists, so the
    /// scheduler being off reports `Status` as unavailable.
    pub(crate) fn status_publisher(&self) -> StatusPublisher {
        let locked = Rc::clone(&self.locked);
        StatusPublisher::new(Arc::clone(&self.status), Rc::new(move || locked.get()))
    }

    /// Applies exclusions only from a strictly newer committed settings snapshot.
    pub(crate) fn update_settings(&mut self, snapshot: &SettingsSnapshot) {
        if self
            .settings_revision
            .is_some_and(|revision| snapshot.revision <= revision)
        {
            return;
        }
        self.settings_revision = Some(snapshot.revision);
        if let Some(SettingValue::Text(value)) = snapshot.values.get("gameModeExclusions") {
            self.exclusions = value
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect();
        }
    }

    /// Builds the snapshot of the current state and posts it as the latest value. A build failure
    /// posts release-all, so no lease can stay on facts that cannot be expressed.
    pub(crate) fn emit(&mut self, state: &State) {
        self.locked.set(state.session_locked);
        let primary = state.output.name();
        let outputs = output_views(state, &primary);
        // A client's group is excluded when any of its windows is, so one protected window
        // makes the whole app untouchable.
        let mut groups: Vec<(Option<ClientId>, bool, bool, Vec<WindowView>)> = Vec::new();
        for (client, excluded, game_mode_excluded, view) in window_views(
            state,
            outputs.as_deref(),
            &mut self.scopes,
            &self.exclusions,
        ) {
            match groups.iter().position(|(key, ..)| *key == client) {
                Some(index) => {
                    let group = &mut groups[index];
                    group.1 |= excluded;
                    group.2 |= game_mode_excluded;
                    group.3.push(view);
                }
                None => groups.push((client, excluded, game_mode_excluded, vec![view])),
            }
        }
        if groups.is_empty() {
            groups.push((None, true, true, Vec::new()));
        }
        let scopes = &self.scopes;
        let apps: Vec<AppView<'_>> = groups
            .iter()
            .map(|(client, excluded, game_mode_excluded, windows)| {
                let unit = client.as_ref().and_then(|id| scopes.get(id));
                AppView {
                    unit: unit.map(unit_view),
                    safety: classify_scope(unit, *excluded),
                    excluded: *excluded,
                    game_mode_excluded: *game_mode_excluded,
                    fullscreen_opt_out: true,
                    windows,
                }
            })
            .collect();
        let session = SessionView {
            id: &self.session,
            enabled: true,
            seat_active: Fact::Unknown,
            locked: if state.session_locked {
                Fact::Yes
            } else {
                Fact::No
            },
        };
        match self.builder.build(session, outputs.as_deref(), &apps) {
            Ok(snapshot) => {
                let _ = self.builder.emit(snapshot, &self.mailbox);
            }
            Err(_) => self.release_all(),
        }
    }

    /// Posts release-all, closes the mailbox, then stops the runner so it processes the release.
    /// Consumes the emitter so nothing posts afterwards.
    pub(crate) fn shutdown(self) {
        self.release_all();
        self.mailbox.close();
        drop(self.runner);
    }

    fn release_all(&self) {
        for _ in 0..RELEASE_ALL_POSTS {
            self.mailbox.post_urgent(());
        }
    }
}

/// Preferences from the settings file, or defaults when none exists. The loader moves a corrupt
/// file aside and reports it once. Greeter mode reads no settings file and keeps the defaults.
pub(crate) fn startup_prefs() -> ResourceSchedulerPrefs {
    let path = crate::control::settings_path();
    let settings = if !crate::greeter::is_active() && path.is_file() {
        let epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        load_settings(&path, epoch_secs).settings
    } else {
        ProductSettings::default()
    };
    settings.resource_scheduler_prefs()
}

/// A per-process session epoch: the pid plus the start instant, so a restart never reuses it.
fn session_epoch() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("wayland-{}-{nanos}", std::process::id())
}

/// Output inventory, or `None` when it cannot be proven complete. An empty layout list means the
/// primary output alone. Power is unknown: the applied state has no proven provenance here.
fn output_views<'a>(state: &'a State, primary: &'a str) -> Option<Vec<OutputView<'a>>> {
    if state.layout_outputs.is_empty() {
        let size = state.output_size;
        let bounds = area(ModelRect {
            x: 0,
            y: 0,
            w: size.w,
            h: size.h,
        });
        return Some(vec![OutputView {
            name: primary,
            powered: Fact::Unknown,
            bounds,
        }]);
    }
    if state.layout_outputs.len() != state.pointer_layout.len() {
        return None;
    }
    Some(
        state
            .layout_outputs
            .iter()
            .zip(&state.pointer_layout)
            .map(|(name, rect)| OutputView {
                name: name.as_str(),
                powered: Fact::Unknown,
                bounds: area(*rect),
            })
            .collect(),
    )
}

/// Window facts, each with its exclusion decision. Mapping and occlusion are unproven, so they stay
/// unknown. The output index is set only when the inventory has exactly one output, which is then
/// the only possible holder.
fn window_views(
    state: &State,
    outputs: Option<&[OutputView<'_>]>,
    scopes: &mut ClientScopes,
    exclusions: &[String],
) -> Vec<(Option<ClientId>, bool, bool, WindowView)> {
    let single_output: Option<usize> = outputs.is_some_and(|list| list.len() == 1).then_some(0);
    let current = state.model.current_workspace();
    let focused = state.focused.as_ref();
    state
        .model
        .managed()
        .iter()
        .map(|window| {
            let client = window_client(state, window.id).map(|client| {
                scopes.ensure(&client, &state.display);
                client.id()
            });
            let app_id = toplevel_app_id(state, window.id);
            let excluded = app_excluded(&app_id, exclusions);
            let game_mode_excluded = user_listed(&app_id, exclusions);
            let view = WindowView {
                mapped: Fact::Unknown,
                workspace_visible: if window.workspace == current && !window.minimized {
                    Fact::Yes
                } else {
                    Fact::No
                },
                occluded: Fact::Unknown,
                focused: focus_fact(state, focused.is_some_and(|id| *id == window.id)),
                fullscreen: fullscreen_kind(window.mode, window.fullscreen_phase),
                bounds: area(window.rect),
                output: single_output,
            };
            (client, excluded, game_mode_excluded, view)
        })
        .collect()
}

/// The Wayland client owning a toplevel. `XWayland` windows belong to the X server process, which
/// is never the game, so they have no client here.
fn window_client(state: &State, id: WindowId) -> Option<Client> {
    if state.x11_window(id).is_some() {
        return None;
    }
    state.toplevel(id)?.wl_surface().client()
}

/// The XDG app id of a toplevel; empty when unset or when the window is not a Wayland toplevel.
fn toplevel_app_id(state: &State, id: WindowId) -> String {
    let Some(top) = state.toplevel(id) else {
        return String::new();
    };
    with_states(top.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .map(|data| {
                let data = data.lock().unwrap_or_else(PoisonError::into_inner);
                data.app_id.clone().unwrap_or_default()
            })
            .unwrap_or_default()
    })
}

/// Borrowed unit view of a cached identity.
fn unit_view(unit: &UnitId) -> UnitView<'_> {
    UnitView {
        manager: &unit.manager,
        unit: &unit.unit,
        cgroup_identity: &unit.cgroup_identity,
        generation: unit.generation,
    }
}

/// Launcher scopes proven per Wayland client. Each client is proven once on first sight, so no
/// `/proc` read happens per event. Bounded: the oldest client is evicted first and, if it returns,
/// is proven again. An unproven client caches `None`, which fails closed.
#[derive(Default)]
struct ClientScopes {
    entries: HashMap<ClientId, Option<UnitId>>,
    order: VecDeque<ClientId>,
}

impl ClientScopes {
    fn ensure(&mut self, client: &Client, display: &DisplayHandle) {
        let id = client.id();
        if self.entries.contains_key(&id) {
            return;
        }
        if self.order.len() >= CLIENT_SCOPE_CAP
            && let Some(evicted) = self.order.pop_front()
        {
            self.entries.remove(&evicted);
        }
        // Scope names are unique per launch and the exact cgroup path pins the instance, so a
        // re-proof after eviction yields the same identity and any journaled lease still matches.
        let unit = client
            .get_credentials(display)
            .ok()
            .and_then(|credentials| window_unit(credentials.pid));
        self.order.push_back(id.clone());
        self.entries.insert(id, unit);
    }

    fn get(&self, id: &ClientId) -> Option<&UnitId> {
        self.entries.get(id)?.as_ref()
    }
}

/// Keyboard focus, unknown while the session lock owns the input.
fn focus_fact(state: &State, is_focused: bool) -> Fact {
    if state.session_locked {
        Fact::Unknown
    } else if is_focused {
        Fact::Yes
    } else {
        Fact::No
    }
}

/// Fullscreen only once the geometry is live; any pending or inconsistent lifecycle is unknown.
fn fullscreen_kind(mode: Mode, phase: FullscreenPhase) -> WindowKind {
    match (mode, phase) {
        (Mode::Fullscreen, FullscreenPhase::Effective) => WindowKind::Fullscreen,
        (Mode::Fullscreen, _) => WindowKind::Unknown,
        (_, FullscreenPhase::Windowed) => WindowKind::Other,
        _ => WindowKind::Unknown,
    }
}

/// A positive logical rectangle, or `None` when a dimension is not positive or does not fit.
fn area(rect: ModelRect) -> Option<Rect> {
    let width = u32::try_from(rect.w).ok().filter(|value| *value > 0)?;
    let height = u32::try_from(rect.h).ok().filter(|value| *value > 0)?;
    Some(Rect {
        x: rect.x,
        y: rect.y,
        width,
        height,
    })
}
