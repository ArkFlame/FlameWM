//! Confirmation dialog for files dropped onto the desktop wallpaper.
//!
//! A Move drop opens the "Move to Desktop?" dialog and touches nothing until the user answers.
//! A Copy runs at once. The decision state is `DialogModel`, a pure state machine with tests.
//! `DropWindow` is the `DropdownMenu` popup that shows it, hosted the same way `menu_popup` hosts
//! the blank menu, so the WM keeps it above normal windows. Runs execute on a worker thread
//! (`DropJobs`) and report back through a wake descriptor that the desktop reactor watches.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use flamewm_api::settings::SettingsSnapshot;
use flamewm_api::{OutputId, Point, Rect};
use flamewm_desktop_core::paste::Pasted;
use flamewm_reactor::WakeDeadline;
use flamewm_ui_x11::{
    SurfaceConfig, SurfaceHandle, SurfaceInputMode, SurfaceRole, SurfaceRuntime, UiActionEvent,
    UiActionPhase, UiDocumentAccess, UiDocumentView, UiTemplate, decode_document,
};

use super::drop_confirm::{self, DropAction, DropChoice, DropPlan};
use super::menu_popup::popup_backdrop;
use super::output_layout::{grid_for_output, output_at_in};
use super::ui_contract;
use super::{DesktopState, projection};

/// A progress line appears only when a run is still going after this long.
pub(crate) const PROGRESS_DELAY: Duration = Duration::from_millis(300);
/// Failed files listed on the acknowledge page before "and N more".
const LISTED_ERRORS: usize = 3;
const ERROR_IDS: [&str; LISTED_ERRORS] = [
    "drop-confirm-error-0",
    "drop-confirm-error-1",
    "drop-confirm-error-2",
];
const KEYBOARD_INPUT: &str = "keyboard.input";

/// Compiled `ui/desktop/drop-confirm.html`, emitted by `build.rs`.
const DROP_CONFIRM_TEMPLATE: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/flamewm-desktop-drop-confirm.rwr"
));

/// A confirmed run: the sources and whether they move or copy into the desktop folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DropJob {
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) move_it: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Screen {
    #[default]
    Closed,
    /// "Move to Desktop?" waiting for an answer.
    Confirm(Vec<PathBuf>),
    /// Failed files, one line each, waiting for OK.
    Acknowledge(Vec<String>),
}

/// Runs in flight. Overlapping runs share one progress line and one count.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Progress {
    running: usize,
    count: usize,
    moving: bool,
    since: Instant,
    shown: bool,
}

/// What the popup shows right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Hidden,
    Confirm,
    Progress,
    Acknowledge,
}

/// Text and visibility of the popup for one state; the host projects it into the template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct View {
    pub(crate) page: Page,
    pub(crate) title: String,
    pub(crate) names: String,
    pub(crate) route: String,
    pub(crate) status: String,
    pub(crate) errors: Vec<String>,
    pub(crate) more: usize,
}

/// Decision state of the drop dialog. Pure: no X, no threads, no clock reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DialogModel {
    screen: Screen,
    progress: Option<Progress>,
    destination: PathBuf,
    home: PathBuf,
    /// Failure lines that arrived while another page was on screen. They show once the screen
    /// closes, so a confirmation is never replaced and an unread report is never dropped.
    held_failures: Vec<String>,
}

impl DialogModel {
    pub(crate) fn new(destination: PathBuf, home: PathBuf) -> Self {
        Self {
            screen: Screen::Closed,
            progress: None,
            destination,
            home,
            held_failures: Vec::new(),
        }
    }

    /// Opens the Move confirmation. An open run keeps its progress line. An unread failure report
    /// is held back behind the new question rather than replaced.
    pub(crate) fn open(&mut self, sources: Vec<PathBuf>) {
        if !sources.is_empty() {
            if let Screen::Acknowledge(lines) = std::mem::take(&mut self.screen) {
                self.held_failures.extend(lines);
            }
            self.screen = Screen::Confirm(sources);
        }
    }

    /// Shows the held failure lines once no other page is open.
    fn settle(&mut self) {
        if matches!(self.screen, Screen::Closed) && !self.held_failures.is_empty() {
            self.screen = Screen::Acknowledge(std::mem::take(&mut self.held_failures));
        }
    }

    /// Answers the confirmation. Cancel and answers outside the confirmation give no job.
    pub(crate) fn choose(&mut self, choice: DropChoice) -> Option<DropJob> {
        if !matches!(self.screen, Screen::Confirm(_)) {
            return None;
        }
        let Screen::Confirm(sources) = std::mem::take(&mut self.screen) else {
            return None;
        };
        self.settle();
        drop_confirm::run_for_choice(choice).map(|move_it| DropJob { sources, move_it })
    }

