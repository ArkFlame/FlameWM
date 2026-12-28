//! Desktop sticky-note owner: note state, persistence debounce, visual
//! projection, text edit, move/resize gestures and sticky menu actions.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use flamewm_api::{OutputId, Point, Rect};
use flamewm_desktop_core::sticky::{
    ResizeCorner, StickyNote, StickyNoteStore, move_rect, resize_rect,
};
use flamewm_desktop_core::sticky_persistence;
use flamewm_profiler::CounterPoint;
use flamewm_reactor::{Reactor, WakeDeadline};
use flamewm_ui_x11::{PointerButton, UiActionEvent, UiActionPhase, UiColor, UiDocumentAccess};

use crate::entry::projection;
use crate::entry::{
    DesktopState, MenuKind, MenuState, context_secondary_counter, hide_confirm, hide_menus,
    pointer_button, pointer_on_output, selected_menu_id, sync_menu,
};

/// Slot-id cache: one owner for the node ids of each sticky slot.
mod ids {
    use crate::entry::projection;

    pub(super) const STICKY_SLOTS: usize = projection::STICKY_SLOT_COUNT;
    pub(super) const RESIZE_CORNERS: [&str; 4] = ["nw", "ne", "sw", "se"];

    /// Node ids one sticky slot owns, formatted once per process. Each visible note used to rebuild
    /// six ids (plus one per resize corner) on every sync.
    pub(super) struct StickySlotIds {
        pub(super) note: String,
        pub(super) text: String,
        pub(super) drag: String,
        pub(super) resize: [String; RESIZE_CORNERS.len()],
    }

    impl StickySlotIds {
        pub(super) fn new(number: usize) -> Self {
            Self {
                note: format!("sticky-{number}"),
                text: format!("sticky-{number}-text"),
                drag: format!("sticky-{number}-drag"),
                resize: RESIZE_CORNERS.map(|corner| format!("sticky-{number}-resize-{corner}")),
            }
        }
    }

    /// Cached ids for one sticky slot; callers pass the 1-based slot number.
    pub(super) fn sticky_ids(number: usize) -> &'static StickySlotIds {
        static IDS: std::sync::OnceLock<Box<[StickySlotIds; STICKY_SLOTS]>> =
            std::sync::OnceLock::new();
        &IDS.get_or_init(|| Box::new(std::array::from_fn(|slot| StickySlotIds::new(slot + 1))))
            [number - 1]
    }
}
use ids::*;
/// Coalesced save delay: every mutation within this window shares one write.
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(500);
/// Upper bound for the exponential retry delay after failed saves.
const PERSIST_RETRY_CAP: Duration = Duration::from_secs(30);

fn sticky_edit_counter() -> &'static CounterPoint {
    cached!(CounterPoint, "desktop.sticky.edit")
}

fn sticky_move_counter() -> &'static CounterPoint {
    cached!(CounterPoint, "desktop.sticky.move")
}

fn sticky_resize_counter() -> &'static CounterPoint {
    cached!(CounterPoint, "desktop.sticky.resize")
}

fn sticky_persist_counter() -> &'static CounterPoint {
    cached!(CounterPoint, "desktop.sticky.persist")
}

/// All sticky-note state owned by the desktop process.
pub(crate) struct StickyState {
    pub(crate) store: StickyNoteStore,
    path: PathBuf,
    pub(crate) notes_enabled: bool,
    edit: Option<StickyEdit>,
    gesture: Option<StickyGesture>,
    /// Latest gesture-motion pointer; previewed once per flush, not per input event.
    pending_pointer: Option<(f32, f32)>,
    persist_pending: bool,
    persist_armed: bool,
    persist_due: Option<Instant>,
    /// Consecutive failed saves; drives the retry backoff and resets on success.
    persist_failures: u32,
    /// Slots whose nodes were last shown, so an emptied slot is cleared exactly once.
    shown: [bool; STICKY_SLOTS],
    /// Inputs of the last projection; an equal key skips every document write.
    projected: Option<StickyProjection>,
    /// Reactor wake deadline; set to `persist_due` while a save is armed.
    wake: WakeDeadline,
}

impl StickyState {
    pub(crate) fn new(store: StickyNoteStore, path: PathBuf, notes_enabled: bool) -> Self {
        Self {
            store,
            path,
            notes_enabled,
            edit: None,
            gesture: None,
            pending_pointer: None,
            persist_pending: false,
            persist_armed: false,
            persist_due: None,
            persist_failures: 0,
            shown: [true; STICKY_SLOTS],
            projected: None,
            wake: WakeDeadline::default(),
        }
    }

    /// Marks a save pending and publishes its due time to the reactor wake deadline,
    /// so dispatch wakes exactly when the coalesced save is due.
    fn arm_persist(&mut self, now: Instant) {
        self.arm_persist_after(now, PERSIST_DEBOUNCE);
    }

    fn arm_persist_after(&mut self, now: Instant, delay: Duration) {
        self.persist_pending = true;
        if !self.persist_armed {
            self.persist_armed = true;
            let due = now + delay;
            self.persist_due = Some(due);
            self.wake.set(Some(due));
        }
    }

    /// Clears every armed save after a synchronous write already committed the store.
    fn mark_persisted(&mut self) {
        self.persist_pending = false;
        self.persist_armed = false;
        self.persist_due = None;
        self.wake.set(None);
    }

    /// Clears the armed save when it is due at `now`; returns whether it should run.
    fn take_due(&mut self, now: Instant) -> bool {
        match self.persist_due {
            Some(due) if now >= due => {
                self.persist_due = None;
                self.persist_pending = false;
                self.persist_armed = false;
                self.wake.set(None);
                true
            }
            _ => false,
        }
    }

