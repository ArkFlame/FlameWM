//! Taskbar task-slot projection, task icon resolution and icon priming.
use std::rc::Rc;

use flamewm_api::applications::DesktopApplication;
use flamewm_api::panels::{PanelsSnapshot, TaskEntry, TaskEntryKind, TaskProgressEntry};
use flamewm_api::window::WindowSnapshot;
use flamewm_api::{OutputId, TaskEntryId, WindowRef};
use flamewm_shell_core::TaskVisualState;

use super::panel::PanelGeometryKey;
use super::*;
use crate::projection::{app_name_index, task_label_from_index, TrayState, TASK_LINE_IDLE};
use crate::taskbar::hover_preview::task_tooltip;

/// Icon lookup name for one task slot. Wayland app IDs and `XWayland` classes
/// may differ from desktop IDs in case or the `.desktop` suffix.
fn task_icon_name(
    resolved: &mut Vec<ResolvedTaskIcon>,
    state: &TaskVisualState,
    applications: &[DesktopApplication],
) -> String {
    if let Some(entry) = resolved
        .iter()
        .find(|entry| entry.app_id == state.app_id && entry.icon_in == state.icon_name)
    {
        return entry.icon_out.clone();
    }
    let has_own_entry = applications
        .iter()
        .any(|application| application.id == state.app_id);
    let icon_out = if has_own_entry {
        state.icon_name.clone()
    } else {
        desktop_icon_for_normalized_id(applications, state.app_id.as_str())
            .or_else(|| desktop_icon_for_wm_class(applications, &state.icon_name))
            .unwrap_or_else(|| state.icon_name.clone())
    };
    // Get-or-insert on the full `(app_id, icon_in)` key: keep other variants
    // of this app instead of evicting them, so alternating icon names hit the
    // cache instead of re-resolving and re-allocating on every projection.
    // `sync_applications` clears the cache whenever the application list
    // changes, and the content sync prunes ids no live or pinned task
    // uses, which bounds stale entries. The hard cap is a backstop for a
    // churn of distinct icon names: a clear only costs re-resolving, and it
    // keeps the linear scan above bounded.
    if resolved.len() >= RESOLVED_TASK_ICON_CAP {
        resolved.clear();
    }
    resolved.push(ResolvedTaskIcon {
        app_id: state.app_id.clone(),
        icon_in: state.icon_name.clone(),
        icon_out: icon_out.clone(),
    });
    icon_out
}

/// Resolve only a unique normalized desktop ID. Ambiguous IDs must not select
/// an arbitrary application's icon.
fn desktop_icon_for_normalized_id(applications: &[DesktopApplication], id: &str) -> Option<String> {
    let id = flamewm_api::app_identity::normalize_token_cow(id)?;
    let mut matches = applications.iter().filter(|application| {
        flamewm_api::app_identity::normalize_token_cow(application.id.as_str())
            .is_some_and(|candidate| candidate == id)
    });
    let application = matches.next()?;
    if matches.next().is_some() || application.icon_name.is_empty() {
        return None;
    }
    Some(application.icon_name.clone())
}

/// Upper bound on retained `(app_id, icon_in)` resolutions; eight task slots need far fewer.
const RESOLVED_TASK_ICON_CAP: usize = 64;

/// One resolved task icon, keyed by `app_id` and the state icon it came from.
struct ResolvedTaskIcon {
    app_id: DesktopAppId,
    icon_in: String,
    icon_out: String,
}

/// Retained task projection for one panel document.
#[derive(Default)]
pub struct TaskIconCache {
    applications: Vec<(DesktopAppId, String, String, String)>,
    resolved: Vec<ResolvedTaskIcon>,
    content: TaskContent,
    applied: Option<AppliedTasks>,
    /// Last applied panel geometry pass for this document; `None` forces the next pass to write.
    pub(super) geometry: Option<PanelGeometryKey>,
    /// Last applied status tray state for this document; `None` forces the next tray pass to write.
    pub(crate) tray: Option<TrayState>,
    /// Last applied pager cells for this document; `None` forces the next pager pass to write.
    pub(super) pager: Option<super::panel::PagerCellsKey>,
    /// Task-cell inputs this document last received; `None` forces the next task pass to write.
    /// Committed only after a successful projection and dropped on document replace/resync.
    pub(crate) cells: Option<TaskCellsKey>,
    /// Per-slot snapped icon edges (device px) published by the icon drain
    /// from retained post-layout rects (`app/icons.rs`), indexed by slot.
    /// `0` means unpublished: the projection falls back to the single
    /// output-scale edge. Bounded by the eight retained slots.
    pub(crate) icon_edges: [u32; TASK_SLOT_COUNT],
}

/// Exact retained key of everything one task-cell pass reads: window
/// reference/generation, app id, state, sticky, focused, workspace index,
/// output, unresponsive, skip-taskbar and attention; task id/app/kind/order;
/// pinned apps; task progress; and the pressed slot. Borrowed comparison
/// allocates nothing; the owned copy is built only when a changed pass commits.
/// The shared taskbar factor is deliberately absent: it is derived only
/// from this panel's height (`scale_for_height(panel.logical_size)`), so a
/// height change arrives as `changed.panels`, whose geometry scope drops
/// this key and bars the caller's skip before any pass reads the factor.
/// In a non-geometry walk the scoped entry publishes this view's factor
/// before task slots run, and the per-document `AppliedTasks.layout.scale`
/// (compared by `applied_matches`) stores the factor each document was
/// actually painted at, even when another panel's publish overwrote the
/// global since. A global `factor_bits` here could not represent that:
/// one key captured before the walk is committed to every panel document,
/// whose heights (and therefore factors) may all differ.
#[derive(Clone, PartialEq)]
pub(crate) struct TaskCellsKey {
    windows: Vec<TaskWindowKey>,
    tasks: Vec<TaskEntry>,
    pinned_apps: Vec<flamewm_api::DesktopAppId>,
    progress: Vec<TaskProgressEntry>,
    pressed_slot: Option<usize>,
    /// The all-screens listing flag: flipping it changes which windows each panel lists.
    all_screens: bool,
}

#[derive(Clone, PartialEq)]
struct TaskWindowKey {
    reference: WindowRef,
    state_generation: u64,
    app_id: DesktopAppId,
    state: flamewm_api::window::WindowState,
    sticky: bool,
    focused: bool,
    workspace_index: i32,
    output: OutputId,
    unresponsive: bool,
    skip_taskbar: bool,
    attention: bool,
}

impl TaskWindowKey {
    fn of(window: &WindowSnapshot) -> Self {
        Self {
            reference: window.reference,
            state_generation: window.state_generation,
            app_id: window.app_id.clone(),
            state: window.state,
            sticky: window.sticky,
            focused: window.focused,
            workspace_index: window.workspace.index,
            output: window.output.clone(),
            unresponsive: window.unresponsive,
            skip_taskbar: window.skip_taskbar,
            attention: window.attention,
        }
    }