    /// Keyboard text from the popup: Enter is `\r`, Escape is ESC. Enter moves, Escape
    /// cancels; other text leaves the dialog open. Escape and Enter dismiss the acknowledge page.
    pub(crate) fn key(&mut self, text: &str) -> Option<DropJob> {
        let keysym = match text {
            "\r" | "\n" => "Return",
            // The shell reports Escape as the ESC character (see notification_center).
            "\u{1b}" => "Escape",
            _ => return None,
        };
        match self.screen {
            Screen::Confirm(_) => drop_confirm::choice_for_key(keysym).and_then(|c| self.choose(c)),
            Screen::Acknowledge(_) => {
                self.screen = Screen::Closed;
                self.settle();
                None
            }
            Screen::Closed => None,
        }
    }

    /// A press on a popup button, or keyboard text. Only actions the popup emits reach here.
    pub(crate) fn handle_action(&mut self, action: &str, text: Option<&str>) -> Option<DropJob> {
        if action == KEYBOARD_INPUT {
            return text.and_then(|text| self.key(text));
        }
        match action {
            "drop.move" => self.choose(DropChoice::Move),
            "drop.copy" => self.choose(DropChoice::Copy),
            "drop.cancel" => self.choose(DropChoice::Cancel),
            "drop.ok" => {
                if matches!(self.screen, Screen::Acknowledge(_)) {
                    self.screen = Screen::Closed;
                    self.settle();
                }
                None
            }
            _ => None,
        }
    }

    /// A press outside the dialog cancels a confirmation and dismisses an acknowledge page. A
    /// running job cannot be cancelled, so its progress line ignores the press.
    pub(crate) fn outside_press(&mut self) {
        if !matches!(self.screen, Screen::Closed) {
            self.screen = Screen::Closed;
            self.settle();
        }
    }

    /// A run was queued at `now`. The first one starts the progress clock.
    pub(crate) fn job_started(&mut self, count: usize, move_it: bool, now: Instant) {
        match self.progress.as_mut() {
            Some(progress) => {
                progress.running += 1;
                progress.count += count;
                progress.moving |= move_it;
            }
            None => {
                self.progress = Some(Progress {
                    running: 1,
                    count,
                    moving: move_it,
                    since: now,
                    shown: false,
                });
            }
        }
    }

    /// A worker finished. Failures replace the screen with the acknowledge page. Returns whether
    /// the desktop should rescan, which is always true: a partly failed move may still have moved
    /// some files.
    pub(crate) fn job_finished(
        &mut self,
        sources: &[PathBuf],
        results: &[Result<Pasted, String>],
    ) -> bool {
        if let Some(progress) = self.progress.as_mut() {
            progress.running = progress.running.saturating_sub(1);
            if progress.running == 0 {
                self.progress = None;
            }
        }
        let lines = failure_lines(sources, results);
        if !lines.is_empty() {
            match self.screen {
                // A pending question keeps the screen; the report follows it.
                Screen::Confirm(_) => self.held_failures.extend(lines),
                Screen::Acknowledge(ref mut shown) => shown.extend(lines),
                Screen::Closed => self.screen = Screen::Acknowledge(lines),
            }
        }
        true
    }

    /// Shows the progress line once its delay has passed. Returns true when it just became visible.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        match self.progress.as_mut() {
            Some(progress)
                if !progress.shown
                    && now.saturating_duration_since(progress.since) >= PROGRESS_DELAY =>
            {
                progress.shown = true;
                true
            }
            _ => false,
        }
    }

    /// When the progress line should appear, if it is still pending.
    pub(crate) fn progress_due(&self) -> Option<Instant> {
        self.progress
            .as_ref()
            .filter(|progress| !progress.shown)
            .map(|progress| progress.since + PROGRESS_DELAY)
    }

    pub(crate) fn view(&self) -> View {
        match &self.screen {
            Screen::Confirm(sources) => View {
                page: Page::Confirm,
                title: "Move to Desktop?".to_owned(),
                names: drop_confirm::summarize_names(&file_names(sources), 3),
                route: format!(
                    "From {} to {}",
                    source_label(sources, &self.home),
                    tilde(&self.destination, &self.home)
                ),
                status: String::new(),
                errors: Vec::new(),
                more: 0,
            },
            Screen::Acknowledge(lines) => View {
                page: Page::Acknowledge,
                title: "Some items were not transferred".to_owned(),
                names: String::new(),
                route: String::new(),
                status: String::new(),
                errors: lines.iter().take(LISTED_ERRORS).cloned().collect(),
                more: lines.len().saturating_sub(LISTED_ERRORS),
            },
            Screen::Closed => match self.progress.as_ref().filter(|p| p.shown) {
                Some(progress) => {
                    let verb = if progress.moving { "Moving" } else { "Copying" };
                    let noun = if progress.count == 1 { "item" } else { "items" };
                    View {
                        page: Page::Progress,
                        title: format!(
                            "{} to Desktop",
                            if progress.moving { "Moving" } else { "Copying" }
                        ),
                        names: String::new(),
                        route: String::new(),
                        status: format!("{verb} {} {noun}…", progress.count),
                        errors: Vec::new(),
                        more: 0,
                    }
                }
                None => View {
                    page: Page::Hidden,
                    title: String::new(),
                    names: String::new(),
                    route: String::new(),
                    status: String::new(),
                    errors: Vec::new(),
                    more: 0,
                },
            },
        }
    }
}