    /// Re-arms a save whose write failed. The retry delay doubles per consecutive
    /// failure from `PERSIST_DEBOUNCE` up to `PERSIST_RETRY_CAP`, so a persistent failure
    /// cannot spin and does not retry at a fixed rate forever.
    fn persist_failed(&mut self, now: Instant) {
        self.persist_failures = self.persist_failures.saturating_add(1);
        let shift = (self.persist_failures - 1).min(16);
        let delay = PERSIST_DEBOUNCE
            .saturating_mul(1u32 << shift)
            .min(PERSIST_RETRY_CAP);
        self.arm_persist_after(now, delay);
    }

    fn commit_rect(&mut self, note_id: &str, rect: Rect, now: Instant) -> bool {
        if !self.store.set_rect(note_id, rect) {
            return false;
        }
        self.arm_persist(now);
        true
    }
}

#[derive(Clone)]
struct StickyEdit {
    note_id: String,
    buffer: String,
}

/// Inputs of the last sticky projection: the visible note set as drawn, the enabled gates, the
/// gesture preview and the active edit buffer. An equal key means the document already shows this
/// state, so a sync caused by an unrelated change writes nothing and formats no node id.
struct StickyProjection {
    show_any: bool,
    notes: Vec<StickyProjectionNote>,
    preview: Option<Rect>,
    editing: Option<(String, String)>,
}

struct StickyProjectionNote {
    id: String,
    rect: Rect,
    text: String,
    background: (u8, u8, u8),
    foreground: (u8, u8, u8),
    text_size: u8,
    bold: bool,
}

impl StickyProjection {
    /// Borrowed comparison against the live notes, so an unchanged sync allocates nothing.
    fn matches(
        &self,
        visible: &[&StickyNote],
        show_any: bool,
        preview: Option<Rect>,
        editing: Option<(&str, &str)>,
    ) -> bool {
        self.show_any == show_any
            && self.preview == preview
            && self
                .editing
                .as_ref()
                .map(|(id, buffer)| (id.as_str(), buffer.as_str()))
                == editing
            && self.notes.len() == visible.len()
            && self.notes.iter().zip(visible).all(|(stored, note)| {
                stored.id == note.id
                    && stored.rect == note.rect
                    && stored.text == note.text
                    && stored.background
                        == (
                            note.background.red,
                            note.background.green,
                            note.background.blue,
                        )
                    && stored.foreground
                        == (
                            note.foreground.red,
                            note.foreground.green,
                            note.foreground.blue,
                        )
                    && stored.text_size == note.text_size
                    && stored.bold == note.bold
            })
    }

    fn capture(
        visible: &[&StickyNote],
        show_any: bool,
        preview: Option<Rect>,
        editing: Option<(&str, &str)>,
    ) -> Self {
        Self {
            show_any,
            notes: visible
                .iter()
                .map(|note| StickyProjectionNote {
                    id: note.id.clone(),
                    rect: note.rect,
                    text: note.text.clone(),
                    background: (
                        note.background.red,
                        note.background.green,
                        note.background.blue,
                    ),
                    foreground: (
                        note.foreground.red,
                        note.foreground.green,
                        note.foreground.blue,
                    ),
                    text_size: note.text_size,
                    bold: note.bold,
                })
                .collect(),
            preview,
            editing: editing.map(|(id, buffer)| (id.to_owned(), buffer.to_owned())),
        }
    }
}

