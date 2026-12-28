use super::drop_confirm;
use super::*;
use flamewm_conversion_core::conversion::Tool;
use flamewm_desktop_core::device_space::px_rect;
use flamewm_ui_x11::{DropPayload, UiDragAction, UiDragEvent};

std::thread_local! {
    /// Slot count of the open wheel, keyed by mode and selected file. Hover hit
    /// tests reuse it; opening the wheel or switching mode primes it from labels.
    static WHEEL_SLOT_CACHE: std::cell::RefCell<Option<(WheelMode, Option<PathBuf>, usize)>> =
        const { std::cell::RefCell::new(None) };
    /// Tools the open Tools wheel shows, captured with its labels. A click runs the tool under the
    /// segment the user saw, even when an encoder probe resolves between open and click.
    static WHEEL_TOOL_SNAPSHOT: std::cell::RefCell<Option<(PathBuf, Vec<Tool>)>> =
        const { std::cell::RefCell::new(None) };
    #[cfg(test)]
    static WHEEL_COUNT_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn cached_wheel_slot_count(mode: WheelMode, path: Option<&Path>) -> Option<usize> {
    WHEEL_SLOT_CACHE.with(|cache| {
        cache
            .borrow()
            .as_ref()
            .filter(|entry| entry.0 == mode && entry.1.as_deref() == path)
            .map(|(_, _, count)| *count)
    })
}

fn remember_wheel_slot_count(mode: WheelMode, path: Option<&Path>, count: usize) {
    WHEEL_SLOT_CACHE.with(|cache| {
        *cache.borrow_mut() = Some((mode, path.map(Path::to_path_buf), count));
    });
}

/// Desktop keyboard actions are delivered as typed key events, not `keyboard.input`
/// action strings. Suppress Delete in rename/sticky editors and modifier chords.
pub(crate) fn handle_desktop_key(
    key: &UiKeyEvent,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
) -> Result<(), String> {
    // Ctrl+V pastes files from the system clipboard into the Desktop folder.
    if key.phase == UiKeyPhase::Press
        && key.key.eq_ignore_ascii_case("v")
        && key.modifiers.len() == 1
        && key.modifiers.iter().any(|m| m.eq_ignore_ascii_case("ctrl"))
        && state.rename.is_none()
        && !sticky::is_editing(state)
        && !state.widgets.is_editing()
    {
        paste_clipboard_files(state.directory.clone());
        return Ok(());
    }
    // F2 starts inline rename of the sole selected item; Enter commits and Escape cancels through
    // the rename editor's existing paths.
    if key.phase == UiKeyPhase::Press
        && key.key == "F2"
        && key.modifiers.is_empty()
        && state.rename.is_none()
        && !sticky::is_editing(state)
        && !state.widgets.is_editing()
    {
        return match rename_target_for_f2(state) {
            Some(id) => open_rename_item(document, state, id),
            None => Ok(()),
        };
    }
    // Enter opens every selected item exactly like a double-click does. It only applies while the
    // desktop has keyboard focus, and never while an editor, menu or delete confirmation owns Enter.
    if key.phase == UiKeyPhase::Press
        && matches!(key.key.as_str(), "Return" | "KP_Enter")
        && key.modifiers.is_empty()
        && state.rename.is_none()
        && state.menu.is_none()
        && state.pending_delete.is_none()
        && state.menu_rects.is_empty()
        && !sticky::is_editing(state)
        && !state.widgets.is_editing()
    {
        // Resolved once in model order. Past the threshold, a confirm holds the batch until accepted.
        let items: Vec<(DesktopItemKind, PathBuf)> = state
            .model
            .items()
            .filter(|item| state.selection.selected().contains(&item.id))
            .map(|item| (item.kind, item.path.clone()))
            .collect();
        if items.len() > OPEN_BATCH_CONFIRM_THRESHOLD {
            state.pending_open_batch = Some(items);
            state.menu = None;
            hide_menus(document, state)?;
            return show_confirm(document, state);
        }
        return open_batch(state, items);
    }
    // Escape clears the desktop selection when nothing else is editing.
    if key.phase == UiKeyPhase::Press
        && key.key == "Escape"
        && key.modifiers.is_empty()
        && state.rename.is_none()
        && !sticky::is_editing(state)
        && !state.widgets.is_editing()
        && !state.selection.selected().is_empty()
    {
        state.selection.clear();
        return sync_selection_visuals(document, state);
    }
    if key.phase != UiKeyPhase::Press
        || key.key != "Delete"
        || !key.modifiers.is_empty()
        || state.rename.is_some()
        || sticky::is_editing(state)
        || state.widgets.is_editing()
    {
        return Ok(());
    }
    let paths = selected_deletable_paths(state);
    if paths.is_empty() {
        return Ok(());
    }
    state.pending_open_batch = None;
    state.pending_delete = Some(paths);
    state.menu = None;
    hide_menus(document, state)?;
    show_confirm(document, state)
}

/// Enter over more selected items than this asks for confirmation first (the file managers' usual
/// prompt threshold), so one keypress cannot start dozens of applications.
const OPEN_BATCH_CONFIRM_THRESHOLD: usize = 8;

/// True while a clipboard file read is on a worker thread. A read can hold for up to 30 s (INCR)
/// and up to 16 MiB, so a second Ctrl+V during it is dropped instead of stacking another worker.
static PASTE_IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Frees the paste slot when the worker ends, including on a panic or when the thread never starts.
struct PasteSlot;

impl Drop for PasteSlot {
    fn drop(&mut self) {
        PASTE_IN_FLIGHT.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Reads files from the system clipboard on a worker thread and copies or moves them into `directory`.
/// Cut sources are removed only after each copy succeeds; the desktop watcher shows the new entries.
/// The UI thread only spawns the worker; at most one read runs at a time.
pub(crate) fn paste_clipboard_files(directory: PathBuf) {
    if PASTE_IN_FLIGHT.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let slot = PasteSlot;
    let spawned = std::thread::Builder::new()
        .name("flamewm-paste".to_owned())
        .spawn(move || {
            let _slot = slot;
            let _ = flamewm_session_core::diagnostics::guard("desktop-paste", move || {
                let read = flamewm_clipboard::Clipboard::connect()
                    .and_then(|clipboard| clipboard.get_files());
                match read {
                    Ok(Some((paths, op))) => {
                        let cut = matches!(op, flamewm_clipboard::FileOp::Cut);
                        paste_paths_now(&directory, &paths, cut);
                    }
                    Ok(None) => {}
                    Err(error) => report_action_failure("read clipboard files", error),
                }
            });
        });
    if let Err(error) = spawned {
        report_action_failure("start paste", error.to_string());
    }
}

/// Copies or moves `paths` into `directory` on the calling (worker) thread, reporting each failure.
fn paste_paths_now(directory: &Path, paths: &[PathBuf], cut: bool) {
    for outcome in flamewm_desktop_core::paste::paste_into(directory, paths, cut) {
        match outcome {
            Ok(pasted) => {
                if let Some(warning) = pasted.warning {
                    flamewm_api::diag_eprintln!(
                        "desktop: paste file moved with a warning: {warning}"
                    );
                }
            }
            Err(error) => report_action_failure("paste file", error),
        }
    }
}

/// Files dropped from another application (XDND) land in the Desktop folder. A move request
/// (`DropAction::Move`) opens the Move/Copy/Cancel dialog and touches nothing until it is
/// answered; a copy runs at once on a worker; a link request is ignored.
pub(crate) fn handle_desktop_drag(
    drag: &UiDragEvent,
    state: &mut DesktopState,
) -> Result<(), String> {
    if let UiDragEvent::Drop {
        paths,
        action,
        payload: DropPayload::Uris,
        x,
        y,
    } = drag
        && !paths.is_empty()
    {
        let action = match action {
            UiDragAction::Copy => drop_confirm::DropAction::Copy,
            UiDragAction::Move => drop_confirm::DropAction::Move,
            UiDragAction::Link => drop_confirm::DropAction::Link,
        };
        let anchor = flamewm_api::Point::new(x.round() as i32, y.round() as i32);
        if let Err(error) = drop_dialog::on_drop(state, action, paths.clone(), anchor) {
            report_action_failure("start drop", error);
        }
    }
    Ok(())
}

pub(crate) fn wheel_bounds(state: &DesktopState) -> Option<Rect> {
    let menu = state
        .menu
        .as_ref()
        .filter(|menu| menu.kind == MenuKind::ConvertWheel)?;
    let grid = grid_for_output(state, &menu.output);
    let device = flamewm_ui_x11::device_scale();
    let size = scale_menu_px(convert_wheel::WHEEL_SIZE as i32, grid.entry_scale_percent);
    // The window is placed in logical px; pointer actions arrive in device px, so the hit bounds
    // are returned in device px.
    let logical = crate::entry::menus::menu_placement_logical(
        device,
        grid.work_area,
        menu.anchor,
        (size, size),
    );
    Some(px_rect(logical, device))
}

/// Maps a device-px point (pointer action) inside the wheel window into the css wheel space the
/// sector and hub tests use. The document is drawn at device x entry, so one css px is
/// `entry / 100` logical px, which is `entry / 100 * device` device px.
pub(crate) fn wheel_local(state: &DesktopState, bounds: Rect, x: f32, y: f32) -> (f32, f32) {
    let percent = state.menu.as_ref().map_or(100, |menu| {
        grid_for_output(state, &menu.output).entry_scale_percent
    });
    let device = flamewm_ui_x11::device_scale() as f32;
    (
        wheel_css_px((x - bounds.x as f32) / device, percent),
        wheel_css_px((y - bounds.y as f32) / device, percent),
    )
}

/// One logical-px offset inside the wheel window as css px at the entry (icon) percent.
pub(crate) fn wheel_css_px(logical: f32, entry_percent: u16) -> f32 {
    logical / (f32::from(entry_percent) / 100.0)
}

pub(crate) fn wheel_hit_at(state: &DesktopState, x: f32, y: f32) -> Option<usize> {
    let bounds = wheel_bounds(state)?;
    let (local_x, local_y) = wheel_local(state, bounds, x, y);
    let index = convert_wheel::sector_at(local_x, local_y)?;
    let path = state
        .menu
        .as_ref()?
        .selected_id
        .as_ref()
        .and_then(|id| state.model.items().find(|item| &item.id == id))
        .map(|item| &item.path)?;
    (index < wheel_slot_count(state.wheel_mode, Some(path))).then_some(index)
}

/// Number of live segments without building any label string; hover hit tests use this.
/// A new mode or file probes once; repeated hits reuse the count primed at open/mode switch.
pub(crate) fn wheel_slot_count(mode: WheelMode, path: Option<&Path>) -> usize {
    if let Some(count) = cached_wheel_slot_count(mode, path) {
        return count;
    }
    #[cfg(test)]
    WHEEL_COUNT_PROBES.with(|probes| probes.set(probes.get() + 1));
    let count = match (mode, path) {
        (WheelMode::Actions, _) => WheelAction::ALL.len(),
        (_, None) => 0,
        (WheelMode::Convert, Some(path)) => offered_formats(path).len(),
        (WheelMode::Tools, Some(path)) => offered_tools(path).len(),
    };
    remember_wheel_slot_count(mode, path, count);
    count
}

/// Labels for the eight segments of the current mode. Actions need no file.
pub(crate) fn wheel_slot_labels(mode: WheelMode, path: Option<&Path>) -> Vec<String> {
    match (mode, path) {
        (WheelMode::Actions, _) => WheelAction::ALL
            .iter()
            .map(|action| action.label().to_owned())
            .collect(),
        (_, None) => Vec::new(),
        (WheelMode::Convert, Some(path)) => offered_formats(path)
            .iter()
            .map(|format| format.to_ascii_uppercase())
            .collect(),
        (WheelMode::Tools, Some(path)) => offered_tools(path)
            .iter()
            .map(|tool| tool.label().to_owned())
            .collect(),
    }
}

pub(crate) fn set_wheel_slot_labels(
    document: &mut impl UiDocumentAccess,
    mode: WheelMode,
    path: Option<&Path>,
) -> Result<(), String> {
    let labels = match (mode, path) {
        (WheelMode::Tools, Some(path)) => {
            let tools = offered_tools(path);
            let labels: Vec<String> = tools.iter().map(|tool| tool.label().to_owned()).collect();
            WHEEL_TOOL_SNAPSHOT.with(|snapshot| {
                *snapshot.borrow_mut() = Some((path.to_path_buf(), tools));
            });
            labels
        }
        _ => wheel_slot_labels(mode, path),
    };
    // The labels already probed the providers; hover must not probe them again.
    remember_wheel_slot_count(mode, path, labels.len());
    for (slot, id) in convert_wheel::SLOT_IDS.iter().enumerate() {
        let label = labels.get(slot);
        document.visible(id, label.is_some())?;
        if let Some(label) = label {
            document.text_ref(id, label)?;
        }
    }
    Ok(())
}

pub(crate) fn wheel_path(state: &DesktopState) -> Option<PathBuf> {
    state
        .menu
        .as_ref()?
        .selected_id
        .as_ref()
        .and_then(|id| state.model.items().find(|item| &item.id == id))
        .map(|item| item.path.clone())
}

/// Switches the open wheel's mode: relabels every segment and clears the hover.
pub(crate) fn set_wheel_mode(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    mode: WheelMode,
) -> Result<(), String> {
    state.wheel_mode = mode;
    state.wheel_hover = None;
    document.visible("convert-wheel-highlight", false)?;
    let path = wheel_path(state);
    set_wheel_slot_labels(document, mode, path.as_deref())?;
    document.text_ref("convert-wheel-hub-text", mode.label())
}

/// Runs a Tools or Actions segment. Convert segments are handled by the caller.
pub(crate) fn run_wheel_slot(
    slot: usize,
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    mutation_dispatcher: Option<&Arc<MutationDispatcher>>,
) -> Result<(), String> {
    let Some(path) = wheel_path(state) else {
        return Ok(());
    };
    match state.wheel_mode {
        WheelMode::Convert => Ok(()),
        WheelMode::Tools => {
            // Labels and clicks must agree: use the list the labels were built from.
            let snapshot = WHEEL_TOOL_SNAPSHOT.with(|snapshot| {
                snapshot
                    .borrow()
                    .as_ref()
                    .filter(|(snapshot_path, _)| *snapshot_path == path)
                    .map(|(_, tools)| tools.clone())
            });
            let tools = snapshot.unwrap_or_else(|| offered_tools(&path));
            let Some(tool) = tools.get(slot).copied() else {
                return Ok(());
            };
            state.menu = None;
            sync_menu(document, state)?;
            // Tools write beside the source; the desktop picks up the new file
            // through its file watcher. The worker never touches UI state.
            let spawned = std::thread::Builder::new()
                .name("flamewm-tool".to_owned())
                .spawn(move || {
                    let _ = flamewm_session_core::diagnostics::guard("desktop-tool", move || {
                        if let Err(error) = run_tool(&path, tool) {
                            report_action_failure("file tool", error);
                        }
                    });
                });
            if let Err(error) = spawned {
                report_action_failure("start file tool", error.to_string());
            }
            Ok(())
        }
        WheelMode::Actions => {
            let Some(action) = WheelAction::ALL.get(slot).copied() else {
                return Ok(());
            };
            match action {
                WheelAction::Open => {
                    let selected = state
                        .menu
                        .as_ref()
                        .and_then(|menu| menu.selected_id.clone());
                    let index = state
                        .model
                        .items()
                        .position(|item| Some(&item.id) == selected.as_ref());
                    state.menu = None;
                    sync_menu(document, state)?;
                    if let Some(index) = index {
                        open_item(state, index)?;
                    }
                    Ok(())
                }
                WheelAction::Reveal => {
                    let parent = path.parent().map(Path::to_path_buf);
                    state.menu = None;
                    sync_menu(document, state)?;
                    if let Some(parent) = parent
                        && let Err(error) = flamewm_applications::open_directory(&parent)
                    {
                        report_action_failure("reveal item", format!("{error:?}"));
                    }
                    Ok(())
                }
                WheelAction::Rename => {
                    handle_menu_action("entry.rename", document, state, mutation_dispatcher)
                }
                WheelAction::Shortcut => {
                    handle_menu_action("entry.shortcut", document, state, mutation_dispatcher)
                }
                WheelAction::Trash => {
                    handle_menu_action("entry.delete", document, state, mutation_dispatcher)
                }
            }
        }
    }
}

pub(crate) fn update_wheel_hover(
    document: &mut impl UiDocumentAccess,
    state: &mut DesktopState,
    sector: Option<usize>,
) -> Result<(), String> {
    if state.wheel_hover == sector {
        return Ok(());
    }
    state.wheel_hover = sector;
    if let Some(index) = sector {
        let accent = accent_color(&state.settings);
        let accent_rgb = [accent.r, accent.g, accent.b];
        // The raster is a full 328x328 layer: upload it only when the sector or accent changed.
        if state.wheel_highlight != Some((index, accent_rgb)) {
            document.image_rgba8(
                "convert-wheel-highlight",
                RuntimeImage {
                    source: format!("convert-wheel-sector-{index}"),
                    width: convert_wheel::WHEEL_SIZE,
                    height: convert_wheel::WHEEL_SIZE,
                    pixels: convert_wheel::highlight_pixels(index, accent_rgb),
                },
            )?;
            state.wheel_highlight = Some((index, accent_rgb));
        }
        document.visible("convert-wheel-highlight", true)?;
    } else {
        // Drop the cached raster: a later reopen may target a rebuilt document.
        state.wheel_highlight = None;
        document.visible("convert-wheel-highlight", false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_ui_x11::test_support::RecordingUiDoc;

    fn reset_probes() {
        WHEEL_COUNT_PROBES.with(|probes| probes.set(0));
    }

    fn probes() -> usize {
        WHEEL_COUNT_PROBES.with(std::cell::Cell::get)
    }

    #[test]
    fn hover_after_mode_switch_reuses_the_labels_count() {
        let mut doc = RecordingUiDoc::default();
        let path = Path::new("/tmp/flamewm-wheel-mode.png");
        reset_probes();
        set_wheel_slot_labels(&mut doc, WheelMode::Convert, Some(path)).expect("open wheel");
        assert_eq!(probes(), 0, "opening computes the labels once");
        let convert = wheel_slot_count(WheelMode::Convert, Some(path));
        assert_eq!(wheel_slot_count(WheelMode::Convert, Some(path)), convert);
        assert_eq!(probes(), 0, "hover in the open mode uses the primed count");

        set_wheel_slot_labels(&mut doc, WheelMode::Tools, Some(path)).expect("mode switch");
        assert_eq!(probes(), 0, "mode switch primes from labels");
        let tools = wheel_slot_count(WheelMode::Tools, Some(path));
        assert_eq!(wheel_slot_count(WheelMode::Tools, Some(path)), tools);
        assert_eq!(probes(), 0, "hover after mode switch uses the primed count");
    }

    #[test]
    fn hover_after_path_change_probes_once_then_reuses() {
        let mut doc = RecordingUiDoc::default();
        let first = Path::new("/tmp/flamewm-wheel-a.png");
        let second = Path::new("/tmp/flamewm-wheel-b.mp4");
        reset_probes();
        set_wheel_slot_labels(&mut doc, WheelMode::Convert, Some(first)).expect("open wheel");
        assert_eq!(
            wheel_slot_count(WheelMode::Convert, Some(first)),
            wheel_slot_count(WheelMode::Convert, Some(first))
        );
        assert_eq!(probes(), 0, "first hover after open uses the primed count");

        assert_eq!(
            wheel_slot_count(WheelMode::Convert, Some(second)),
            wheel_slot_count(WheelMode::Convert, Some(second))
        );
        assert_eq!(probes(), 1, "a different file probes once, not per hover");

        assert_eq!(
            wheel_slot_count(WheelMode::Convert, Some(first)),
            wheel_slot_count(WheelMode::Convert, Some(first))
        );
        assert_eq!(probes(), 2, "switching back probes once, then reuses");
    }

    #[test]
    fn primed_count_matches_displayed_labels_for_every_mode() {
        let path = Path::new("/tmp/flamewm-wheel-value.png");
        for mode in [WheelMode::Convert, WheelMode::Tools, WheelMode::Actions] {
            let mut doc = RecordingUiDoc::default();
            set_wheel_slot_labels(&mut doc, mode, Some(path)).expect("prime from labels");
            assert_eq!(
                wheel_slot_count(mode, Some(path)),
                wheel_slot_labels(mode, Some(path)).len(),
                "{mode:?} cached count must equal displayed slots"
            );
        }
    }

    #[test]
    fn path_change_reprobes_a_real_count_after_stale_zero() {
        let stale = Path::new("/tmp/flamewm-wheel-stale.png");
        let fresh = Path::new("/tmp/flamewm-wheel-fresh.png");
        let real = wheel_slot_labels(WheelMode::Convert, Some(fresh)).len();
        assert!(real > 0, "png must offer at least one convert format");
        reset_probes();
        remember_wheel_slot_count(WheelMode::Convert, Some(stale), 0);
        assert_eq!(wheel_slot_count(WheelMode::Convert, Some(stale)), 0);
        assert_eq!(probes(), 0, "stale zero is cached for its own path");
        assert_eq!(wheel_slot_count(WheelMode::Convert, Some(fresh)), real);
        assert_eq!(probes(), 1, "changed path must replace the stale count");
    }
}