    fn matches(&self, window: &WindowSnapshot) -> bool {
        self.reference == window.reference
            && self.state_generation == window.state_generation
            && self.app_id == window.app_id
            && self.state == window.state
            && self.sticky == window.sticky
            && self.focused == window.focused
            && self.workspace_index == window.workspace.index
            && self.output == window.output
            && self.unresponsive == window.unresponsive
            && self.skip_taskbar == window.skip_taskbar
            && self.attention == window.attention
    }
}

impl TaskCellsKey {
    pub(crate) fn matches(
        &self,
        snapshot: &ShellSnapshot,
        progress: &[TaskProgressEntry],
        pressed_slot: Option<usize>,
    ) -> bool {
        self.pressed_slot == pressed_slot
            && self.all_screens == crate::settings_projection::tasks_all_screens()
            && self.tasks == snapshot.panels.tasks
            && self.pinned_apps == snapshot.panels.pinned_apps
            && self.progress == progress
            && self.windows.len() == snapshot.windows.len()
            && self
                .windows
                .iter()
                .zip(&snapshot.windows)
                .all(|(key, window)| key.matches(window))
    }

    pub(crate) fn capture(
        snapshot: &ShellSnapshot,
        progress: &[TaskProgressEntry],
        pressed_slot: Option<usize>,
    ) -> Self {
        Self {
            windows: snapshot.windows.iter().map(TaskWindowKey::of).collect(),
            tasks: snapshot.panels.tasks.clone(),
            pinned_apps: snapshot.panels.pinned_apps.clone(),
            progress: progress.to_vec(),
            pressed_slot,
            all_screens: crate::settings_projection::tasks_all_screens(),
        }
    }
}

impl TaskIconCache {
    fn sync_applications(&mut self, applications: &[DesktopApplication]) -> bool {
        let unchanged = self.applications.len() == applications.len()
            && self.applications.iter().zip(applications).all(
                |((id, name, icon, wm_class), app)| {
                    *id == app.id
                        && *name == app.name
                        && *icon == app.icon_name
                        && *wm_class == app.startup_wm_class
                },
            );
        if unchanged {
            return false;
        }
        self.applications = applications
            .iter()
            .map(|app| {
                (
                    app.id.clone(),
                    app.name.clone(),
                    app.icon_name.clone(),
                    app.startup_wm_class.clone(),
                )
            })
            .collect();
        self.resolved.clear();
        true
    }

    pub fn apply_task_icon_result(
        &self,
        document: &mut impl UiDocumentAccess,
        slot: u8,
        name: &str,
        size: (u32, u32),
        generation: u64,
        raster: IconRaster,
    ) -> Result<bool, String> {
        let Some(applied) = &self.applied else {
            return Ok(false);
        };
        if applied.layout.loader_generation != Some(generation)
            || applied
                .layout
                .icon_px
                .get(usize::from(slot))
                .is_none_or(|&px| size != (px, px))
            || applied
                .slots
                .get(usize::from(slot))
                .and_then(Option::as_ref)
                .is_none_or(|slot| slot.row.icon != name)
        {
            return Ok(false);
        }
        paint_raster(
            document,
            &icon_node_id_for_target(IconTarget::TaskSlot(slot)),
            raster,
        )?;
        Ok(true)
    }
}

#[derive(Default)]
struct TaskContent {
    generation: u64,
    output: Option<OutputId>,
    workspace: Option<usize>,
    entries: Vec<TaskEntry>,
    windows: Vec<WindowSnapshot>,
    rows: HashMap<TaskEntryId, Rc<TaskRow>>,
}

/// Retained-input equality for the task-cell projection. Compared: reference
/// (its generation mirrors `state_generation` in the X11 producer, so a
/// generation bump alone already differs), app id, output, workspace index,
/// sticky, skip-taskbar, state, focused, unresponsive and attention — every
/// `WindowSnapshot` field this projection renders or filters on. Iconified
/// is `WindowState::Minimized` (the `_NET_WM_STATE_HIDDEN` atom), hence the
/// compared `state`; shaded lives only in `WindowFeatureSnapshot`, which
/// this projection never reads, and its toggle bumps the reference
/// generation anyway. The app id is compared because it is the window's
/// identity: a late `app_id`/`WM_CLASS` must invalidate the retained task
/// cells at once instead of waiting for a geometry or focus change.
/// Deliberately not compared: `state_generation` (see reference), `title`
/// (labels come from the task entry) and geometries (listing uses the
/// stored output) and `workspace.revision` (not rendered).
fn same_window(left: &WindowSnapshot, right: &WindowSnapshot) -> bool {
    left.reference == right.reference
        && left.app_id == right.app_id
        && left.output == right.output
        && left.workspace.index == right.workspace.index
        && left.sticky == right.sticky
        && left.skip_taskbar == right.skip_taskbar
        && left.state == right.state
        && left.focused == right.focused
        && left.unresponsive == right.unresponsive
        && left.attention == right.attention
        && left.title == right.title
}

fn window_index(windows: &[WindowSnapshot], changed: bool) -> HashMap<WindowRef, &WindowSnapshot> {
    if !changed {
        return HashMap::new();
    }
    windows
        .iter()
        .map(|window| (window.reference, window))
        .collect()
}

/// Whether a listed task's window sits on an output other than the panel's. Only an all-screens
/// listing contains such a row.
fn on_other_output(
    window: Option<WindowRef>,
    windows: &[WindowSnapshot],
    panel_output: Option<&OutputId>,
) -> bool {
    let (Some(window), Some(panel_output)) = (window, panel_output) else {
        return false;
    };
    windows
        .iter()
        .find(|item| item.reference == window)
        .is_some_and(|item| &item.output != panel_output)
}

/// Row marker of one listed task. Unresponsive and attention win; an unfocused task and a task
/// on another output take the idle line, the existing marker token.
fn task_row_line(state: &TaskVisualState, other_screen: bool) -> Option<UiColor> {
    if state.unresponsive {
        Some(crate::projection::TASK_NOT_RESPONDING)
    } else if state.attention {
        Some(crate::projection::TASK_ATTENTION)
    } else {
        (other_screen || !state.focused).then_some(TASK_LINE_IDLE)
    }
}

/// Which retained `TaskContent` inputs moved since the last sync.
#[derive(Clone, Copy)]
struct ContentDelta {
    filter: bool,
    windows: bool,
    entries: bool,
}

impl ContentDelta {
    fn any(self) -> bool {
        self.filter || self.windows || self.entries
    }
}