#[derive(Clone)]
struct StickyGesture {
    note_id: String,
    mode: StickyGestureMode,
    start_x: f32,
    start_y: f32,
    original: Rect,
    /// Set once the pointer has moved past `STICKY_DRAG_THRESHOLD_PX`.
    moved: bool,
    /// Move target shown as an outline; the note store remains at `original` until release.
    preview: Option<Rect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StickyGestureMode {
    Move,
    Resize(ResizeCorner),
}

/// Gives sticky state its own reactor wake slot. No timer is registered: while nothing is
/// pending the slot stays unset and the reactor blocks indefinitely, and a pending save wakes it
/// at its due time. An owned slot keeps a cleared or re-armed save from overwriting another
/// owner's deadline in the shared slot.
pub(crate) fn attach_persist_wake(state: &mut StickyState, reactor: &mut Reactor) {
    state.wake = reactor.owned_wake_deadline();
}

pub(crate) fn poll_persist(
    _document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    if state.sticky.persist_pending && !state.sticky.persist_armed {
        state.sticky.arm_persist(Instant::now());
    }
    Ok(())
}

pub(crate) fn flush_persist_if_due(
    _document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // Only a pending or armed save can be due; the common turn then pays no clock read.
    if !state.sticky.persist_pending && state.sticky.persist_due.is_none() {
        return Ok(());
    }
    let now = Instant::now();
    if !state.sticky.take_due(now) {
        return Ok(());
    }
    let result = persist(state);
    match result {
        Ok(()) => state.sticky.persist_failures = 0,
        Err(_) => state.sticky.persist_failed(now),
    }
    result
}

/// Serializes on the UI turn and queues the write: the fsync runs on the save worker, never here.
/// A failed write is logged by the worker, so this only reports a refused (oversized) store.
fn persist(state: &mut DesktopState) -> Result<(), String> {
    sticky_persist_counter().increment();
    let text = sticky_persistence::serialized_for_save(&state.sticky.store)
        .map_err(|error| format!("{error:?}"))?;
    let path = state.sticky.path.clone();
    let job_path = path.clone();
    flamewm_api::disk_io::submit(
        path,
        "sticky state",
        Box::new(move || sticky_persistence::write_serialized(&job_path, &text)),
    );
    Ok(())
}

fn schedule_persist(state: &mut DesktopState) {
    state.sticky.arm_persist(Instant::now());
}

/// Pulls every persisted note inside the current output grid's work area. Notes are always
/// created on the `default` output and move/resize gestures clamp against `state.grid`, so this
/// uses that same work area and is idempotent: a clamped note no longer differs, so it cannot
/// oscillate between two clamps.
pub(crate) fn clamp_notes_to_work_area(state: &mut DesktopState) {
    let work_area = state.grid.work_area;
    let clamped: Vec<(String, Rect)> = state
        .sticky
        .store
        .notes()
        .iter()
        .filter_map(|note| {
            // Clamp the rect alone: `clamp_to_work_area` only assigns `rect.clamp_inside`, and
            // cloning the whole note copied its text just to compare one rect.
            let clamped = note.rect.clamp_inside(work_area);
            (clamped != note.rect).then(|| (note.id.clone(), clamped))
        })
        .collect();
    if clamped.is_empty() {
        return;
    }
    for (id, rect) in clamped {
        state.sticky.store.set_rect(&id, rect);
    }
    state.sticky.projected = None;
    schedule_persist(state);
}

/// Queues the pending save now (move and resize commits). Queued writes to one file run in order,
/// so a newer save cannot be overwritten by an older queued one. Shutdown waits for the queue.
pub(crate) fn flush_now(state: &mut DesktopState) {
    if !state.sticky.persist_pending {
        return;
    }
    match persist(state) {
        // Clear the armed save too, or the debounce timer rewrites the same file once more.
        Ok(()) => state.sticky.mark_persisted(),
        Err(error) => flamewm_api::diag_eprintln!(
            "desktop: sticky notes flush failed: {error}; pending save kept"
        ),
    }
}

pub(crate) fn sync_sticky(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let visible: Vec<&StickyNote> = state
        .sticky
        .store
        .notes_for_workspace(state.workspace.active_index())
        .into_iter()
        .take(STICKY_SLOTS)
        .collect();
    let show_any =
        state.sticky.notes_enabled && state.sticky.store.enabled() && !visible.is_empty();
    let preview = state
        .sticky
        .gesture
        .as_ref()
        .filter(|gesture| {
            gesture.mode == StickyGestureMode::Move
                && gesture.moved
                && visible.iter().any(|note| note.id == gesture.note_id)
        })
        .and_then(|gesture| gesture.preview)
        .filter(|_| show_any);
    let editing = state
        .sticky
        .edit
        .as_ref()
        .map(|edit| (edit.note_id.as_str(), edit.buffer.as_str()));
    if state
        .sticky
        .projected
        .as_ref()
        .is_some_and(|projected| projected.matches(&visible, show_any, preview, editing))
    {
        return Ok(());
    }
    for slot in 0..STICKY_SLOTS {
        let number = slot + 1;
        let note = visible.get(slot).copied().filter(|_| show_any);
        if let Some(note) = note {
            let editing = state
                .sticky
                .edit
                .as_ref()
                .filter(|edit| edit.note_id == note.id)
                .map(|edit| edit.buffer.as_str());
            sync_sticky_slot(document, number, note, editing, true)?;
            state.sticky.shown[slot] = true;
        } else if state.sticky.shown[slot] {
            // Cleared exactly once per empty transition; idle flushes skip every write.
            hide_sticky_slot(document, number)?;
            state.sticky.shown[slot] = false;
        }
    }
    sync_sticky_move_preview(document, preview)?;
    state.sticky.projected = Some(StickyProjection::capture(
        &visible, show_any, preview, editing,
    ));
    Ok(())
}

/// Hides one sticky slot's note, text and its drag/resize handles.
fn hide_sticky_slot(document: &mut impl UiDocumentAccess, number: usize) -> Result<(), String> {
    let ids = sticky_ids(number);
    document.visible(&ids.note, false)?;
    document.text_ref(&ids.text, "")?;
    let _ = document.visible(&ids.drag, false);
    for id in &ids.resize {
        let _ = document.visible(id, false);
    }
    Ok(())
}

fn sync_sticky_slot(
    document: &mut impl UiDocumentAccess,
    number: usize,
    note: &StickyNote,
    editing: Option<&str>,
    visible: bool,
) -> Result<(), String> {
    let ids = sticky_ids(number);
    let id = ids.note.as_str();
    document.visible(id, visible)?;
    document.position(id, note.rect.x as f32, note.rect.y as f32)?;
    document.size(id, note.rect.width as f32, note.rect.height as f32)?;
    document.background(
        id,
        UiColor {
            r: note.background.red,
            g: note.background.green,
            b: note.background.blue,
            a: 255,
        },
    )?;
    let text_id = ids.text.as_str();
    match editing {
        Some(buffer) => document.text(text_id, projection::caret_text(buffer, true))?,
        None => document.text_ref(text_id, &note.text)?,
    }
    document.font_size(text_id, f32::from(note.text_size))?;
    document.font_weight(text_id, if note.bold { 700 } else { 400 })?;
    document.foreground(
        text_id,
        UiColor {
            r: note.foreground.red,
            g: note.foreground.green,
            b: note.foreground.blue,
            a: 255,
        },
    )?;
    document.visible(&ids.drag, visible)?;
    for id in &ids.resize {
        document.visible(id, visible)?;
    }
    Ok(())
}

fn sync_sticky_move_preview(
    document: &mut impl UiDocumentAccess,
    preview: Option<Rect>,
) -> Result<(), String> {
    let Some(rect) = preview else {
        return document.visible("sticky-move-preview", false);
    };
    document.visible("sticky-move-preview", true)?;
    document.position("sticky-move-preview", rect.x as f32, rect.y as f32)?;
    document.size("sticky-move-preview", rect.width as f32, rect.height as f32)
}

/// Edit and menu actions: one owner for note creation, edit commit/cancel and sticky menu actions.
mod edit_actions {
    use super::*;