/// `~`-relative path for the dialog text.
pub(crate) fn tilde(path: &Path, home: &Path) -> String {
    if home.as_os_str().is_empty() {
        return path.display().to_string();
    }
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The folder the sources came from, or "several folders" when they span more than one.
pub(crate) fn source_label(sources: &[PathBuf], home: &Path) -> String {
    let mut parents = sources.iter().map(|source| source.parent());
    let first = parents.next().flatten();
    match first {
        Some(first) if parents.all(|parent| parent == Some(first)) => tilde(first, home),
        _ => "several folders".to_owned(),
    }
}

fn file_names(sources: &[PathBuf]) -> Vec<String> {
    sources
        .iter()
        .map(|source| {
            source.file_name().map_or_else(
                || source.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// Whether an error text is a permission refusal (EACCES, EPERM or EROFS).
pub(crate) fn is_permission_error(text: &str) -> bool {
    [
        "Permission denied",
        "Operation not permitted",
        "Read-only file system",
        "(os error 13)",
        "(os error 1)",
        "(os error 30)",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// One line per failed source, in source order. Permission refusals read "Permission denied".
pub(crate) fn failure_lines(
    sources: &[PathBuf],
    results: &[Result<Pasted, String>],
) -> Vec<String> {
    sources
        .iter()
        .zip(results)
        .filter_map(|(source, result)| match result {
            // Moved, but a leftover original needs the user's attention: the warning already names it.
            Ok(pasted) => pasted.warning.clone(),
            Err(error) => {
                let name = file_names(std::slice::from_ref(source))
                    .pop()
                    .unwrap_or_default();
                Some(if is_permission_error(error) {
                    format!("{name}: Permission denied")
                } else {
                    error.clone()
                })
            }
        })
        .collect()
}

/// Popup window for the dialog. Copies `menu_popup::MenuPopup`: its own X connection, one
/// `DropdownMenu` surface that the WM keeps above normal windows.
pub(crate) struct DropWindow {
    runtime: SurfaceRuntime,
    surface: SurfaceHandle,
    origin: Option<(i32, i32)>,
    actions: Vec<UiActionEvent>,
    /// Root-pixel presses seen while shown. A popup grab routes presses outside the dialog to the
    /// popup rather than the desktop, so the dialog observes them itself.
    presses: Vec<(i32, i32)>,
}

impl DropWindow {
    pub(crate) fn new() -> Result<Self, String> {
        let mut runtime =
            SurfaceRuntime::new().map_err(|error| format!("drop dialog runtime: {error:?}"))?;
        let document = decode_document(DROP_CONFIRM_TEMPLATE)?;
        ui_contract::require_drop_confirm_nodes(|id| document.has_node(id))?;
        let surface = runtime
            .create_surface(
                UiTemplate::new(document),
                SurfaceConfig {
                    width: 1,
                    height: 1,
                    title: "FlameWM move confirmation".to_owned(),
                    role: SurfaceRole::DropdownMenu,
                    input: SurfaceInputMode::Interactive,
                    initially_visible: false,
                    x: 0,
                    y: 0,
                    identity: None,
                },
            )
            .map_err(|error| format!("create drop dialog: {error:?}"))?;
        Ok(Self {
            runtime,
            surface,
            origin: None,
            actions: Vec::new(),
            presses: Vec::new(),
        })
    }

    fn fd(&self) -> RawFd {
        self.runtime.connection_fd()
    }

    fn live_deadline(&self) -> Option<Instant> {
        self.runtime.popup_live_deadline()
    }

    fn popup_live_due(&self) -> bool {
        self.live_deadline()
            .is_some_and(|due| due <= Instant::now())
    }

    fn pump(&mut self) -> Result<(), String> {
        let (ox, oy) = self.origin.unwrap_or((0, 0));
        let actions = &mut self.actions;
        flamewm_ui_x11::pump_events(&mut self.runtime, |event| {
            actions.push(flamewm_ui_x11::surface_action_event(
                &event,
                (ox as f32, oy as f32),
            ));
        })
        .map_err(|error| format!("drop dialog events: {error:?}"))?;
        let presses = self.runtime.take_raw_press_observations();
        self.presses
            .extend(presses.iter().map(|press| (press.x_root, press.y_root)));
        self.runtime
            .redraw_dirty()
            .map_err(|error| format!("drop dialog paint: {error:?}"))
    }

    fn take_actions(&mut self) -> Vec<UiActionEvent> {
        std::mem::take(&mut self.actions)
    }

    fn take_presses(&mut self) -> Vec<(i32, i32)> {
        std::mem::take(&mut self.presses)
    }

    /// Projects the dialog, then places and shows the window at `rect` (desktop px).
    fn show(
        &mut self,
        rect: (i32, i32, u32, u32),
        scale: f32,
        backdrop: (u8, u8),
        project: impl FnOnce(&mut UiDocumentView<'_>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.runtime
            .apply_output_scale(self.surface, scale)
            .map_err(|error| format!("drop dialog scale: {error:?}"))?;
        self.runtime
            .set_popup_backdrop(self.surface, Some(backdrop))
            .map_err(|error| format!("drop dialog backdrop: {error:?}"))?;
        self.runtime
            .with_document(self.surface, project)
            .map_err(|error| format!("drop dialog document: {error:?}"))?;
        self.runtime
            .move_resize(self.surface, rect.0, rect.1, rect.2.max(1), rect.3.max(1))
            .map_err(|error| format!("drop dialog place: {error:?}"))?;
        self.runtime
            .show(self.surface)
            .map_err(|error| format!("drop dialog show: {error:?}"))?;
        // Keyboard focus lets Enter and Escape reach the dialog as keyboard actions.
        self.runtime
            .take_keyboard_focus(self.surface)
            .map_err(|error| format!("drop dialog focus: {error:?}"))?;
        self.origin = Some((rect.0, rect.1));
        self.runtime.arm_raw_press_observer();
        self.runtime
            .redraw_dirty()
            .map_err(|error| format!("drop dialog paint: {error:?}"))
    }

    fn hide(&mut self) -> Result<(), String> {
        self.runtime.disarm_raw_press_observer();
        self.presses.clear();
        if self.origin.take().is_none() {
            return Ok(());
        }
        // `show` took keyboard focus for the dialog, so closing must hand it back while the
        // window still holds it: once unmapped the X server reverts focus to PointerRoot and the
        // saved focus can no longer be restored. `release_keyboard_focus` is the documented undo
        // of `take_keyboard_focus` and leaves WM focus changes made meanwhile untouched.
        self.runtime
            .release_keyboard_focus(self.surface)
            .map_err(|error| format!("drop dialog focus restore: {error:?}"))?;
        self.runtime
            .hide(self.surface)
            .map_err(|error| format!("drop dialog hide: {error:?}"))
    }
}

/// Dialog state held by the desktop. `window` is `None` only in headless tests.
pub(crate) struct DropDialog {
    pub(crate) model: DialogModel,
    window: Option<DropWindow>,
    /// Pointer position of the drop; the dialog centres on the output under it.
    anchor: Point,
    /// Desktop-px rect of the window while it is shown.
    rect: Option<Rect>,
    /// Reactor slot for the progress delay.
    pub(crate) wake: WakeDeadline,
}

impl DropDialog {
    pub(crate) fn new(destination: PathBuf, home: PathBuf, window: Option<DropWindow>) -> Self {
        Self {
            model: DialogModel::new(destination, home),
            window,
            anchor: Point::new(0, 0),
            rect: None,
            wake: WakeDeadline::default(),
        }
    }

    /// Socket of the dialog's own X connection, registered with the desktop reactor.
    pub(crate) fn window_fd(&self) -> Option<RawFd> {
        self.window.as_ref().map(DropWindow::fd)
    }
}

/// Routes a finished drop from `handle_desktop_drag`. Move opens the confirmation, Copy runs now,
/// Link does nothing.
pub(crate) fn on_drop(
    state: &mut DesktopState,
    action: DropAction,
    sources: Vec<PathBuf>,
    anchor: Point,
) -> Result<(), String> {
    match drop_confirm::plan_drop(action) {
        DropPlan::Confirm => {
            state.drop_dialog.anchor = anchor;
            state.drop_dialog.model.open(sources);
            sync(state)
        }
        DropPlan::RunNow { move_it } => start(state, DropJob { sources, move_it }),
        DropPlan::Ignore => Ok(()),
    }
}

fn start(state: &mut DesktopState, job: DropJob) -> Result<(), String> {
    state
        .drop_dialog
        .model
        .job_started(job.sources.len(), job.move_it, Instant::now());
    let directory = state.directory.clone();
    state.drop_jobs.submit(directory, job)?;
    sync(state)
}

/// Popup window events: button presses and keyboard text.
pub(crate) fn on_window_event(state: &mut DesktopState) -> Result<(), String> {
    let (actions, presses) = match state.drop_dialog.window.as_mut() {
        Some(window) => {
            window.pump()?;
            (window.take_actions(), window.take_presses())
        }
        None => return Ok(()),
    };
    for (x, y) in presses {
        if let Some(rect) = state.drop_dialog.rect
            && !inside(rect, x as f32, y as f32)
        {
            state.drop_dialog.model.outside_press();
        }
    }
    for action in actions {
        // Keyboard text arrives on the Release phase (the press is only the raw key), so it is
        // accepted in any phase; buttons act on press only.
        if action.phase != UiActionPhase::Press && action.action != KEYBOARD_INPUT {
            continue;
        }
        if let Some(job) = state
            .drop_dialog
            .model
            .handle_action(&action.action, action.text.as_deref())
        {
            start(state, job)?;
        }
    }
    sync(state)
}

/// A press anywhere on the desktop, outside the dialog window, dismisses it.
pub(crate) fn on_outside_press(state: &mut DesktopState, x: f32, y: f32) -> Result<(), String> {
    let Some(rect) = state.drop_dialog.rect else {
        return Ok(());
    };
    if inside(rect, x, y) {
        return Ok(());
    }
    state.drop_dialog.model.outside_press();
    sync(state)
}

/// Worker results arrived: rescan the desktop for successes and show failures.
pub(crate) fn on_jobs_done(state: &mut DesktopState) -> Result<(), String> {
    let finished = state.drop_jobs.drain();
    let mut refresh = false;
    for job in finished {
        refresh |= state
            .drop_dialog
            .model
            .job_finished(&job.sources, &job.results);
    }
    if refresh {
        state.dirty.store(true, Ordering::Release);
    }
    sync(state)
}

/// Flush-turn check for the progress delay and a due popup backdrop refresh.
pub(crate) fn poll(state: &mut DesktopState) -> Result<(), String> {
    if state
        .drop_dialog
        .window
        .as_ref()
        .is_some_and(DropWindow::popup_live_due)
    {
        on_window_event(state)?;
    }
    // With no pending progress line `tick` never acts, so the clock read is skipped entirely:
    // this runs on every flush turn of the desktop.
    if state.drop_dialog.model.progress_due().is_none() {
        return Ok(());
    }
    if state.drop_dialog.model.tick(Instant::now()) {
        sync(state)
    } else {
        Ok(())
    }
}

fn inside(rect: Rect, x: f32, y: f32) -> bool {
    let (x, y) = (x.round() as i32, y.round() as i32);
    x >= rect.x && y >= rect.y && x < rect.x + rect.width && y < rect.y + rect.height
}

/// Projects the model onto the window, shows or hides it, and arms the next wake.
fn sync(state: &mut DesktopState) -> Result<(), String> {
    let view = state.drop_dialog.model.view();
    let progress_due = state.drop_dialog.model.progress_due();
    if view.page == Page::Hidden {
        state.drop_dialog.rect = None;
        if let Some(window) = state.drop_dialog.window.as_mut() {
            window.hide()?;
        }
        sync_wake(state, progress_due);
        return Ok(());
    }
    let size = dialog_size(&view);
    let (rect, scale) = placement(state, size.0, size.1);
    state.drop_dialog.rect = Some(rect);
    let backdrop = popup_backdrop(&state.settings);
    let settings = &state.settings;
    // `rect` is device px (hit tests and the grid work area); the popup window is placed in logical
    // px, so convert once here at the device scale read now.
    let logical = flamewm_desktop_core::device_space::logical_rect(
        rect,
        flamewm_ui_x11::device_scale(),
    );
    if let Some(window) = state.drop_dialog.window.as_mut() {
        window.show(
            (
                logical.x,
                logical.y,
                logical.width as u32,
                logical.height as u32,
            ),
            scale,
            backdrop,
            |document| project(document, &view, settings, size),
        )?;
    }
    sync_wake(state, progress_due);
    Ok(())
}

/// Arms the earliest of the progress delay and the popup live-backdrop refresh.
fn sync_wake(state: &mut DesktopState, progress_due: Option<Instant>) {
    let live_due = state
        .drop_dialog
        .window
        .as_ref()
        .and_then(DropWindow::live_deadline);
    state
        .drop_dialog
        .wake
        .set(flamewm_reactor::earliest_deadline([progress_due, live_due]));
}

/// Window size in desktop px for a page. Acknowledge grows one row per listed line.
fn dialog_size(view: &View) -> (i32, i32) {
    match view.page {
        Page::Hidden => (0, 0),
        Page::Confirm => (440, 190),
        Page::Progress => (440, 112),
        Page::Acknowledge => {
            let lines = view.errors.len() + usize::from(view.more > 0);
            (440, 132 + 24 * lines as i32)
        }
    }
}

/// Centres a window of `width` x `height` on the work area of the output under the drop.
fn placement(state: &DesktopState, width: i32, height: i32) -> (Rect, f32) {
    let output: OutputId = output_at_in(
        &state.output_geometries,
        &state.default_output,
        state.drop_dialog.anchor,
    );
    let grid = grid_for_output(state, &output);
    let area = grid.work_area;
    let x = area.x + (area.width - width).max(0) / 2;
    let y = area.y + (area.height - height).max(0) / 2;
    (
        Rect::new(x, y, width, height),
        f32::from(grid.visual_scale_percent()) / 100.0,
    )
}

fn project(
    document: &mut UiDocumentView<'_>,
    view: &View,
    settings: &SettingsSnapshot,
    size: (i32, i32),
) -> Result<(), String> {
    let confirm = view.page == Page::Confirm;
    let acknowledge = view.page == Page::Acknowledge;
    let progress = view.page == Page::Progress;
    document.text_ref("drop-confirm-title", &view.title)?;
    document.text_ref("drop-confirm-names", &view.names)?;
    document.text_ref("drop-confirm-route", &view.route)?;
    document.text_ref("drop-confirm-status", &view.status)?;
    for (index, id) in ERROR_IDS.iter().enumerate() {
        document.text_ref(id, view.errors.get(index).map_or("", String::as_str))?;
        document.visible(id, acknowledge && index < view.errors.len())?;
    }
    document.text(
        "drop-confirm-error-more",
        if view.more > 0 {
            format!("and {} more", view.more)
        } else {
            String::new()
        },
    )?;
    document.visible("drop-confirm-error-more", acknowledge && view.more > 0)?;
    document.visible("drop-confirm-names", confirm)?;
    document.visible("drop-confirm-route", confirm)?;
    document.visible("drop-confirm-status", progress)?;
    document.visible("drop-confirm-choices", confirm)?;
    document.visible("drop-confirm-acknowledge", acknowledge)?;
    document.position("drop-confirm", 0.0, 0.0)?;
    document.size("drop-confirm", size.0 as f32, size.1 as f32)?;
    projection::project_menu_surface(document, "drop-confirm", settings)?;
    document.visible("drop-confirm", true)?;
    // Move is the default answer, so Enter on the focused button moves.
    let focus = match view.page {
        Page::Confirm => Some("drop-confirm-move"),
        Page::Acknowledge => Some("drop-confirm-ok"),
        Page::Hidden | Page::Progress => None,
    };
    document.set_focus_node(focus)
}

/// Worker thread for confirmed runs. A run reports through the `done` channel and then writes a
/// wake byte, so the reactor drains results on the desktop loop.
pub(crate) struct DropJobs {
    done_tx: mpsc::Sender<JobDone>,
    done_rx: mpsc::Receiver<JobDone>,
    wake_read: UnixStream,
    wake_write: Arc<UnixStream>,
}

/// One finished run: its sources and one result per source.
pub(crate) struct JobDone {
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) results: Vec<Result<Pasted, String>>,
}

impl DropJobs {
    pub(crate) fn new() -> Result<Self, String> {
        let (wake_read, wake_write) =
            UnixStream::pair().map_err(|error| format!("create drop wake pair: {error}"))?;
        wake_read
            .set_nonblocking(true)
            .map_err(|error| format!("configure drop wake reader: {error}"))?;
        wake_write
            .set_nonblocking(true)
            .map_err(|error| format!("configure drop wake writer: {error}"))?;
        let (done_tx, done_rx) = mpsc::channel();
        Ok(Self {
            done_tx,
            done_rx,
            wake_read,
            wake_write: Arc::new(wake_write),
        })
    }

    /// Read end that becomes readable when a run finishes.
    pub(crate) fn wake_fd(&self) -> RawFd {
        self.wake_read.as_raw_fd()
    }

    /// Starts one run off the desktop turn. Only a spawn failure is reported here.
    pub(crate) fn submit(&self, directory: PathBuf, job: DropJob) -> Result<(), String> {
        let done = self.done_tx.clone();
        let wake = Arc::clone(&self.wake_write);
        std::thread::Builder::new()
            .name("flamewm-drop".to_owned())
            .spawn(move || {
                let _ = flamewm_session_core::diagnostics::guard("desktop-drop", move || {
                    // A panicking run still reports one failure per source, so the dialog never
                    // waits forever on a job that will not finish.
                    let results = flamewm_session_core::diagnostics::guard("drop-run", || {
                        drop_confirm::run_drop(&directory, &job.sources, job.move_it)
                    })
                    .unwrap_or_else(|_| {
                        job.sources
                            .iter()
                            .map(|_| Err("drop run failed unexpectedly".to_owned()))
                            .collect()
                    });
                    let _ = done.send(JobDone {
                        sources: job.sources,
                        results,
                    });
                    // A full wake pipe still leaves an earlier byte pending, and draining reads
                    // every finished run, so a lost write cannot hide a result.
                    // `&UnixStream` is itself a writer: no fd duplication per run.
                    let mut writer = &*wake;
                    let _ = writer.write(&[1]);
                });
            })
            .map(|_| ())
            .map_err(|error| format!("start drop worker: {error}"))
    }

    /// Clears the wake byte and returns every run finished since the last call.
    pub(crate) fn drain(&mut self) -> Vec<JobDone> {
        let mut buffer = [0_u8; 64];
        loop {
            match self.wake_read.read(&mut buffer) {
                Ok(read) if read > 0 => {}
                Ok(_) => break,
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => {
                    flamewm_api::diag_eprintln!("desktop: drop wake drain failed: {error}");
                    break;
                }
            }
        }
        self.done_rx.try_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> DialogModel {
        DialogModel::new(PathBuf::from("/home/u/Desktop"), PathBuf::from("/home/u"))
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|name| PathBuf::from("/home/u/Downloads").join(name))
            .collect()
    }

    #[test]
    fn open_shows_the_confirmation_with_names_and_route() {
        let mut m = model();
        assert_eq!(m.view().page, Page::Hidden);
        m.open(paths(&["a.txt", "b.txt"]));
        let view = m.view();
        assert_eq!(view.page, Page::Confirm);
        assert_eq!(view.title, "Move to Desktop?");
        assert_eq!(view.names, "a.txt, b.txt");
        assert_eq!(view.route, "From ~/Downloads to ~/Desktop");
    }

    #[test]
    fn enter_moves_and_escape_cancels() {
        let mut m = model();
        m.open(paths(&["a.txt"]));
        assert_eq!(m.key("a"), None, "other text does not answer");
        assert_eq!(m.view().page, Page::Confirm, "dialog stays open");
        let job = m.key("\r").expect("enter moves");
        assert!(job.move_it);
        assert_eq!(job.sources, paths(&["a.txt"]));
        assert_eq!(m.view().page, Page::Hidden);

        m.open(paths(&["a.txt"]));
        assert_eq!(m.key("\u{1b}"), None, "escape cancels without a job");
        assert_eq!(m.view().page, Page::Hidden);
    }

    #[test]
    fn cancel_is_a_no_op_and_buttons_choose_move_or_copy() {
        let mut m = model();
        m.open(paths(&["a.txt"]));
        assert_eq!(m.handle_action("drop.cancel", None), None);
        assert_eq!(m.view().page, Page::Hidden);

        m.open(paths(&["a.txt"]));
        let copy = m.handle_action("drop.copy", None).expect("copy job");
        assert!(!copy.move_it);

        m.open(paths(&["a.txt"]));
        let moved = m.handle_action("drop.move", None).expect("move job");
        assert!(moved.move_it);
    }

    #[test]
    fn outside_press_cancels_the_confirmation_without_a_job() {
        let mut m = model();
        m.open(paths(&["a.txt"]));
        m.outside_press();
        assert_eq!(m.view().page, Page::Hidden);
        assert_eq!(m.handle_action("drop.move", None), None);
    }

    #[test]
    fn nothing_runs_while_the_dialog_is_closed() {
        let mut m = model();
        assert_eq!(m.key("\r"), None);
        assert_eq!(m.handle_action("drop.move", None), None);
        assert_eq!(m.handle_action("keyboard.input", Some("\r")), None);
    }

    #[test]
    fn progress_appears_only_after_the_delay() {
        let mut m = model();
        let start = Instant::now();
        m.job_started(2, true, start);
        assert!(!m.tick(start + Duration::from_millis(299)));
        assert_eq!(
            m.view().page,
            Page::Hidden,
            "fast runs never flash a dialog"
        );
        assert!(m.tick(start + PROGRESS_DELAY));
        let view = m.view();
        assert_eq!(view.page, Page::Progress);
        assert_eq!(view.status, "Moving 2 items…");
        assert!(!m.tick(start + PROGRESS_DELAY * 2), "shows once");
    }

    #[test]
    fn progress_due_is_armed_until_shown() {
        let mut m = model();
        let start = Instant::now();
        assert_eq!(m.progress_due(), None);
        m.job_started(1, false, start);
        assert_eq!(m.progress_due(), Some(start + PROGRESS_DELAY));
        m.tick(start + PROGRESS_DELAY);
        assert_eq!(m.progress_due(), None);
    }

    #[test]
    fn worker_completion_clears_progress_and_asks_for_a_rescan() {
        let mut m = model();
        let start = Instant::now();
        m.job_started(1, true, start);
        m.job_started(1, false, start);
        m.tick(start + PROGRESS_DELAY);
        let sources = paths(&["a.txt", "b.txt"]);
        let ok: [Result<Pasted, String>; 2] = [
            Ok(Pasted {
                destination: PathBuf::from("/home/u/Desktop/a.txt"),
                warning: None,
            }),
            Ok(Pasted {
                destination: PathBuf::from("/home/u/Desktop/b.txt"),
                warning: None,
            }),
        ];
        assert!(
            m.job_finished(&sources[..1], &ok[..1]),
            "rescan after success"
        );
        assert_eq!(m.view().page, Page::Progress, "one run still going");
        assert_eq!(
            m.view().status,
            "Moving 2 items…",
            "count stays for the shared line"
        );
        assert!(m.job_finished(&sources[1..], &ok[1..]));
        assert_eq!(m.view().page, Page::Hidden);
        assert_eq!(m.progress_due(), None);
    }

    #[test]
    fn permission_failures_open_the_acknowledge_page() {
        let mut m = model();
        let start = Instant::now();
        let sources = paths(&["locked.txt", "ro.txt", "ok.txt", "other.txt"]);
        let results = [
            Err("Permission denied (os error 13)".to_owned()),
            Err("Operation not permitted (os error 1)".to_owned()),
            Ok(Pasted {
                destination: PathBuf::from("/home/u/Desktop/ok.txt"),
                warning: None,
            }),
            Err("/home/u/Downloads/other.txt: No space left on device (os error 28)".to_owned()),
        ];
        m.job_started(4, true, start);
        assert!(m.job_finished(&sources, &results));
        let view = m.view();
        assert_eq!(view.page, Page::Acknowledge);
        assert_eq!(view.errors[0], "locked.txt: Permission denied");
        assert_eq!(view.errors[1], "ro.txt: Permission denied");
        assert_eq!(
            view.errors[2],
            "/home/u/Downloads/other.txt: No space left on device (os error 28)"
        );
        assert_eq!(view.more, 0);
        assert_eq!(m.handle_action("drop.ok", None), None);
        assert_eq!(m.view().page, Page::Hidden);
    }

    #[test]
    fn read_only_filesystem_is_a_permission_refusal_and_escape_dismisses() {
        assert!(is_permission_error("Read-only file system (os error 30)"));
        assert!(!is_permission_error("disk full"));
        let mut m = model();
        let sources = paths(&["a", "b", "c", "d"]);
        let results = sources
            .iter()
            .map(|_| Err::<Pasted, String>("Read-only file system (os error 30)".to_owned()))
            .collect::<Vec<_>>();
        m.job_started(4, true, Instant::now());
        m.job_finished(&sources, &results);
        let view = m.view();
        assert_eq!(view.errors.len(), LISTED_ERRORS);
        assert_eq!(view.more, 1, "the fourth failure is counted, not listed");
        assert_eq!(m.key("\u{1b}"), None);
        assert_eq!(m.view().page, Page::Hidden);
    }

    #[test]
    fn a_new_drop_keeps_a_running_progress_line() {
        let mut m = model();
        let start = Instant::now();
        m.job_started(3, true, start);
        m.tick(start + PROGRESS_DELAY);
        m.open(paths(&["next.txt"]));
        assert_eq!(m.view().page, Page::Confirm);
        m.outside_press();
        assert_eq!(
            m.view().page,
            Page::Progress,
            "the running job is still shown"
        );
    }

    #[test]
    fn failure_waits_behind_a_pending_confirmation_and_shows_after_it() {
        let mut m = model();
        let start = Instant::now();
        m.job_started(1, false, start);
        m.open(paths(&["next.txt"]));
        let sources = paths(&["locked.txt"]);
        let results = [Err::<Pasted, String>(
            "Permission denied (os error 13)".to_owned(),
        )];
        assert!(m.job_finished(&sources, &results));
        assert_eq!(m.view().page, Page::Confirm, "the open question stays");
        assert_eq!(m.handle_action("drop.cancel", None), None);
        let view = m.view();
        assert_eq!(
            view.page,
            Page::Acknowledge,
            "the report follows the answer"
        );
        assert_eq!(view.errors[0], "locked.txt: Permission denied");
    }

    #[test]
    fn a_new_drop_does_not_replace_an_unread_failure_report() {
        let mut m = model();
        let start = Instant::now();
        m.job_started(1, true, start);
        let sources = paths(&["locked.txt"]);
        let results = [Err::<Pasted, String>(
            "Permission denied (os error 13)".to_owned(),
        )];
        m.job_finished(&sources, &results);
        assert_eq!(m.view().page, Page::Acknowledge);
        m.open(paths(&["next.txt"]));
        assert_eq!(m.view().page, Page::Confirm);
        assert_eq!(m.handle_action("drop.cancel", None), None);
        let view = m.view();
        assert_eq!(view.page, Page::Acknowledge, "the report is still owed");
        assert_eq!(view.errors[0], "locked.txt: Permission denied");
        assert_eq!(m.handle_action("drop.ok", None), None);
        assert_eq!(m.view().page, Page::Hidden);
    }

    #[test]
    fn source_label_names_one_folder_or_several() {
        let home = Path::new("/home/u");
        let one = paths(&["a", "b"]);
        assert_eq!(source_label(&one, home), "~/Downloads");
        let mixed = vec![
            PathBuf::from("/home/u/Downloads/a"),
            PathBuf::from("/srv/b"),
        ];
        assert_eq!(source_label(&mixed, home), "several folders");
        assert_eq!(tilde(Path::new("/home/u/Desktop"), home), "~/Desktop");
        assert_eq!(tilde(Path::new("/home/u"), home), "~");
        assert_eq!(tilde(Path::new("/srv"), home), "/srv");
    }

    #[test]
    fn rect_containment_is_half_open() {
        let rect = Rect::new(10, 20, 100, 50);
        assert!(inside(rect, 10.0, 20.0));
        assert!(inside(rect, 109.4, 69.0));
        assert!(!inside(rect, 110.0, 30.0));
        assert!(!inside(rect, 9.0, 30.0));
    }
}