impl TaskContent {
    /// Compares the snapshot with the retained inputs without touching them.
    fn delta(&self, view: PanelView<'_>) -> ContentDelta {
        let snapshot = view.snapshot;
        let output =
            crate::settings_projection::task_listing_output(view.panel.map(|panel| &panel.output));
        let workspace = snapshot
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.active_index);
        ContentDelta {
            filter: self.output.as_ref() != output || self.workspace != workspace,
            windows: self.windows.len() != snapshot.windows.len()
                || !self
                    .windows
                    .iter()
                    .zip(&snapshot.windows)
                    .all(|(a, b)| same_window(a, b)),
            entries: self.entries != snapshot.panels.tasks,
        }
    }

    fn sync(
        &mut self,
        view: PanelView<'_>,
        applications_changed: bool,
        delta: ContentDelta,
        resolved: &mut Vec<ResolvedTaskIcon>,
    ) {
        let snapshot = view.snapshot;
        let panel_output = view.panel.map(|panel| &panel.output);
        let output = crate::settings_projection::task_listing_output(panel_output);
        let workspace = snapshot
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.active_index);
        let ContentDelta {
            filter: filter_changed,
            windows: windows_changed,
            entries: entries_changed,
        } = delta;
        if !applications_changed && !delta.any() {
            return;
        }

        let old_entries: HashMap<_, _> = self
            .entries
            .iter()
            .map(|entry| (&entry.id, entry))
            .collect();
        let old_windows = window_index(&self.windows, windows_changed);
        let windows = window_index(&snapshot.windows, windows_changed);
        let mut changed = PanelsSnapshot {
            revision: snapshot.panels.revision,
            panels: Vec::new(),
            tasks: Vec::new(),
            pinned_apps: Vec::new(),
        };
        if entries_changed {
            let live: std::collections::HashSet<_> = snapshot
                .panels
                .tasks
                .iter()
                .map(|entry| &entry.id)
                .collect();
            self.rows.retain(|id, _| live.contains(id));
        }
        let mut rows_changed = false;
        // Rows pulled for recompute; one recomputed identically is not a change.
        let mut dropped: Vec<Rc<TaskRow>> = Vec::new();
        for entry in &snapshot.panels.tasks {
            let window = match entry.kind {
                TaskEntryKind::PinnedSlot { window } => window,
                TaskEntryKind::Window { window } => Some(window),
            };
            let same_entry = old_entries
                .get(&entry.id)
                .is_some_and(|old| old.app_id == entry.app_id && old.kind == entry.kind);
            let window_unchanged = !windows_changed
                || window.is_none_or(|window| {
                    match (old_windows.get(&window), windows.get(&window)) {
                        (Some(old), Some(new)) => same_window(old, new),
                        (None, None) => true,
                        _ => false,
                    }
                });
            if applications_changed || filter_changed || !same_entry || !window_unchanged {
                if let Some(old) = self.rows.remove(&entry.id) {
                    dropped.push(old);
                }
                changed.tasks.push(entry.clone());
            }
        }
        if !changed.tasks.is_empty() {
            // One borrowed app-name index for the pass, as the synchronous panel pass does.
            let app_names = app_name_index(snapshot);
            for state in flamewm_shell_core::task_visual_states_on_output_and_workspace(
                &changed,
                &snapshot.windows,
                &snapshot.applications,
                output,
                workspace,
            ) {
                let other_screen = on_other_output(state.window, &snapshot.windows, panel_output);
                let label = task_label_from_index(&app_names, &state);
                let window_title = state.window.and_then(|window| {
                    snapshot
                        .windows
                        .iter()
                        .find(|candidate| candidate.reference == window)
                        .map(|candidate| candidate.title.as_str())
                });
                let row = TaskRow {
                    tooltip: task_tooltip(window_title, label),
                    label: label.to_owned(),
                    icon: task_icon_name(resolved, &state, &snapshot.applications),
                    running: state.running,
                    focused: state.focused,
                    line: task_row_line(&state, other_screen),
                    id: state.id,
                };
                if !dropped.iter().any(|old| **old == row) {
                    rows_changed = true;
                }
                self.rows.insert(row.id.clone(), Rc::new(row));
            }
        }
        // A dropped row that was not recomputed (left this output or workspace) is a change.
        rows_changed |= dropped.iter().any(|old| !self.rows.contains_key(&old.id));
        if entries_changed {
            self.entries.clone_from(&snapshot.panels.tasks);
            // Bound `resolved` by live task app ids: a closed window's entry
            // would otherwise survive until the installed application list
            // changes, so open/close churn with distinct WM_CLASS-derived
            // ids grows the cache without bound. Retain by app id only, so
            // every `icon_in` variant of a live app survives. Pinned apps
            // are included explicitly: a pinned slot stays in `tasks` even
            // when not running, but `pinned_apps` is the authoritative pin
            // list, so a pinned launcher icon is never pruned here.
            let live: std::collections::HashSet<&str> = snapshot
                .panels
                .tasks
                .iter()
                .map(|entry| entry.app_id.as_str())
                .chain(
                    snapshot
                        .panels
                        .pinned_apps
                        .iter()
                        .map(flamewm_api::DesktopAppId::as_str),
                )
                .collect();
            resolved.retain(|entry| live.contains(entry.app_id.as_str()));
        }
        if windows_changed {
            self.windows.clone_from(&snapshot.windows);
        }
        self.output = output.cloned();
        self.workspace = workspace;
        if entries_changed || rows_changed {
            self.generation = self.generation.wrapping_add(1);
        }
    }
}

/// Desktop-entry `Icon=` whose `StartupWMClass` equals one lookup candidate
/// of `name` (case-insensitive). Non-empty icons only.
#[must_use]
pub fn desktop_icon_for_wm_class(
    applications: &[flamewm_api::applications::DesktopApplication],
    name: &str,
) -> Option<String> {
    // Walks the allocation-free candidate order directly; the same order as `icon_name_candidates`.
    crate::icon_loader::candidate_names(name).find_map(|candidate| {
        applications
            .iter()
            .find(|application| {
                !application.icon_name.is_empty()
                    && application
                        .startup_wm_class
                        .eq_ignore_ascii_case(&candidate)
            })
            .map(|application| application.icon_name.clone())
    })
}

/// Startup task-icon prime: whether the one-shot task-slot projection may run.
/// It needs live task states to request icons for and a loader to request on.
#[must_use]
pub fn task_icon_prime_should_run(
    armed: bool,
    task_state_count: usize,
    loader_present: bool,
) -> bool {
    armed && task_state_count > 0 && loader_present
}

/// Startup task-icon prime: whether the prime stays armed after a run.
/// Disarms only once a run with task states, a loader, and a successful
/// projection has submitted icon requests; an empty snapshot keeps it armed.
#[must_use]
pub fn task_icon_prime_still_armed(
    armed: bool,
    task_state_count: usize,
    loader_present: bool,
    projection_ok: bool,
) -> bool {
    armed && !(task_state_count > 0 && loader_present && projection_ok)
}