    pub(crate) fn is_editing(state: &DesktopState) -> bool {
        state.sticky.edit.is_some()
    }

    pub(crate) fn commit_edit(state: &mut DesktopState) {
        commit_sticky_edit(&mut state.sticky);
    }

    fn commit_sticky_edit(sticky: &mut StickyState) {
        if sticky.edit.take().is_some() {
            sticky.arm_persist(Instant::now());
        }
    }

    /// Transient-cancel path: commits any active edit and drops an in-flight gesture.
    pub(crate) fn cancel_edit_and_gesture(sticky: &mut StickyState) {
        commit_sticky_edit(sticky);
        sticky.gesture = None;
        sticky.pending_pointer = None;
    }

    /// Creates a note at `anchor` on the active workspace, respecting the slot cap.
    pub(crate) fn create_note(state: &mut DesktopState, anchor: Point) {
        if state.sticky.store.enabled() {
            let workspace = state.workspace.active_index();
            let count = state.sticky.store.count_for_workspace(workspace);
            if count < STICKY_SLOTS {
                // Ids are `sticky-{workspace}-{n}` and the store rejects duplicates. Deriving n
                // from the count reused a surviving note's id after a delete, so the create was
                // silently dropped; take the first free suffix instead.
                let mut number = count + 1;
                let id = loop {
                    let candidate = format!("sticky-{workspace}-{number}");
                    if state.sticky.store.get(&candidate).is_none() {
                        break candidate;
                    }
                    number += 1;
                };
                if state.sticky.store.create(StickyNote::new(
                    id,
                    OutputId::new("default"),
                    workspace,
                    anchor.x,
                    anchor.y,
                )) {
                    schedule_persist(state);
                }
            }
        }
    }

