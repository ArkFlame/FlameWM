//! Feeds the resource scheduler mailbox from authoritative compositor state after each dispatch.
//!
//! Facts without an authoritative source are passed as `Unknown` or `None`, never as a negative
//! fact. A window's app carries a unit only when its Wayland client's launcher scope is proven from
//! the client's peer credentials; every other window sits in an untouchable app without a unit.

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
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

use crate::model::{FullscreenPhase, Managed, Mode, Rect as ModelRect, WindowId};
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
    /// Gate words of the inputs behind the last successful build. `None` after a failed build,
    /// so the failure is retried on the next turn.
    gate_last: Option<Vec<u64>>,
    /// Gate words for the current turn; reused, so an unchanged turn allocates nothing.
    gate_scratch: Vec<u64>,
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
                eprintln!("flamewm: resource runner start failed: {error}");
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
            gate_last: None,
            gate_scratch: Vec::new(),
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
        // Every input the build reads goes into the gate. Equal words mean the build would see
        // the same facts, so the turn skips it and the last posted snapshot still stands.
        let global = GlobalFacts {
            session_locked: state.session_locked,
            settings_revision: self.settings_revision,
            primary: &primary,
            output_size: (state.output_size.w, state.output_size.h),
            layout_outputs: &state.layout_outputs,
            pointer_layout: &state.pointer_layout,
            current_workspace: state.model.current_workspace(),
            focused: state.focused,
        };
        self.gate_scratch.clear();
        push_global(&mut self.gate_scratch, &global);
        let managed = state.model.managed();
        self.gate_scratch.push(managed.len() as u64);
        for window in managed {
            push_window(&mut self.gate_scratch, &window_facts(state, window));
        }
        if self.gate_last.as_deref() == Some(self.gate_scratch.as_slice()) {
            return;
        }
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
                // The scratch buffer now holds the words of this build; the old buffer is reused.
                std::mem::swap(
                    self.gate_last.get_or_insert_with(Vec::new),
                    &mut self.gate_scratch,
                );
            }
            Err(_) => {
                self.gate_last = None;
                self.release_all();
            }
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
/// file aside and reports it once.
pub(crate) fn startup_prefs() -> ResourceSchedulerPrefs {
    let path = crate::control::settings_path();
    let settings = if path.is_file() {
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

/// Plain values `emit` reads for the whole session. Names enter as hashes, so the gate allocates
/// nothing per turn; a collision would need two names with one 64-bit hash.
#[derive(Clone, Copy)]
struct GlobalFacts<'a> {
    session_locked: bool,
    settings_revision: Option<u64>,
    primary: &'a str,
    output_size: (i32, i32),
    layout_outputs: &'a [String],
    pointer_layout: &'a [ModelRect],
    current_workspace: usize,
    focused: Option<WindowId>,
}

/// Plain values `window_views` reads for one managed window.
#[derive(Clone, Copy)]
struct WindowFacts {
    id: WindowId,
    workspace: usize,
    minimized: bool,
    rect: ModelRect,
    kind: WindowKind,
    /// Hash of the owning client's id; `None` for XWayland and unowned windows.
    client: Option<u64>,
    /// Hash of the XDG app id, which is empty for non-toplevels.
    app_id: u64,
}

fn window_facts(state: &State, window: &Managed) -> WindowFacts {
    WindowFacts {
        id: window.id,
        workspace: window.workspace,
        minimized: window.minimized,
        rect: window.rect,
        kind: fullscreen_kind(window.mode, window.fullscreen_phase),
        client: window_client(state, window.id).map(|client| hash_of(&client.id())),
        app_id: app_id_hash(state, window.id),
    }
}

/// Hash of the app id as `toplevel_app_id` reads it, computed without allocating. A window with
/// no toplevel hashes the same as one with an unset app id, which is also how the build treats them.
fn app_id_hash(state: &State, id: WindowId) -> u64 {
    let mut hasher = DefaultHasher::new();
    if let Some(top) = state.toplevel(id) {
        with_states(top.wl_surface(), |states| {
            if let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() {
                let data = data.lock().unwrap_or_else(PoisonError::into_inner);
                data.app_id.as_deref().unwrap_or_default().hash(&mut hasher);
            }
        });
    }
    hasher.finish()
}

fn hash_of<T: Hash + ?Sized>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Two words for an optional value, so `None` and `Some(0)` stay distinct.
fn push_option(words: &mut Vec<u64>, value: Option<u64>) {
    words.push(u64::from(value.is_some()));
    words.push(value.unwrap_or(0));
}

/// Sign-extension-free word for a signed value: `as u32` is a bijection on `i32`.
fn push_i32(words: &mut Vec<u64>, value: i32) {
    words.push(u64::from(value as u32));
}

fn push_rect(words: &mut Vec<u64>, rect: ModelRect) {
    push_i32(words, rect.x);
    push_i32(words, rect.y);
    push_i32(words, rect.w);
    push_i32(words, rect.h);
}

fn push_global(words: &mut Vec<u64>, facts: &GlobalFacts<'_>) {
    words.push(u64::from(facts.session_locked));
    push_option(words, facts.settings_revision);
    words.push(hash_of(facts.primary));
    push_i32(words, facts.output_size.0);
    push_i32(words, facts.output_size.1);
    words.push(facts.layout_outputs.len() as u64);
    for name in facts.layout_outputs {
        words.push(hash_of(name.as_str()));
    }
    words.push(facts.pointer_layout.len() as u64);
    for rect in facts.pointer_layout {
        push_rect(words, *rect);
    }
    words.push(facts.current_workspace as u64);
    push_option(words, facts.focused);
}

fn push_window(words: &mut Vec<u64>, facts: &WindowFacts) {
    words.push(facts.id);
    words.push(facts.workspace as u64);
    words.push(u64::from(facts.minimized));
    push_rect(words, facts.rect);
    words.push(match facts.kind {
        WindowKind::Fullscreen => 0,
        WindowKind::Other => 1,
        WindowKind::Unknown => 2,
    });
    push_option(words, facts.client);
    words.push(facts.app_id);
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

#[cfg(test)]
mod gate_tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> ModelRect {
        ModelRect { x, y, w, h }
    }

    fn global_words(facts: &GlobalFacts<'_>) -> Vec<u64> {
        let mut words = Vec::new();
        push_global(&mut words, facts);
        words
    }

    fn window_words(windows: &[WindowFacts]) -> Vec<u64> {
        let mut words = Vec::new();
        for window in windows {
            push_window(&mut words, window);
        }
        words
    }

    #[test]
    fn equal_inputs_give_equal_words() {
        let layout = ["DP-1".to_owned(), "HDMI-1".to_owned()];
        let rects = [rect(0, 0, 1920, 1080), rect(1920, 0, 1920, 1080)];
        let facts = GlobalFacts {
            session_locked: false,
            settings_revision: Some(3),
            primary: "DP-1",
            output_size: (1920, 1080),
            layout_outputs: &layout,
            pointer_layout: &rects,
            current_workspace: 0,
            focused: Some(7),
        };
        assert_eq!(global_words(&facts), global_words(&facts));
    }

    /// Each session-wide input the build reads must change the gate words, or a change would
    /// skip the snapshot that should carry it.
    #[test]
    fn each_global_input_changes_the_gate() {
        let layout = ["DP-1".to_owned(), "HDMI-1".to_owned()];
        let rects = [rect(0, 0, 1920, 1080), rect(1920, 0, 1920, 1080)];
        let base = GlobalFacts {
            session_locked: false,
            settings_revision: Some(3),
            primary: "DP-1",
            output_size: (1920, 1080),
            layout_outputs: &layout,
            pointer_layout: &rects,
            current_workspace: 0,
            focused: Some(7),
        };
        let before = global_words(&base);
        let moved = [rect(0, 0, 1920, 1080), rect(1921, 0, 1920, 1080)];
        let changed = [
            GlobalFacts { session_locked: true, ..base },
            GlobalFacts { settings_revision: Some(4), ..base },
            GlobalFacts { settings_revision: None, ..base },
            GlobalFacts { primary: "HDMI-1", ..base },
            GlobalFacts { output_size: (1280, 720), ..base },
            GlobalFacts { layout_outputs: &layout[..1], ..base },
            GlobalFacts { pointer_layout: &rects[..1], ..base },
            GlobalFacts { pointer_layout: &moved, ..base },
            GlobalFacts { current_workspace: 1, ..base },
            GlobalFacts { focused: None, ..base },
            GlobalFacts { focused: Some(8), ..base },
        ];
        for facts in changed {
            assert_ne!(global_words(&facts), before);
        }
    }

    /// Each per-window input the build reads must change the gate words.
    #[test]
    fn each_window_input_changes_the_gate() {
        let base = WindowFacts {
            id: 5,
            workspace: 0,
            minimized: false,
            rect: rect(10, 20, 800, 600),
            kind: WindowKind::Other,
            client: Some(11),
            app_id: 13,
        };
        let before = window_words(&[base]);
        let changed = [
            WindowFacts { id: 6, ..base },
            WindowFacts { workspace: 1, ..base },
            WindowFacts { minimized: true, ..base },
            WindowFacts { rect: rect(10, 20, 801, 600), ..base },
            WindowFacts { rect: rect(10, 21, 800, 600), ..base },
            WindowFacts { kind: WindowKind::Fullscreen, ..base },
            WindowFacts { kind: WindowKind::Unknown, ..base },
            WindowFacts { client: None, ..base },
            WindowFacts { client: Some(12), ..base },
            WindowFacts { app_id: 14, ..base },
        ];
        for facts in changed {
            assert_ne!(window_words(&[facts]), before);
        }
        // A new window, even one identical to the first, changes the list.
        assert_ne!(window_words(&[base, base]), before);
    }

    #[test]
    fn negative_coordinates_do_not_collide_with_positive_ones() {
        let mut negative = Vec::new();
        push_i32(&mut negative, -1);
        let mut positive = Vec::new();
        push_i32(&mut positive, 1);
        assert_ne!(negative, positive);
    }
}