#[derive(PartialEq)]
struct TaskLayout {
    capacity: usize,
    activities: bool,
    vertical: bool,
    scale: f32,
    accent: UiColor,
    /// Per-slot icon request edges (device px), indexed by slot: the
    /// snapped laid-out width of each slot's icon node when the drain has
    /// published one, else the single output-scale edge. Bounded by the
    /// eight retained slots.
    icon_px: [u32; TASK_SLOT_COUNT],
    loader_generation: Option<u64>,
}

#[derive(PartialEq)]
struct TaskRow {
    id: TaskEntryId,
    label: String,
    /// Hover text: the window title, or the application name when there is none.
    tooltip: String,
    icon: String,
    running: bool,
    focused: bool,
    line: Option<UiColor>,
}

struct TaskSlot {
    row: Rc<TaskRow>,
    progress: Option<u8>,
    request_dropped: bool,
}

struct AppliedTasks {
    generation: u64,
    layout: TaskLayout,
    progress: Vec<TaskProgressEntry>,
    slots: [Option<TaskSlot>; TASK_SLOT_COUNT],
    rendered: usize,
    overflow: usize,
}

/// True when the applied state already matches this generation, layout and progress with no
/// dropped icon request, so the projection has nothing new to write.
fn applied_matches(
    applied: Option<&AppliedTasks>,
    generation: u64,
    layout: &TaskLayout,
    view: PanelView<'_>,
) -> bool {
    applied.is_some_and(|old| {
        old.generation == generation
            && old.layout == *layout
            && old.progress == view.task_progress
            && !old.slots.iter().flatten().any(|slot| slot.request_dropped)
    })
}