    /// Applies a sticky menu action (delete, colour preset, bold) to the selected note.
    pub(crate) fn apply_menu_action(action: &str, state: &mut DesktopState) -> Result<(), String> {
        match action {
            "sticky.menu.delete" => {
                let note_id = selected_menu_id(state).or_else(|| {
                    state
                        .sticky
                        .store
                        .notes()
                        .first()
                        .map(|note| note.id.clone())
                });
                if let Some(note_id) = note_id {
                    state.sticky.store.remove(&note_id);
                    if state
                        .sticky
                        .edit
                        .as_ref()
                        .is_some_and(|edit| edit.note_id == note_id)
                    {
                        state.sticky.edit = None;
                    }
                    persist(state)?;
                }
            }
            "sticky.menu.yellow" | "sticky.menu.green" | "sticky.menu.pink"
            | "sticky.menu.blue" => {
                let preset = match action {
                    "sticky.menu.yellow" => 0,
                    "sticky.menu.green" => 1,
                    "sticky.menu.pink" => 2,
                    _ => 3,
                };
                if let Some(note_id) = selected_menu_id(state) {
                    state.sticky.store.set_color(&note_id, preset);
                    schedule_persist(state);
                }
            }
            "sticky.menu.bold" => {
                if let Some(note_id) = selected_menu_id(state) {
                    state.sticky.store.toggle_bold(&note_id);
                    schedule_persist(state);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
pub(crate) use edit_actions::*;

pub(crate) fn handle_text_input(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    if state.sticky.edit.is_none() {
        return Ok(());
    }
    if action.text.as_deref() == Some("") {
        state.sticky.edit = None;
        return sync_sticky(document, state);
    }
    let Some(text) = action.text.as_deref() else {
        return Ok(());
    };
    let Some(edit) = state.sticky.edit.as_mut() else {
        return Ok(());
    };
    if text == "\u{8}" || text == "\u{7f}" {
        edit.buffer.pop();
    } else {
        // The state file is hex encoded (2 bytes per byte) and read back through a 256 KiB
        // bound; an unbounded paste would make the whole store unreadable (and quarantined) at
        // the next login.
        const MAX_NOTE_TEXT_BYTES: usize = 8 * 1024;
        let mut room = MAX_NOTE_TEXT_BYTES.saturating_sub(edit.buffer.len());
        for ch in text.chars().filter(|ch| *ch == '\n' || !ch.is_control()) {
            if ch.len_utf8() > room {
                break;
            }
            room -= ch.len_utf8();
            edit.buffer.push(ch);
        }
    }
    // Mirror the buffer into the store without copying it: `store` and `edit` are disjoint
    // fields of the sticky state, so the borrow of the edit stays valid.
    if let Some(edit) = state.sticky.edit.as_ref() {
        state
            .sticky
            .store
            .set_text(&edit.note_id, edit.buffer.as_str());
    }
    sticky_edit_counter().increment();
    schedule_persist(state);
    sync_sticky(document, state)
}

/// Routes every `sticky.*` UI action from the desktop event loop.
pub(crate) fn handle_action(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // A root-level outline can become the hit target once it leaves the note. Keep the active move
    // bound to its press-time note instead of letting hit testing retarget the gesture.
    if owns_active_move_event(action, &state.sticky) {
        return handle_move_action(action, document, state);
    }
    // Sticky Secondary opens the sticky context menu for the exact note under
    // the pointer. It routes BEFORE the generic primary dispatch below;
    // otherwise the generic branch shadows it and it is unreachable.
    if action.phase == UiActionPhase::Release && pointer_button(action) == PointerButton::Secondary
    {
        return open_context_menu(action, document, state);
    }
    if action.action == "sticky.move" || action.action == "sticky.menu.surface" {
        return Ok(());
    }
    handle_slot(action, document, state)
}

pub(crate) fn owns_active_move_event(action: &UiActionEvent, sticky: &StickyState) -> bool {
    sticky
        .gesture
        .as_ref()
        .is_some_and(|gesture| gesture.mode == StickyGestureMode::Move)
        && (action.phase == UiActionPhase::Motion
            || (action.phase == UiActionPhase::Release
                && pointer_button(action) == PointerButton::Primary))
}

fn handle_move_action(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // Motion only stages the pointer; the flush turn previews and repaints once.
    if action.phase == UiActionPhase::Motion {
        if state.sticky.gesture.is_some() {
            state.sticky.pending_pointer = Some((action.x, action.y));
        }
        return Ok(());
    }
    state.sticky.pending_pointer = None;
    let (preview, committed) = apply_move_event(&mut state.sticky, action, state.grid.work_area);
    if committed {
        sticky_move_counter().increment();
        flush_now(state);
    } else if preview.is_some() {
        sticky_move_counter().increment();
    }
    sync_sticky(document, state)
}

/// Applies the latest coalesced sticky move or resize pointer once per flush.
pub(crate) fn apply_pending_gesture(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let work_area = state.grid.work_area;
    let Some((x, y)) = state.sticky.pending_pointer.take() else {
        return Ok(());
    };
    let outcome = {
        let Some(gesture) = state.sticky.gesture.as_mut() else {
            return Ok(());
        };
        match gesture.mode {
            StickyGestureMode::Move => {
                let before = gesture.preview;
                let preview = update_move_preview(gesture, x, y, work_area);
                if preview.is_some() && gesture.preview != before {
                    Some(None)
                } else {
                    None
                }
            }
            StickyGestureMode::Resize(corner) => Some(Some((
                gesture.note_id.clone(),
                resize_rect(
                    gesture.original,
                    corner,
                    (x - gesture.start_x) as i32,
                    (y - gesture.start_y) as i32,
                    work_area,
                ),
            ))),
        }
    };
    match outcome {
        None => Ok(()),
        Some(None) => {
            sticky_move_counter().increment();
            sync_sticky(document, state)
        }
        Some(Some((note_id, rect))) => {
            state.sticky.store.set_rect(&note_id, rect);
            sticky_resize_counter().increment();
            sync_sticky(document, state)
        }
    }
}

fn apply_move_event(
    sticky: &mut StickyState,
    action: &UiActionEvent,
    work_area: Rect,
) -> (Option<Rect>, bool) {
    let preview = sticky
        .gesture
        .as_mut()
        .filter(|gesture| gesture.mode == StickyGestureMode::Move)
        .and_then(|gesture| update_move_preview(gesture, action.x, action.y, work_area));
    if action.phase != UiActionPhase::Release {
        return (preview, false);
    }
    let committed = sticky
        .gesture
        .take()
        .and_then(|gesture| {
            committed_move(&gesture)
                .map(|rect| sticky.commit_rect(&gesture.note_id, rect, Instant::now()))
        })
        .unwrap_or(false);
    (preview, committed)
}

fn slot_note(state: &DesktopState, action: &UiActionEvent) -> Option<StickyNote> {
    let position = slot_number(&action.action)?.checked_sub(1)?;
    // Clone only the note under the pointer; cloning the whole visible list copied every
    // note's text for one lookup.
    state
        .sticky
        .store
        .notes_for_workspace(state.workspace.active_index())
        .into_iter()
        .take(STICKY_SLOTS)
        .nth(position)
        .cloned()
}

fn open_context_menu(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some(note) = slot_note(state, action) else {
        return Ok(());
    };
    context_secondary_counter().increment();
    let (output, anchor) = pointer_on_output(state, action.x, action.y);
    state.menu = Some(MenuState {
        kind: MenuKind::Sticky,
        anchor,
        output,
        selected_id: Some(note.id),
    });
    state.pending_delete = None;
    hide_confirm(document, &mut state.menu_rects)?;
    sync_menu(document, state)
}

fn handle_slot(
    action: &UiActionEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    let Some(note) = slot_note(state, action) else {
        return Ok(());
    };
    let note_id = note.id;
    // Primary press on the note body (.move), drag overlay (.drag) or text
    // (.text) activates the edit buffer and records a pending move. The move
    // only starts once the pointer passes STICKY_DRAG_THRESHOLD_PX; a release
    // below the threshold is a plain click and keeps the edit active.
    if is_note_body_action(&action.action) {
        if pointer_button(action) != PointerButton::Primary {
            return Ok(());
        }
        match action.phase {
            UiActionPhase::Press => {
                hide_menus(document, state)?;
                state.menu = None;
                state.sticky.edit = Some(StickyEdit {
                    note_id: note_id.clone(),
                    buffer: note.text,
                });
                state.sticky.gesture = Some(StickyGesture {
                    note_id,
                    mode: StickyGestureMode::Move,
                    start_x: action.x,
                    start_y: action.y,
                    original: note.rect,
                    moved: false,
                    preview: None,
                });
                state.sticky.pending_pointer = None;
                sticky_edit_counter().increment();
                return sync_sticky(document, state);
            }
            UiActionPhase::Motion | UiActionPhase::Release => {
                return Ok(());
            }
            UiActionPhase::Hover => {}
        }
        return Ok(());
    }
    if action.action.contains(".resize-") {
        if pointer_button(action) != PointerButton::Primary {
            return Ok(());
        }
        let corner = if action.action.ends_with("-nw") {
            ResizeCorner::TopLeft
        } else if action.action.ends_with("-ne") {
            ResizeCorner::TopRight
        } else if action.action.ends_with("-sw") {
            ResizeCorner::BottomLeft
        } else {
            ResizeCorner::BottomRight
        };
        match action.phase {
            UiActionPhase::Press => {
                state.sticky.gesture = Some(StickyGesture {
                    note_id,
                    mode: StickyGestureMode::Resize(corner),
                    start_x: action.x,
                    start_y: action.y,
                    original: note.rect,
                    moved: false,
                    preview: None,
                });
                state.sticky.pending_pointer = None;
            }
            UiActionPhase::Motion => {
                // Coalesced: the flush turn applies the latest pointer once.
                if state
                    .sticky
                    .gesture
                    .as_ref()
                    .is_some_and(|gesture| gesture.note_id == note_id)
                {
                    state.sticky.pending_pointer = Some((action.x, action.y));
                }
            }
            UiActionPhase::Release => {
                state.sticky.pending_pointer = None;
                if let Some(gesture) = state
                    .sticky
                    .gesture
                    .as_ref()
                    .filter(|gesture| gesture.note_id == note_id)
                {
                    let rect = resize_rect(
                        gesture.original,
                        corner,
                        (action.x - gesture.start_x) as i32,
                        (action.y - gesture.start_y) as i32,
                        state.grid.work_area,
                    );
                    state.sticky.store.set_rect(&note_id, rect);
                    sticky_resize_counter().increment();
                    state.sticky.gesture = None;
                    state.sticky.arm_persist(Instant::now());
                    flush_now(state);
                    sync_sticky(document, state)?;
                }
            }
            UiActionPhase::Hover => {}
        }
        return Ok(());
    }
    Ok(())
}

fn slot_number(action: &str) -> Option<usize> {
    action
        .strip_prefix("sticky.")
        .and_then(|rest| rest.split('.').next())
        .and_then(|number| number.parse::<usize>().ok())
}

/// Gesture math: one owner for the drag threshold, preview target and release commit test.
mod gesture_math {
    use flamewm_api::Rect;

    use super::{StickyGesture, StickyGestureMode, move_rect};

    /// Pointer travel (logical px) before a note press becomes a move.
    pub(super) const STICKY_DRAG_THRESHOLD_PX: f32 = 5.0;

    pub(super) fn update_move_preview(
        gesture: &mut StickyGesture,
        x: f32,
        y: f32,
        work_area: Rect,
    ) -> Option<Rect> {
        if gesture.mode != StickyGestureMode::Move {
            return None;
        }
        let dx = x - gesture.start_x;
        let dy = y - gesture.start_y;
        gesture.moved |= sticky_drag_exceeded(dx, dy);
        if !gesture.moved {
            return None;
        }
        let rect = move_rect(gesture.original, dx as i32, dy as i32, work_area);
        gesture.preview = Some(rect);
        Some(rect)
    }

    pub(super) fn committed_move(gesture: &StickyGesture) -> Option<Rect> {
        (gesture.mode == StickyGestureMode::Move && gesture.moved)
            .then_some(gesture.preview)
            .flatten()
    }

    pub(super) fn is_note_body_action(action: &str) -> bool {
        action.ends_with(".move") || action.ends_with(".drag") || action.ends_with(".text")
    }

    pub(super) fn sticky_drag_exceeded(dx: f32, dy: f32) -> bool {
        dx * dx + dy * dy >= STICKY_DRAG_THRESHOLD_PX * STICKY_DRAG_THRESHOLD_PX
    }
}
use gesture_math::*;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use flamewm_api::{OutputId, Rect};
    use flamewm_desktop_core::sticky::{StickyNote, StickyNoteStore};
    use flamewm_ui_x11::{UiActionEvent, UiActionPhase, test_support::RecordingUiDoc};

    use super::{
        PERSIST_DEBOUNCE, PERSIST_RETRY_CAP, StickyEdit, StickyGesture, StickyGestureMode,
        StickyProjection, StickyState, apply_move_event, cancel_edit_and_gesture,
        is_note_body_action, owns_active_move_event, sticky_drag_exceeded,
        sync_sticky_move_preview, sync_sticky_slot,
    };

    fn state() -> StickyState {
        StickyState::new(StickyNoteStore::default(), PathBuf::from("unused"), true)
    }

    fn armed() -> (StickyState, Instant) {
        let mut state = state();
        let now = Instant::now();
        state.arm_persist(now);
        (state, now)
    }

    #[test]
    fn idle_state_publishes_no_wake_deadline() {
        let state = state();
        assert_eq!(state.wake.get(), None);
        assert!(!state.persist_pending);
    }

    #[test]
    fn arming_publishes_the_due_time_immediately() {
        // A poll-only arming would leave the reactor blocked after an action.
        let mut state = state();
        let now = Instant::now();
        state.arm_persist(now);
        assert!(state.persist_pending);
        assert_eq!(state.wake.get(), Some(now + PERSIST_DEBOUNCE));
    }

    #[test]
    fn repeated_mutations_coalesce_onto_the_first_deadline() {
        let (mut state, now) = armed();
        state.arm_persist(now + Duration::from_millis(200));
        assert_eq!(state.wake.get(), Some(now + PERSIST_DEBOUNCE));
    }

    #[test]
    fn save_runs_only_once_due_and_clears_the_deadline() {
        let (mut state, now) = armed();
        assert!(!state.take_due(now + Duration::from_millis(499)));
        assert_eq!(state.wake.get(), Some(now + PERSIST_DEBOUNCE));
        assert!(state.take_due(now + PERSIST_DEBOUNCE));
        assert_eq!(state.wake.get(), None);
        assert!(!state.persist_pending);
        assert!(!state.take_due(now + PERSIST_DEBOUNCE * 2));
    }

    #[test]
    fn failed_save_keeps_a_retry_deadline() {
        let (mut state, now) = armed();
        assert!(state.take_due(now + PERSIST_DEBOUNCE));
        let failed_at = now + PERSIST_DEBOUNCE;
        state.persist_failed(failed_at);
        assert!(state.persist_pending);
        assert_eq!(state.wake.get(), Some(failed_at + PERSIST_DEBOUNCE));
        assert!(!state.take_due(failed_at));
        assert!(state.take_due(failed_at + PERSIST_DEBOUNCE));
    }

    #[test]
    fn repeated_failures_back_off_exponentially_up_to_the_cap() {
        let mut state = state();
        let mut now = Instant::now();
        state.arm_persist(now);
        let mut delays = Vec::new();
        for _ in 0..10 {
            now = state.persist_due.expect("armed");
            assert!(state.take_due(now));
            state.persist_failed(now);
            delays.push(state.persist_due.expect("re-armed") - now);
        }
        assert_eq!(delays[0], PERSIST_DEBOUNCE);
        assert_eq!(delays[1], PERSIST_DEBOUNCE * 2);
        assert_eq!(delays[2], PERSIST_DEBOUNCE * 4);
        assert_eq!(delays[9], PERSIST_RETRY_CAP);
        assert!(delays.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn successful_save_clears_the_deadline() {
        let (mut state, now) = armed();
        assert!(state.take_due(now + PERSIST_DEBOUNCE));
        assert_eq!(state.wake.get(), None);
        assert!(!state.persist_pending);
        assert!(!state.take_due(now + PERSIST_DEBOUNCE * 2));
    }

    #[test]
    fn mutation_after_a_save_arms_a_new_deadline() {
        let (mut state, now) = armed();
        assert!(state.take_due(now + PERSIST_DEBOUNCE));
        let later = now + Duration::from_secs(5);
        state.arm_persist(later);
        assert_eq!(state.wake.get(), Some(later + PERSIST_DEBOUNCE));
    }

    #[test]
    fn committed_move_updates_rect_and_arms_persistence() {
        let mut state = state();
        let note = StickyNote::new("note-1", OutputId::new("default"), 0, 10, 20);
        assert!(state.store.create(note.clone()));
        let rect = Rect::new(42, 60, note.rect.width, note.rect.height);
        let now = Instant::now();

        assert!(state.commit_rect(&note.id, rect, now));

        assert_eq!(state.store.get(&note.id).unwrap().rect, rect);
        assert!(state.persist_pending);
        assert_eq!(state.persist_due, Some(now + PERSIST_DEBOUNCE));
        assert_eq!(state.wake.get(), Some(now + PERSIST_DEBOUNCE));
    }

    #[test]
    fn click_below_threshold_stays_a_click() {
        assert!(!sticky_drag_exceeded(0.0, 0.0));
        assert!(!sticky_drag_exceeded(3.0, 3.0));
        assert!(!sticky_drag_exceeded(-4.9, 0.0));
    }

    #[test]
    fn movement_at_or_past_threshold_is_a_drag() {
        assert!(sticky_drag_exceeded(0.0, 5.0));
        assert!(sticky_drag_exceeded(-5.0, 0.0));
        assert!(sticky_drag_exceeded(3.0, 4.0));
    }

    #[test]
    fn move_preview_keeps_live_note_at_origin_until_release_commit() {
        let mut note = StickyNote::new("note-1", OutputId::new("default"), 0, 10, 20);
        note.text = "keep this here while dragging".to_owned();
        let original = note.rect;
        let work_area = Rect::new(0, 0, 800, 600);
        let mut sticky = state();
        assert!(sticky.store.create(note.clone()));
        sticky.gesture = Some(StickyGesture {
            note_id: note.id.clone(),
            mode: StickyGestureMode::Move,
            start_x: 10.0,
            start_y: 20.0,
            original,
            moved: false,
            preview: None,
        });
        let mut motion = UiActionEvent {
            action: "sticky.1.move".to_owned(),
            phase: UiActionPhase::Motion,
            inside: true,
            button: 1,
            modifiers: 0,
            x: 13.0,
            y: 23.0,
            text: None,
        };

        assert_eq!(
            apply_move_event(&mut sticky, &motion, work_area),
            (None, false)
        );
        assert_eq!(sticky.store.get(&note.id).unwrap().rect, original);
        assert!(!sticky.persist_pending);

        motion.x = 42.0;
        motion.y = 60.0;
        let (preview, committed) = apply_move_event(&mut sticky, &motion, work_area);
        let preview = preview.expect("threshold-crossing motion starts outline preview");
        assert!(!committed);
        assert_eq!(preview, Rect::new(42, 60, original.width, original.height));
        assert_eq!(sticky.store.get(&note.id).unwrap().rect, original);

        let mut document = RecordingUiDoc::default();
        let live_note = sticky.store.get(&note.id).unwrap();
        sync_sticky_slot(&mut document, 1, live_note, None, true).expect("project original note");
        sync_sticky_move_preview(&mut document, Some(preview)).expect("project move outline");
        assert_eq!(document.positions["sticky-1"], (10.0, 20.0));
        assert_eq!(document.sizes["sticky-1"], (190.0, 190.0));
        assert_eq!(
            document.texts["sticky-1-text"],
            "keep this here while dragging"
        );
        assert_eq!(document.positions["sticky-move-preview"], (42.0, 60.0));
        assert_eq!(document.sizes["sticky-move-preview"], (190.0, 190.0));
        assert!(document.visible["sticky-move-preview"]);

        motion.phase = UiActionPhase::Release;
        motion.x = 52.0;
        motion.y = 70.0;
        let final_rect = Rect::new(52, 70, original.width, original.height);
        let (release_preview, committed) = apply_move_event(&mut sticky, &motion, work_area);
        assert_eq!(release_preview, Some(final_rect));
        assert!(committed, "release commits the preview target");
        assert_eq!(sticky.store.get(&note.id).unwrap().rect, final_rect);
        assert!(sticky.persist_pending, "move release schedules persistence");
        assert_eq!(sticky.persist_due, sticky.wake.get());
        let committed_note = sticky.store.get(&note.id).expect("note remains stored");
        sync_sticky_slot(&mut document, 1, committed_note, None, true)
            .expect("project committed note");
        sync_sticky_move_preview(&mut document, None).expect("hide outline on release");
        assert_eq!(document.positions["sticky-1"], (52.0, 70.0));
        assert_eq!(
            document.texts["sticky-1-text"],
            "keep this here while dragging"
        );
        assert!(!document.visible["sticky-move-preview"]);
    }

    #[test]
    fn cancelling_move_discards_preview_and_keeps_the_note_at_its_origin() {
        let mut note = StickyNote::new("note-1", OutputId::new("default"), 0, 10, 20);
        note.text = "keep this note".to_owned();
        let original = note.rect;
        let preview = Rect::new(42, 60, original.width, original.height);
        let mut sticky = state();
        assert!(sticky.store.create(note.clone()));
        sticky.edit = Some(StickyEdit {
            note_id: note.id.clone(),
            buffer: "edited text".to_owned(),
        });
        sticky.gesture = Some(StickyGesture {
            note_id: note.id.clone(),
            mode: StickyGestureMode::Move,
            start_x: 10.0,
            start_y: 20.0,
            original,
            moved: true,
            preview: Some(preview),
        });

        cancel_edit_and_gesture(&mut sticky);

        assert!(sticky.gesture.is_none());
        assert!(sticky.edit.is_none());
        assert_eq!(sticky.store.get(&note.id).unwrap().rect, original);
        assert_eq!(sticky.store.get(&note.id).unwrap().text, "keep this note");
        assert!(sticky.persist_pending, "cancelling commits the active edit");
        let mut document = RecordingUiDoc::default();
        sync_sticky_move_preview(&mut document, None).expect("hide cancelled outline");
        assert!(!document.visible["sticky-move-preview"]);
    }

    #[test]
    fn active_move_remains_routed_when_hit_testing_leaves_the_note() {
        let mut state = state();
        state.gesture = Some(StickyGesture {
            note_id: "note-1".to_owned(),
            mode: StickyGestureMode::Move,
            start_x: 10.0,
            start_y: 20.0,
            original: Rect::new(10, 20, 190, 190),
            moved: true,
            preview: Some(Rect::new(42, 60, 190, 190)),
        });
        let motion = UiActionEvent {
            action: "desktop.surface".to_owned(),
            phase: UiActionPhase::Motion,
            inside: true,
            button: 1,
            modifiers: 0,
            x: 42.0,
            y: 60.0,
            text: None,
        };
        assert!(owns_active_move_event(&motion, &state));
        let mut press = motion.clone();
        press.phase = UiActionPhase::Press;
        assert!(!owns_active_move_event(&press, &state));
    }

    #[test]
    fn body_title_text_and_drag_actions_start_moves_but_controls_do_not() {
        assert!(is_note_body_action("sticky.1.move"));
        assert!(is_note_body_action("sticky.16.drag"));
        assert!(is_note_body_action("sticky.2.text"));
        assert!(!is_note_body_action("sticky.2.resize-se"));
        assert!(!is_note_body_action("sticky.2.menu"));
    }

    #[test]
    fn sticky_projection_key_tracks_notes_gates_preview_and_edit() {
        let note = StickyNote::new("n1", OutputId::new("default"), 0, 10, 20);
        let key = StickyProjection::capture(&[&note], true, None, Some(("n1", "hi")));
        assert!(key.matches(&[&note], true, None, Some(("n1", "hi"))));
        assert!(
            !key.matches(&[&note], true, None, Some(("n1", "hi!"))),
            "an edit buffer change must re-project the caret text"
        );
        assert!(
            !key.matches(&[&note], false, None, Some(("n1", "hi"))),
            "disabling notes must hide the slots"
        );
        assert!(
            !key.matches(
                &[&note],
                true,
                Some(Rect::new(1, 1, 190, 190)),
                Some(("n1", "hi"))
            ),
            "a move preview must repaint"
        );
        let moved = StickyNote::new("n1", OutputId::new("default"), 0, 11, 20);
        assert!(
            !key.matches(&[&moved], true, None, Some(("n1", "hi"))),
            "a changed rect must repaint"
        );
        let mut bold = StickyNote::new("n1", OutputId::new("default"), 0, 10, 20);
        bold.bold = true;
        assert!(
            !key.matches(&[&bold], true, None, Some(("n1", "hi"))),
            "a bold toggle must repaint"
        );
        assert!(
            !key.matches(&[&note, &moved], true, None, Some(("n1", "hi"))),
            "a note appearing must repaint"
        );
    }
}