/// Reconcile stable task entries into the retained positional panel slots.
pub fn project_task_slots_async(
    document: &mut impl UiDocumentAccess,
    view: PanelView<'_>,
    mut loader: Option<&mut IconLoader>,
    icon_cache: &mut TaskIconCache,
) -> Result<(), String> {
    let _span = crate::runtime::shell_span("shell.tasks.project").start();
    let snapshot = view.snapshot;
    let applications_changed = icon_cache.sync_applications(&snapshot.applications);
    let layout = TaskLayout {
        capacity: crate::projection::task_slot_capacity_for_view(&view),
        activities: view.items.activities,
        vertical: crate::projection::taskbar_is_vertical(&view),
        scale: crate::taskbar_scale::factor(),
        accent: crate::projection::task_accent(),
        icon_px: std::array::from_fn(|slot| {
            let published = icon_cache.icon_edges[slot];
            if published > 0 {
                published
            } else {
                crate::projection::task_icon_device_px(view.output)
            }
        }),
        loader_generation: loader.as_ref().map(|loader| loader.generation()),
    };
    // Layout and progress do not depend on the content sync, so when the content is unchanged
    // the applied state is checked before the sync runs. An unchanged content sync leaves the
    // generation alone, so this is the same decision the post-sync check makes.
    let delta = icon_cache.content.delta(view);
    if !applications_changed
        && !delta.any()
        && applied_matches(
            icon_cache.applied.as_ref(),
            icon_cache.content.generation,
            &layout,
            view,
        )
    {
        return Ok(());
    }
    icon_cache
        .content
        .sync(view, applications_changed, delta, &mut icon_cache.resolved);
    let generation = icon_cache.content.generation;
    if applied_matches(icon_cache.applied.as_ref(), generation, &layout, view) {
        return Ok(());
    }

    // Do not trust the previous applied state after a partial document error.
    let old = icon_cache.applied.take();
    let old_layout = old.as_ref().map(|old| &old.layout);
    let scale_changed = old_layout.is_none_or(|old| old.scale != layout.scale);
    // The line geometry depends on the scale and on the bar's orientation.
    let line_geometry_changed =
        scale_changed || old_layout.is_none_or(|old| old.vertical != layout.vertical);
    let (rendered, overflow) = crate::projection::task_slot_split(
        icon_cache.content.rows.len(),
        layout.activities,
        layout.capacity,
    );
    let mut slots: [Option<TaskSlot>; TASK_SLOT_COUNT] = std::array::from_fn(|_| None);
    let mut rows = icon_cache
        .content
        .entries
        .iter()
        .filter_map(|entry| icon_cache.content.rows.get(&entry.id));
    for (index, (slot, slot_id)) in slots.iter_mut().zip(PanelView::TASK_SLOT_IDS).enumerate() {
        let old_slot = old.as_ref().and_then(|old| old.slots[index].as_ref());
        let previous = old_slot.map(|slot| slot.row.as_ref());
        let row = rows.next();
        let current = row.map(Rc::as_ref);
        let task_id = current.map(|row| &row.id);
        let progress = task_id
            .and_then(|id| view.task_progress.iter().find(|entry| &entry.task_id == id))
            .map(|entry| entry.progress.percent());
        if scale_changed || old_slot.and_then(|slot| slot.progress) != progress {
            crate::projection::project_task_progress(
                document,
                &format!("{slot_id}-progress"),
                task_id,
                view.task_progress,
            )?;
        }
        let label = current.map_or("", |row| row.label.as_str());
        if old.is_none() || previous.map_or("", |row| row.label.as_str()) != label {
            document.text_ref(&format!("{slot_id}-label"), label)?;
        }
        let tooltip = current.map_or("", |row| row.tooltip.as_str());
        if old.is_none() || previous.map_or("", |row| row.tooltip.as_str()) != tooltip {
            document.attribute(slot_id, "title", tooltip)?;
        }
        let icon = current.map(|row| row.icon.as_str());
        let binding_changed = previous.map(|row| row.icon.as_str()) != icon
            || old_layout.is_none_or(|old| {
                old.icon_px[index] != layout.icon_px[index]
                    || old.loader_generation != layout.loader_generation
            });
        let mut request_dropped = false;
        if binding_changed || old_slot.is_some_and(|slot| slot.request_dropped) {
            let icon_id = format!("{slot_id}-icon");
            if let Some(name) = icon {
                let px = layout.icon_px[index];
                if let Some(hit) = cached_image(name, px, px) {
                    paint_raster(document, &icon_id, hit)?;
                } else {
                    if binding_changed {
                        document.image_rgb8(&icon_id, empty_image(px, px))?;
                        fallback_counter().increment();
                    }
                    if let Some(loader) = loader.as_deref_mut() {
                        let target = IconTarget::TaskSlot(index as u8);
                        loader.request(target, name, px, px);
                        request_counter().increment();
                        request_dropped = !loader.is_pending(target, name, px, px);
                    }
                }
            } else if previous.is_some() {
                clear_slot_icon(document, &icon_id, IconTarget::TaskSlot(index as u8))?;
            }
        }
        let running = current.is_some_and(|row| row.running);
        let focused = current.is_some_and(|row| row.focused);
        if old.is_none() || previous.is_some_and(|row| row.running) != running {
            document.visible(&format!("{slot_id}-line"), running)?;
        }
        let old_line = previous
            .zip(old_layout)
            .map(|(row, layout)| row.line.unwrap_or(layout.accent));
        if let Some(line) = current.map(|row| row.line.unwrap_or(layout.accent)) {
            if old_line != Some(line) {
                document.background(&format!("{slot_id}-line"), line)?;
            }
        }
        if line_geometry_changed || previous.is_some_and(|row| row.focused) != focused {
            crate::projection::project_task_line(
                document,
                &format!("{slot_id}-line"),
                focused,
                layout.vertical,
            )?;
        }
        if old.is_none() {
            document.background_clear(slot_id)?;
        }
        if old
            .as_ref()
            .is_none_or(|old| (index < old.rendered) != (index < rendered))
        {
            document.visible(slot_id, index < rendered)?;
        }
        *slot = row.map(|row| TaskSlot {
            row: Rc::clone(row),
            progress,
            request_dropped,
        });
    }
    let extent = rendered + usize::from(overflow > 0);
    if scale_changed
        || old.as_ref().is_none_or(|old| {
            old.layout.vertical != layout.vertical
                || old.rendered + usize::from(old.overflow > 0) != extent
        })
    {
        crate::projection::project_task_slots_extent(document, extent, layout.vertical)?;
    }
    if old.as_ref().is_none_or(|old| old.overflow != overflow) {
        crate::projection::project_task_overflow(document, overflow)?;
    }
    if old_layout.is_none_or(|old| old.activities != layout.activities) {
        document.visible("task-slot-insert", layout.activities)?;
    }
    icon_cache.applied = Some(AppliedTasks {
        generation,
        layout,
        progress: view.task_progress.to_vec(),
        slots,
        rendered,
        overflow,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::async_projection::tests::*;
    use flamewm_api::applications::DesktopApplication;

    #[test]
    fn task_icon_prime_stays_armed_until_a_request_round_runs() {
        // Empty snapshot at first tick: nothing to request, stays armed.
        assert!(!task_icon_prime_should_run(true, 0, true));
        assert!(task_icon_prime_still_armed(true, 0, true, true));
        // No loader yet: cannot request, stays armed.
        assert!(!task_icon_prime_should_run(true, 2, false));
        assert!(task_icon_prime_still_armed(true, 2, false, true));
        // Failed projection: stays armed for a retry.
        assert!(task_icon_prime_still_armed(true, 2, true, false));
        // Task states plus loader plus successful projection: disarms.
        assert!(task_icon_prime_should_run(true, 2, true));
        assert!(!task_icon_prime_still_armed(true, 2, true, true));
        // Once disarmed it never re-runs.
        assert!(!task_icon_prime_should_run(false, 2, true));
        assert!(!task_icon_prime_still_armed(false, 2, true, true));
    }

    #[test]
    fn task_slot_bindings_keep_one_edge_per_output_scale() {
        let _guard = icon_test_lock().lock();
        test_reset_icon_bindings();
        let mut doc = FakeDoc::default();
        // Two outputs share TaskSlot(0) but project different icon edges.
        test_record_binding(IconTarget::TaskSlot(0), "app", 25, 25, 1);
        test_record_binding(IconTarget::TaskSlot(0), "app", 31, 31, 1);
        let at_25 = apply_icon_result(
            &mut doc,
            IconTarget::TaskSlot(0),
            "app",
            25,
            25,
            1,
            sized_test_image("a", 25),
        )
        .expect("edge 25 ok");
        let at_31 = apply_icon_result(
            &mut doc,
            IconTarget::TaskSlot(0),
            "app",
            31,
            31,
            1,
            sized_test_image("a", 31),
        )
        .expect("edge 31 ok");
        assert!(at_25 && at_31, "both edges keep their own binding");
        assert_eq!(doc.images.len(), 2);
    }

    #[test]
    fn wm_class_matches_desktop_entry_icon_before_fallback() {
        let app = DesktopApplication {
            id: flamewm_api::DesktopAppId::new("xterm-desktop"),
            name: "XTerm".to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: "XTerm".to_owned(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: "utilities-terminal".to_owned(),
            categories: Vec::new(),
        };
        assert_eq!(
            desktop_icon_for_wm_class(std::slice::from_ref(&app), "mini.xterm").as_deref(),
            Some("utilities-terminal")
        );
        assert_eq!(
            desktop_icon_for_wm_class(std::slice::from_ref(&app), "gimp"),
            None
        );
    }

    #[test]
    fn wayland_task_icon_uses_unique_normalized_desktop_id() {
        let app = DesktopApplication {
            id: DesktopAppId::new("chatgpt"),
            name: "ChatGPT".to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: String::new(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: "/usr/share/pixmaps/chatgpt.png".to_owned(),
            categories: Vec::new(),
        };
        let state = TaskVisualState {
            id: TaskEntryId::new("window"),
            app_id: DesktopAppId::new("Chatgpt.desktop"),
            window: None,
            icon_name: "Chatgpt.desktop".to_owned(),
            running: true,
            focused: false,
            minimized: false,
            unresponsive: false,
            attention: false,
        };
        assert_eq!(
            task_icon_name(&mut Vec::new(), &state, std::slice::from_ref(&app)),
            app.icon_name
        );
        let mut conflicting = app.clone();
        conflicting.id = DesktopAppId::new("CHATGPT.desktop");
        conflicting.icon_name = "other".to_owned();
        assert_eq!(
            desktop_icon_for_normalized_id(&[app, conflicting], "Chatgpt.desktop"),
            None
        );
    }

    #[test]
    fn task_slot_node_id_uses_source_ids() {
        assert_eq!(
            icon_node_id_for_target(IconTarget::TaskSlot(2)),
            "task-slot-3-icon"
        );
        assert_eq!(
            icon_node_id_for_target(IconTarget::StartSlot(0)),
            "start-app-slot-1-icon"
        );
    }

    // REGRESSION: an unresponsive task's status line takes the not-responding tone; its neighbours keep
    // the idle line. The tone is the existing `--c-ef4048` token, pinned against the skin table.
    #[test]
    fn unresponsive_task_line_takes_not_responding_tone() {
        use flamewm_api::panels::{
            PanelEdge, PanelSnapshot, PanelsSnapshot, TaskEntry, TaskEntryKind,
        };
        use flamewm_api::window::{WindowSnapshot, WindowState};
        use flamewm_api::{DesktopAppId, OutputId, Rect, TaskEntryId, WindowRef, WorkspaceRef};
        // Lock order: taskbar_scale::test_lock before icon_test_lock (see icon_test_lock docs).
        let _scale = crate::taskbar_scale::test_lock();
        let _guard = icon_test_lock().lock();
        let window = |id: u64, unresponsive: bool| WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: String::new(),
            app_id: DesktopAppId::new("term"),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state: WindowState::Normal,
            sticky: false,
            focused: false,
            workspace: WorkspaceRef {
                index: 0,
                revision: 1,
            },
            output: OutputId::new("A"),
            state_generation: 1,
            unresponsive,
            skip_taskbar: false,
            attention: false,
        };
        let task = |id: u64| {
            let window = WindowRef::new(id, 1);
            TaskEntry {
                id: TaskEntryId::window(window),
                app_id: DesktopAppId::new("term"),
                kind: TaskEntryKind::Window { window },
                order_index: id as usize,
            }
        };
        let mut snapshot = ShellSnapshot {
            panels: PanelsSnapshot {
                revision: 1,
                panels: vec![PanelSnapshot {
                    output: OutputId::new("A"),
                    edge: PanelEdge::Bottom,
                    logical_size: 40,
                    visible: true,
                    geometry: Rect::new(0, 760, 1000, 40),
                    window: Rect::new(0, 760, 1000, 40),
                }],
                tasks: vec![task(1), task(2)],
                pinned_apps: Vec::new(),
            },
            windows: vec![window(1, true), window(2, false)],
            ..ShellSnapshot::default()
        };
        let mut doc = FakeDoc::default();
        let mut cache = TaskIconCache::default();
        project_task_slots_async(&mut doc, PanelView::first(&snapshot), None, &mut cache).unwrap();
        assert_eq!(
            doc.fills.get("task-slot-1-line"),
            Some(&crate::projection::TASK_NOT_RESPONDING)
        );
        assert_eq!(doc.fills.get("task-slot-2-line"), Some(&TASK_LINE_IDLE));

        let first_id = &snapshot.panels.tasks[0].id;
        let first = Rc::clone(&cache.content.rows[first_id]);
        snapshot.windows[1].focused = true;
        doc = FakeDoc::default();
        project_task_slots_async(&mut doc, PanelView::first(&snapshot), None, &mut cache).unwrap();
        assert!(Rc::ptr_eq(&first, &cache.content.rows[first_id]));
        assert_eq!(doc.fills.len(), 1);
        assert_eq!(
            doc.fills.get("task-slot-2-line"),
            Some(&crate::projection::task_accent())
        );
        assert_eq!(doc.texts.len(), 0);
        assert_eq!(doc.images.len(), 0);
    }

    #[test]
    fn not_responding_tone_is_the_existing_shell_token() {
        use flamewm_skin::palette::Appearance;
        let token = flamewm_skin::shell_tones::FIXED_TONES
            .iter()
            .find(|tone| tone.name == "--c-ef4048")
            .expect("--c-ef4048 is a shell chrome token");
        let rgb = token.for_appearance(Appearance::Dark).color.0;
        let tone = crate::projection::TASK_NOT_RESPONDING;
        assert_eq!(
            (tone.r, tone.g, tone.b, tone.a),
            ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 0xff)
        );
    }

    // REGRESSION: a task whose window asks for attention takes the amber attention tone; a skip-taskbar
    // window is not listed; the tone is the existing `--c-f39c12` token, pinned against the skin table.
    #[test]
    fn attention_task_line_takes_amber_tone_and_skip_taskbar_window_is_unlisted() {
        use flamewm_api::panels::{
            PanelEdge, PanelSnapshot, PanelsSnapshot, TaskEntry, TaskEntryKind,
        };
        use flamewm_api::window::{WindowSnapshot, WindowState};
        use flamewm_api::{DesktopAppId, OutputId, Rect, TaskEntryId, WindowRef, WorkspaceRef};
        let _guard = icon_test_lock().lock();
        let window = |id: u64, attention: bool, skip_taskbar: bool| WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: String::new(),
            app_id: DesktopAppId::new("term"),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state: WindowState::Normal,
            sticky: false,
            focused: false,
            workspace: WorkspaceRef {
                index: 0,
                revision: 1,
            },
            output: OutputId::new("A"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar,
            attention,
        };
        let task = |id: u64| {
            let window = WindowRef::new(id, 1);
            TaskEntry {
                id: TaskEntryId::window(window),
                app_id: DesktopAppId::new("term"),
                kind: TaskEntryKind::Window { window },
                order_index: id as usize,
            }
        };
        let snapshot = ShellSnapshot {
            panels: PanelsSnapshot {
                revision: 1,
                panels: vec![PanelSnapshot {
                    output: OutputId::new("A"),
                    edge: PanelEdge::Bottom,
                    logical_size: 40,
                    visible: true,
                    geometry: Rect::new(0, 760, 1000, 40),
                    window: Rect::new(0, 760, 1000, 40),
                }],
                tasks: vec![task(1), task(2), task(3)],
                pinned_apps: Vec::new(),
            },
            windows: vec![
                window(1, true, false),
                window(2, false, false),
                window(3, false, true),
            ],
            ..ShellSnapshot::default()
        };
        let changed = crate::runtime::ChangedDomains {
            windows: true,
            ..Default::default()
        };
        let doc = project_changed(PanelView::first(&snapshot), changed);
        assert_eq!(
            doc.fills.get("task-slot-1-line"),
            Some(&crate::projection::TASK_ATTENTION)
        );
        assert_eq!(doc.fills.get("task-slot-2-line"), Some(&TASK_LINE_IDLE));
        assert_eq!(doc.visible.get("task-slot-3"), Some(&false));
    }

    #[test]
    fn attention_tone_is_the_existing_shell_amber_token() {
        use flamewm_skin::palette::Appearance;
        let token = flamewm_skin::shell_tones::FIXED_TONES
            .iter()
            .find(|tone| tone.name == "--c-f39c12")
            .expect("--c-f39c12 is a shell chrome token");
        let rgb = token.for_appearance(Appearance::Dark).color.0;
        let tone = crate::projection::TASK_ATTENTION;
        assert_eq!(
            (tone.r, tone.g, tone.b, tone.a),
            ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 0xff)
        );
    }

    #[test]
    fn task_slots_list_only_windows_on_the_shown_panel_output() {
        use flamewm_api::panels::{
            PanelEdge, PanelSnapshot, PanelsSnapshot, TaskEntry, TaskEntryKind,
        };
        use flamewm_api::window::{WindowSnapshot, WindowState};
        use flamewm_api::{DesktopAppId, OutputId, Rect, TaskEntryId, WindowRef, WorkspaceRef};
        let _guard = icon_test_lock().lock();
        let window_on = |id: u64, output: &str| WindowSnapshot {
            reference: WindowRef::new(id, 1),
            title: String::new(),
            app_id: DesktopAppId::new("term"),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state: WindowState::Normal,
            sticky: false,
            focused: false,
            workspace: WorkspaceRef {
                index: 0,
                revision: 1,
            },
            output: OutputId::new(output),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        };
        let task = |id: u64| {
            let window = WindowRef::new(id, 1);
            TaskEntry {
                id: TaskEntryId::window(window),
                app_id: DesktopAppId::new("term"),
                kind: TaskEntryKind::Window { window },
                order_index: id as usize,
            }
        };
        let mut snapshot = ShellSnapshot {
            panels: PanelsSnapshot {
                revision: 1,
                panels: vec![PanelSnapshot {
                    output: OutputId::new("A"),
                    edge: PanelEdge::Bottom,
                    logical_size: 40,
                    visible: true,
                    geometry: Rect::new(0, 760, 1000, 40),
                    window: Rect::new(0, 760, 1000, 40),
                }],
                tasks: vec![task(1), task(2)],
                pinned_apps: Vec::new(),
            },
            windows: vec![window_on(1, "A"), window_on(2, "B")],
            ..ShellSnapshot::default()
        };
        let mut doc = FakeDoc::default();
        project_task_slots_async(
            &mut doc,
            PanelView::first(&snapshot),
            None,
            &mut TaskIconCache::default(),
        )
        .expect("projects");
        assert_eq!(doc.visible.get("task-slot-1"), Some(&true));
        assert_eq!(doc.visible.get("task-slot-2"), Some(&false));
        // Window 1 moved A->B; window 2 is already on B. Panel A lists neither.
        snapshot.windows[0].output = OutputId::new("B");
        let mut doc = FakeDoc::default();
        project_task_slots_async(
            &mut doc,
            PanelView::first(&snapshot),
            None,
            &mut TaskIconCache::default(),
        )
        .expect("panel A projects");
        assert_eq!(doc.visible.get("task-slot-1"), Some(&false));
        assert_eq!(doc.visible.get("task-slot-2"), Some(&false));
        // Panel B lists both.
        snapshot.panels.panels[0].output = OutputId::new("B");
        let mut doc = FakeDoc::default();
        project_task_slots_async(
            &mut doc,
            PanelView::first(&snapshot),
            None,
            &mut TaskIconCache::default(),
        )
        .expect("panel B projects");
        assert_eq!(doc.visible.get("task-slot-1"), Some(&true));
        assert_eq!(doc.visible.get("task-slot-2"), Some(&true));

        // Same output, different workspaces. A workspace-only snapshot
        // change must replace both the task label AND the click-target slot;
        // minimized windows belong to their original workspace too.
        snapshot.panels.tasks[0].app_id = DesktopAppId::new("first-app");
        snapshot.panels.tasks[1].app_id = DesktopAppId::new("second-app");
        snapshot.windows[0].app_id = DesktopAppId::new("first-app");
        snapshot.windows[1].app_id = DesktopAppId::new("second-app");
        snapshot.windows[0].workspace.index = 0;
        snapshot.windows[1].workspace.index = 1;
        snapshot.windows[1].state = WindowState::Minimized;
        snapshot.workspaces = Some(flamewm_api::workspace::WorkspaceSnapshot {
            revision: 1,
            count: 2,
            active_index: 0,
            last_index: None,
            occupancy: Vec::new(),
            names: vec![],
        });
        let changed = crate::runtime::ChangedDomains {
            workspaces: true,
            ..Default::default()
        };
        let first = project_changed(PanelView::first(&snapshot), changed);
        assert_eq!(first.visible.get("task-slot-1"), Some(&true));
        assert_eq!(first.visible.get("task-slot-2"), Some(&false));
        assert_eq!(
            first.texts.get("task-slot-1-label").map(String::as_str),
            Some("first-app")
        );
        snapshot
            .workspaces
            .as_mut()
            .expect("workspace snapshot")
            .active_index = 1;
        let second = project_changed(PanelView::first(&snapshot), changed);
        assert_eq!(second.visible.get("task-slot-1"), Some(&true));
        assert_eq!(second.visible.get("task-slot-2"), Some(&false));
        assert_eq!(
            second.texts.get("task-slot-1-label").map(String::as_str),
            Some("second-app")
        );
    }

    #[test]
    fn task_projection_reuses_rows_for_reorder_and_skips_unchanged_content() {
        // Lock order: taskbar_scale::test_lock before icon_test_lock (see icon_test_lock docs).
        let _scale = crate::taskbar_scale::test_lock();
        let _guard = icon_test_lock().lock();
        let mut snapshot = ShellSnapshot::default();
        snapshot.panels.tasks = ["editor", "browser", "terminal"]
            .into_iter()
            .enumerate()
            .map(|(order_index, app)| TaskEntry {
                id: TaskEntryId::new(app),
                app_id: DesktopAppId::new(app),
                kind: TaskEntryKind::PinnedSlot { window: None },
                order_index,
            })
            .collect();
        let mut cache = TaskIconCache::default();
        let mut doc = FakeDoc::default();
        project_task_slots_async(&mut doc, PanelView::first(&snapshot), None, &mut cache).unwrap();
        let retained = Rc::clone(&cache.content.rows[&TaskEntryId::new("editor")]);
        let generation = cache.content.generation;

        doc = FakeDoc::default();
        snapshot.panels.revision += 1;
        project_task_slots_async(&mut doc, PanelView::first(&snapshot), None, &mut cache).unwrap();
        assert_eq!(cache.content.generation, generation);
        assert_eq!(doc.texts.len(), 0);
        assert_eq!(doc.images.len(), 0);
        assert_eq!(doc.visible.len(), 0);
        assert_eq!(doc.fills.len(), 0);
        assert_eq!(doc.sizes.len(), 0);
        assert_eq!(doc.positions.len(), 0);

        snapshot.panels.tasks.swap(0, 1);
        project_task_slots_async(&mut doc, PanelView::first(&snapshot), None, &mut cache).unwrap();
        assert_ne!(cache.content.generation, generation);
        assert!(Rc::ptr_eq(
            &retained,
            &cache.applied.as_ref().unwrap().slots[1]
                .as_ref()
                .unwrap()
                .row,
        ));
        assert_eq!(doc.texts.len(), 2);
        assert_eq!(doc.texts["task-slot-1-label"], "browser");
        assert_eq!(doc.texts["task-slot-2-label"], "editor");
        assert_eq!(doc.images, ["task-slot-1-icon", "task-slot-2-icon"]);
        assert_eq!(doc.visible.len(), 0);
        assert_eq!(doc.fills.len(), 0);
        assert_eq!(doc.sizes.len(), 0);

        let applied = cache.applied.as_mut().unwrap();
        applied.layout.loader_generation = Some(7);
        let px = applied.layout.icon_px[0];
        let image = IconRaster::from(sized_test_image("editor", px));
        assert!(!cache
            .apply_task_icon_result(&mut doc, 0, "editor", (px, px), 7, image.clone())
            .unwrap());
        assert!(!cache
            .apply_task_icon_result(&mut doc, 1, "editor", (px, px), 6, image.clone())
            .unwrap());
        assert!(cache
            .apply_task_icon_result(&mut doc, 1, "editor", (px, px), 7, image)
            .unwrap());
        assert_eq!(doc.images.len(), 3);
    }

    #[test]
    fn eight_slots_project_distinct_ids() {
        let mut ids = std::collections::HashSet::new();
        for index in 0..START_APP_SLOT_COUNT {
            ids.insert(format!("start-app-slot-{}", index + 1));
        }
        assert_eq!(ids.len(), 8);
    }

    #[test]
    fn task_progress_css_is_a_background_fill_behind_slot_content() {
        let css = include_str!("../../../../ui/shell/flamewm.css");
        let html = include_str!("../../../../ui/shell/panel.html");
        let rule = css
            .split('}')
            .find(|rule| rule.contains(".task-progress {"))
            .expect("task-progress rule");
        assert!(
            !rule.contains("z-index"),
            "the shell CSS compiler has no stacking token"
        );
        assert!(rule.contains("height:100%"), "fill spans the slot height");
        assert!(
            rule.contains("var(--accent-soft)"),
            "fill uses the accent tint token"
        );
        assert!(!rule.contains("bottom:"), "the old bottom track is gone");
        let icon = css
            .split('}')
            .find(|rule| rule.contains(".task-slot-icon"))
            .expect("task-slot icon rule");
        assert!(
            icon.contains("position:relative"),
            "icon paints above the fill"
        );
        for index in 1..=8 {
            let fill = html
                .find(&format!("id=\"task-slot-{index}-progress\""))
                .expect("fill node");
            let icon = html
                .find(&format!("id=\"task-slot-{index}-icon\""))
                .expect("icon node");
            assert!(fill < icon, "fill precedes icon in tree order");
        }
    }

    #[test]
    fn task_progress_is_slot_identity_bound_scaled_and_cleared() {
        let _scale = crate::taskbar_scale::test_lock();
        crate::taskbar_scale::set_factor(1.0);
        let id = flamewm_api::TaskEntryId::new("win:7:1");
        let entry = flamewm_api::panels::TaskProgressEntry {
            task_id: id.clone(),
            progress: flamewm_api::panels::TaskProgress::new(50).unwrap(),
        };
        let mut doc = FakeDoc::default();
        crate::projection::project_task_progress(
            &mut doc,
            "task-slot-1-progress",
            Some(&id),
            &[entry],
        )
        .unwrap();
        assert_eq!(doc.visible.get("task-slot-1-progress"), Some(&true));
        let inner = crate::taskbar_scale::inner_node_height(1.0);
        assert_eq!(doc.sizes.get("task-slot-1-progress"), Some(&(21.0, inner)));

        crate::projection::project_task_progress(&mut doc, "task-slot-1-progress", None, &[])
            .unwrap();
        assert_eq!(doc.visible.get("task-slot-1-progress"), Some(&false));
        assert_eq!(doc.sizes.get("task-slot-1-progress"), Some(&(0.0, inner)));
        assert_eq!(doc.visible.get("task-slot-2-progress"), None);
    }

    #[test]
    fn window_app_id_change_invalidates_task_cells() {
        use flamewm_api::window::{WindowSnapshot, WindowState};
        use flamewm_api::{DesktopAppId, OutputId, Rect, WindowRef, WorkspaceRef};
        let window = |app: &str| WindowSnapshot {
            reference: WindowRef::new(1, 1),
            title: String::new(),
            app_id: DesktopAppId::new(app),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state: WindowState::Normal,
            sticky: false,
            focused: false,
            workspace: WorkspaceRef {
                index: 0,
                revision: 1,
            },
            output: OutputId::new("A"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        };
        let before = window("steam");
        let after = window("firefox");
        // A late app id is a window identity change, not geometry: it must
        // invalidate both the content delta and the retained task-cells key.
        assert!(!same_window(&before, &after));
        let mut snapshot = ShellSnapshot {
            windows: vec![before],
            ..ShellSnapshot::default()
        };
        let key = TaskCellsKey::capture(&snapshot, &[], None);
        snapshot.windows = vec![after];
        assert!(!key.matches(&snapshot, &[], None));
    }

    #[test]
    fn all_screens_listing_adds_other_output_window_with_marker() {
        use flamewm_api::panels::{PanelsSnapshot, TaskEntry, TaskEntryKind};
        use flamewm_api::window::{WindowSnapshot, WindowState};
        use flamewm_api::{DesktopAppId, OutputId, Rect, TaskEntryId, WindowRef, WorkspaceRef};
        let window = WindowRef::new(2, 1);
        let windows = vec![WindowSnapshot {
            reference: window,
            title: String::new(),
            app_id: DesktopAppId::new("term"),
            outer_geometry: Rect::new(0, 0, 10, 10),
            restore_geometry: Rect::new(0, 0, 10, 10),
            state: WindowState::Normal,
            sticky: false,
            focused: false,
            workspace: WorkspaceRef {
                index: 0,
                revision: 1,
            },
            output: OutputId::new("B"),
            state_generation: 1,
            unresponsive: false,
            skip_taskbar: false,
            attention: false,
        }];
        let panels = PanelsSnapshot {
            revision: 1,
            panels: Vec::new(),
            tasks: vec![TaskEntry {
                id: TaskEntryId::window(window),
                app_id: DesktopAppId::new("term"),
                kind: TaskEntryKind::Window { window },
                order_index: 0,
            }],
            pinned_apps: Vec::new(),
        };
        let panel_a = OutputId::new("A");
        // Flag off: panel A's listing filters to its own output, so the window on B is absent.
        let off = flamewm_shell_core::task_visual_states_on_output_and_workspace(
            &panels,
            &windows,
            &[],
            Some(&panel_a),
            None,
        );
        assert!(off.is_empty());
        // Flag on: the listing has no output filter, so the window appears on panel A.
        let mut on = flamewm_shell_core::task_visual_states_on_output_and_workspace(
            &panels,
            &windows,
            &[],
            None,
            None,
        );
        assert_eq!(on.len(), 1);
        assert!(on_other_output(on[0].window, &windows, Some(&panel_a)));
        assert!(!on_other_output(
            on[0].window,
            &windows,
            Some(&OutputId::new("B"))
        ));
        assert_eq!(task_row_line(&on[0], true), Some(TASK_LINE_IDLE));
        // A focused row on another output keeps the focus flag and still takes the marker.
        on[0].focused = true;
        assert_eq!(task_row_line(&on[0], true), Some(TASK_LINE_IDLE));
        assert_eq!(task_row_line(&on[0], false), None);
    }
}
