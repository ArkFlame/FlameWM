//! Alt+Tab switcher overlay: a retained card listing every window in MRU order.
//!
//! The WM owns selection, focus and commit. This module only renders the latest
//! `WindowSwitcherChanged` snapshot, so it never becomes WM authority and the switch works with
//! the card hidden. A snapshot without `immediate` shows after [`HOLD_DELAY`]; a quick tap that
//! closes first never paints. The shell loop wakes at [`SwitcherController::deadline`].

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use flamewm_api::applications::DesktopApplication;
use flamewm_api::settings::SettingsSnapshot;
use flamewm_api::switcher::SwitcherThumb;
use flamewm_api::window::WindowState;
use flamewm_api::Rect;
use flamewm_control_wire::SwitcherEntry;
use flamewm_ui_x11::{
    decode_document, SurfaceConfig, SurfaceHandle, SurfaceInputMode, SurfaceRole, SurfaceRuntime,
    UiBackendError, UiDocumentAccess, UiTemplate,
};

use crate::icon_loader::{IconLoader, IconTarget, GENERIC_APP_ICON};
use crate::settings_projection::{self, SurfaceKind};
use crate::ShellSnapshot;

const COMPILED_UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-switcher.rwr"));

/// Delay before a non-immediate open paints. Matches a quick Alt+Tab tap.
pub const HOLD_DELAY: Duration = Duration::from_millis(150);
/// Visible rows; the list scrolls with the selection past this many windows.
pub const ROWS: usize = 8;
/// Logical row height. Must match `.launcher-row` in `flamewm.css`.
pub const ROW_HEIGHT: i32 = 40;
pub const CARD_WIDTH: i32 = 420;
/// Logical (CSS) row icon edge; matches `.launcher-row img` (20px) in `flamewm.css`.
/// The raster request multiplies this by the card's effective output scale
/// ([`switcher_icon_device_px`]) so the device rect is not upscaled at >100%.
pub const SWITCHER_ICON_PX: u32 = 20;
/// Gap above the row list (`.launcher-list` margin) plus the card padding and border.
const LIST_GAP: i32 = 6;
const CARD_CHROME: i32 = 18;

/// One snapshot from the WM, as the shell keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitcherFrame {
    pub open: bool,
    pub immediate: bool,
    pub selected: usize,
    pub entries: Vec<SwitcherEntry>,
    /// Resolved previews aligned with `entries`; shared pixels, never copied into the frame.
    pub previews: Vec<Option<SwitcherPreview>>,
}

impl SwitcherFrame {
    /// Cheap content identity: labels, selection and preview identity, never pixel bytes. A
    /// repeated snapshot therefore repaints nothing.
    fn same_content(&self, other: &Self) -> bool {
        self.open == other.open
            && self.immediate == other.immediate
            && self.selected == other.selected
            && self.entries == other.entries
            && self.previews.len() == other.previews.len()
            && self
                .previews
                .iter()
                .zip(&other.previews)
                .all(|(left, right)| match (left, right) {
                    (None, None) => true,
                    (Some(left), Some(right)) => left.same_content(right),
                    _ => false,
                })
    }

    /// True when the rows painted for `self` and `other` would be identical: the same entries and
    /// previews in the same visible window. A selection move inside that window only changes the
    /// highlight, so the row nodes are left alone.
    fn same_rows(&self, other: &Self) -> bool {
        let window = visible_window(self.entries.len(), self.selected);
        // Compare only the rows on screen (at most `ROWS`): churn in a window
        // outside the visible window — a closed window dropping out, or a
        // background thumbnail updating — must not rewrite every visible row.
        // The painted copy still describes the screen, so a later scroll to
        // the changed row compares against a different window and repaints.
        window == visible_window(other.entries.len(), other.selected)
            && window.clone().all(|index| {
                let (left, right) = (self.previews.get(index), other.previews.get(index));
                self.entries.get(index) == other.entries.get(index)
                    && left.is_some() == right.is_some()
                    && match (
                        left.and_then(Option::as_ref),
                        right.and_then(Option::as_ref),
                    ) {
                        (None, None) => true,
                        (Some(left), Some(right)) => left.same_content(right),
                        _ => false,
                    }
            })
    }
}

/// Rows shown for `count` windows with `selected` in view: the window scrolls only once the
/// selection leaves the first `ROWS`.
#[must_use]
pub fn visible_window(count: usize, selected: usize) -> Range<usize> {
    let rows = ROWS.min(count);
    let first = selected
        .saturating_add(1)
        .saturating_sub(ROWS)
        .min(count.saturating_sub(rows));
    first..first + rows
}

/// Logical card size for `rows` visible rows.
#[must_use]
pub fn card_size(rows: usize) -> (i32, i32) {
    let rows = rows.clamp(1, ROWS) as i32;
    (CARD_WIDTH, CARD_CHROME + LIST_GAP + ROW_HEIGHT * rows)
}

/// Card centred on `output`, clamped inside it.
#[must_use]
pub fn placement(output: Rect, width: i32, height: i32) -> Rect {
    let width = width.clamp(1, output.width.max(1));
    let height = height.clamp(1, output.height.max(1));
    let x = (i64::from(output.x) + (i64::from(output.width) - i64::from(width)) / 2)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let y = (i64::from(output.y) + (i64::from(output.height) - i64::from(height)) / 2)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    Rect::new(x, y, width, height)
}

/// The output the card belongs on while a fullscreen window holds focus: the output of that window.
/// `windows` yields `(focused, fullscreen, output)` per window. `None` means no focused fullscreen
/// window, and the caller keeps its panel-output fallback. A fullscreen game therefore gets its
/// card on its own monitor instead of the panel's.
#[must_use]
pub fn fullscreen_focus_output<T>(windows: impl IntoIterator<Item = (bool, bool, T)>) -> Option<T> {
    windows
        .into_iter()
        .find(|(focused, fullscreen, _)| *focused && *fullscreen)
        .map(|(_, _, output)| output)
}

/// Output rect and UI scale of the focused fullscreen window's output. `None` when no fullscreen
/// window has focus or its output is not connected in the snapshot.
#[must_use]
pub fn fullscreen_focus_target(snapshot: &ShellSnapshot) -> Option<(Rect, f32)> {
    let output = fullscreen_focus_output(snapshot.windows.iter().map(|window| {
        (
            window.focused,
            window.state == WindowState::Fullscreen,
            window.output.clone(),
        )
    }))?;
    snapshot
        .displays
        .outputs
        .iter()
        .find(|candidate| candidate.id == output && candidate.connected)
        .map(|candidate| {
            (
                candidate.geometry,
                f32::from(candidate.shell_scale_percent) / 100.0,
            )
        })
}

/// Card targets for every active output: connected outputs with a positive size, in snapshot
/// order, each paired with its shell UI scale. Disconnected and zero-size outputs are excluded.
#[must_use]
pub fn output_targets(snapshot: &ShellSnapshot) -> Vec<(Rect, f32)> {
    snapshot
        .displays
        .outputs
        .iter()
        .filter(|output| {
            output.connected && output.geometry.width > 0 && output.geometry.height > 0
        })
        .map(|output| {
            (
                output.geometry,
                f32::from(output.shell_scale_percent) / 100.0,
            )
        })
        .collect()
}

/// Label for one row: the title, else the application class, else a fixed word.
#[must_use]
pub fn row_label(entry: &SwitcherEntry) -> &str {
    if !entry.title.is_empty() {
        &entry.title
    } else if !entry.app_id.is_empty() {
        &entry.app_id
    } else {
        "Window"
    }
}

/// The last `WindowSwitcherChanged` the shell applied, as delivered (before thumbnail resolution).
/// A repeated signal equal to it skips resolution and the frame hand-off, so nothing repaints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedSwitcher {
    pub open: bool,
    pub immediate: bool,
    pub selected: u32,
    pub entries: Vec<SwitcherEntry>,
}

impl AppliedSwitcher {
    /// Records an applied signal. A tracked preview (non-zero generation) keeps no pixels: its
    /// generation names them, so the record never copies preview bytes.
    #[must_use]
    pub fn record(open: bool, immediate: bool, selected: u32, entries: &[SwitcherEntry]) -> Self {
        Self {
            open,
            immediate,
            selected,
            entries: if open {
                entries.iter().map(identity_entry).collect()
            } else {
                entries.iter().map(identity_entry_without_thumb).collect()
            },
        }
    }

    /// Content equality on the raw signal: visibility, selection and every entry field. Untracked
    /// pixels (generation `0`) compare byte for byte; a tracked preview compares by generation and
    /// size, since the WM never reuses a generation for different pixels.
    #[must_use]
    pub fn matches(
        &self,
        open: bool,
        immediate: bool,
        selected: u32,
        entries: &[SwitcherEntry],
    ) -> bool {
        self.open == open
            && self.immediate == immediate
            && self.selected == selected
            && self.entries.len() == entries.len()
            && self.entries.iter().zip(entries).all(|(held, incoming)| {
                if open {
                    same_signal_entry(held, incoming)
                } else {
                    same_entry_metadata(held, incoming)
                }
            })
    }
}

/// The entry as recorded for comparison: text and flags kept, tracked pixels dropped.
fn identity_entry(entry: &SwitcherEntry) -> SwitcherEntry {
    SwitcherEntry {
        title: entry.title.clone(),
        app_id: entry.app_id.clone(),
        minimised: entry.minimised,
        other_workspace: entry.other_workspace,
        thumb: entry.thumb.as_ref().map(|thumb| SwitcherThumb {
            width: thumb.width,
            height: thumb.height,
            generation: thumb.generation,
            rgba: if thumb.generation == 0 {
                Arc::clone(&thumb.rgba)
            } else {
                Arc::new(Vec::new())
            },
        }),
    }
}

fn identity_entry_without_thumb(entry: &SwitcherEntry) -> SwitcherEntry {
    SwitcherEntry {
        title: entry.title.clone(),
        app_id: entry.app_id.clone(),
        minimised: entry.minimised,
        other_workspace: entry.other_workspace,
        thumb: None,
    }
}

fn same_entry_metadata(held: &SwitcherEntry, incoming: &SwitcherEntry) -> bool {
    held.title == incoming.title
        && held.app_id == incoming.app_id
        && held.minimised == incoming.minimised
        && held.other_workspace == incoming.other_workspace
}

fn same_signal_entry(held: &SwitcherEntry, incoming: &SwitcherEntry) -> bool {
    held.title == incoming.title
        && held.app_id == incoming.app_id
        && held.minimised == incoming.minimised
        && held.other_workspace == incoming.other_workspace
        && match (&held.thumb, &incoming.thumb) {
            (None, None) => true,
            (Some(held), Some(incoming)) => {
                held.width == incoming.width
                    && held.height == incoming.height
                    && held.generation == incoming.generation
                    && (incoming.generation != 0 || held.rgba == incoming.rgba)
            }
            _ => false,
        }
}

/// One resolved preview: shared pixel buffer plus its size. The shell hands these to the UI
/// document by shared handle, so a repaint never copies preview bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitcherPreview {
    pub width: u32,
    pub height: u32,
    /// Content identity; `0` marks untracked legacy pixels that bypass the generation cache.
    pub generation: u64,
    pub pixels: Arc<Vec<u8>>,
}

impl SwitcherPreview {
    /// Cheap identity: generation and size, plus the buffer only for untracked legacy pixels.
    fn same_content(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.generation == other.generation
            && (self.generation != 0
                || Arc::ptr_eq(&self.pixels, &other.pixels)
                || self.pixels == other.pixels)
    }

    /// Document source key. A non-zero generation is the WM's content identity, so it names the
    /// pixels without re-hashing them and lets identical previews share one upload.
    fn source(&self) -> String {
        if self.generation != 0 {
            return format!(
                "switcher-thumb-{}x{}-g{}",
                self.width, self.height, self.generation
            );
        }
        let mut hasher = DefaultHasher::new();
        self.pixels.hash(&mut hasher);
        format!(
            "switcher-thumb-{}x{}-{:x}",
            self.width,
            self.height,
            hasher.finish()
        )
    }
}

/// Takes one thumb's pixels as a preview, leaving the entry as a metadata-only reference.
fn take_preview(thumb: &mut SwitcherThumb) -> Option<SwitcherPreview> {
    // The WM's buffer moves into the preview without a copy; the entry keeps an empty buffer.
    let pixels = std::mem::take(&mut thumb.rgba);
    let expected = u64::from(thumb.width)
        .checked_mul(u64::from(thumb.height))
        .and_then(|pixels| pixels.checked_mul(4));
    (thumb.width > 0 && thumb.height > 0 && expected == Some(pixels.len() as u64)).then_some({
        SwitcherPreview {
            width: thumb.width,
            height: thumb.height,
            generation: thumb.generation,
            pixels,
        }
    })
}

/// Preview pixels the shell holds, keyed by the WM's generation. Rebuilt from every snapshot, so
/// only generations the latest snapshot names survive; a closed snapshot names none.
#[derive(Debug, Clone, Default)]
pub struct SwitcherThumbCache(HashMap<u64, SwitcherPreview>);

impl SwitcherThumbCache {
    /// Stores fresh pixels and resolves references from the cache. Returns one preview per entry,
    /// aligned with `entries`. Pixels live in a shared handle, so a reference reuses the buffer
    /// without copying it. A reference whose pixels are missing drops to no preview (the row keeps
    /// its title).
    pub fn resolve(&mut self, entries: &mut [SwitcherEntry]) -> Vec<Option<SwitcherPreview>> {
        let mut next = HashMap::with_capacity(entries.len());
        let mut previews = Vec::with_capacity(entries.len());
        for entry in entries.iter_mut() {
            let Some(thumb) = entry.thumb.as_mut() else {
                previews.push(None);
                continue;
            };
            if thumb.generation == 0 {
                // LEGACY: untracked pixels render directly and are not cached.
                previews.push(take_preview(thumb));
                continue;
            }
            if thumb.is_reference() {
                let held = self
                    .0
                    .get(&thumb.generation)
                    .filter(|held| held.width == thumb.width && held.height == thumb.height);
                if let Some(held) = held {
                    next.insert(thumb.generation, held.clone());
                    previews.push(Some(held.clone()));
                } else {
                    entry.thumb = None;
                    previews.push(None);
                }
                continue;
            }
            let Some(preview) = take_preview(thumb) else {
                previews.push(None);
                continue;
            };
            next.insert(preview.generation, preview.clone());
            previews.push(Some(preview));
        }
        self.0 = next;
        previews
    }

    /// Number of previews held; for tests and diagnostics.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Icon inputs for one paint: the desktop entries that map an `appId` to an icon name, and the
/// loader that resolves those names on its worker. `loader` is `None` until the shell spawns it.
pub struct SwitcherIcons<'a> {
    pub applications: &'a [DesktopApplication],
    pub loader: Option<&'a mut IconLoader>,
}

/// Icon name for one row. The desktop entry whose id is the `appId` wins, then the entry whose
/// `StartupWMClass` matches it, then the generic application glyph.
#[must_use]
pub fn switcher_icon_name(app_id: &str, applications: &[DesktopApplication]) -> String {
    if !app_id.is_empty() {
        if let Some(application) = applications.iter().find(|application| {
            application.id.as_str() == app_id && !application.icon_name.is_empty()
        }) {
            return application.icon_name.clone();
        }
        if let Some(icon) = crate::async_projection::desktop_icon_for_wm_class(applications, app_id)
        {
            return icon;
        }
    }
    GENERIC_APP_ICON.to_owned()
}

/// Output targets a switcher paint can place cards on: one `(output, scale)` or a list of them.
pub trait SwitcherTargets {
    /// Expands into one `(output, scale)` per active output.
    fn switcher_targets(self) -> Vec<(Rect, f32)>;
}

impl SwitcherTargets for (Rect, f32) {
    fn switcher_targets(self) -> Vec<(Rect, f32)> {
        vec![self]
    }
}

impl SwitcherTargets for Vec<(Rect, f32)> {
    fn switcher_targets(self) -> Vec<(Rect, f32)> {
        self
    }
}

/// Owns the retained overlay surfaces, one per active output, and their show/hide timing.
#[derive(Default)]
pub struct SwitcherController {
    frame: Option<SwitcherFrame>,
    show_at: Option<Instant>,
    visible: bool,
    dirty: bool,
    surfaces: Vec<SurfaceHandle>,
    /// Output rects and scales the surfaces were last placed and painted on.
    targets: Vec<(Rect, f32)>,
    /// The frame whose rows the documents last painted. Resolved entries carry no pixel bytes, so
    /// keeping this copy costs only labels and shared handles. A highlight-only paint leaves it
    /// alone: the rows on screen are unchanged, so the copy still describes them.
    painted: Option<SwitcherFrame>,
    /// Settings last projected into the documents. A selection move repeats with the same settings,
    /// so the projection runs only when they change or a surface is new. Compared by value, not by
    /// revision: a derived value such as `wallpaperMeanRgb` changes with the revision unchanged.
    projected_settings: Option<SettingsSnapshot>,
}

impl SwitcherController {
    /// The retained overlay surface on the first output, once created. Icon results for switcher
    /// rows repaint every surface (see [`Self::surfaces`]).
    #[must_use]
    pub fn surface(&self) -> Option<SurfaceHandle> {
        self.surfaces.first().copied()
    }

    /// Every retained overlay surface, one per active output.
    pub fn surfaces(&self) -> impl Iterator<Item = SurfaceHandle> + '_ {
        self.surfaces.iter().copied()
    }

    /// True while the card is visible.
    #[must_use]
    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Whether the active output set differs from the one the card was last placed on.
    #[must_use]
    pub fn targets_changed(&self, targets: &[(Rect, f32)]) -> bool {
        self.targets.as_slice() != targets
    }

    /// The pending show deadline, if the card is waiting out its hold delay.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        if self.visible {
            None
        } else {
            self.show_at
        }
    }

    /// Applies at most one WM snapshot, shows the card when its delay has passed, and repaints
    /// only when the content changed. `target` yields one `(output, scale)` per active output.
    pub fn update<T: SwitcherTargets>(
        &mut self,
        runtime: &mut SurfaceRuntime,
        frame: Option<SwitcherFrame>,
        target: impl FnOnce() -> T,
        settings: Option<&SettingsSnapshot>,
        icons: SwitcherIcons<'_>,
        now: Instant,
    ) -> Result<(), UiBackendError> {
        if let Some(frame) = frame {
            if self.apply(frame, now) {
                return hide_all(runtime, &self.surfaces);
            }
        }
        self.advance_show(now);
        if !self.visible {
            return Ok(());
        }
        let targets = target().switcher_targets();
        if targets.is_empty() {
            hide_all(runtime, &self.surfaces)?;
            self.targets = targets;
            self.dirty = true;
            return Ok(());
        }
        if self.targets.as_slice() != targets.as_slice() {
            self.dirty = true;
        }
        if !self.dirty {
            return Ok(());
        }
        self.dirty = false;
        // Take the frame for the paint instead of cloning every entry and preview:
        // nothing below reads it, so it is put back afterwards.
        let Some(frame) = self.frame.take() else {
            return Ok(());
        };
        let rows_changed = self
            .painted
            .as_ref()
            .is_none_or(|painted| !painted.same_rows(&frame));
        // A dirty cycle whose visible rows, selection and projected settings are all
        // unchanged (off-window churn) would only re-project nothing and reposition
        // the highlight in place. Skip it; the painted copy still describes the
        // screen, so a later scroll or selection move still repaints. First show
        // has no painted copy and a selection move changes `selected`, so both paint.
        let settings_unchanged = match (settings, self.projected_settings.as_ref()) {
            (None, None) => true,
            (Some(settings), Some(projected)) => settings == projected,
            _ => false,
        };
        if targets.as_slice() == self.targets.as_slice()
            && !rows_changed
            && settings_unchanged
            && !self.surfaces.is_empty()
            && self
                .painted
                .as_ref()
                .is_some_and(|painted| painted.selected == frame.selected)
        {
            self.frame = Some(frame);
            return Ok(());
        }
        // Taken out so the paint can read the rows already on screen while `self` is borrowed.
        let painted = self.painted.take();
        let result = self.paint_and_show(
            runtime,
            &frame,
            rows_changed,
            painted.as_ref(),
            &targets,
            settings,
            icons,
        );
        self.painted = match result {
            Ok(()) if rows_changed => Some(frame.clone()),
            // Highlight-only: rows are unchanged, but record the selection just
            // painted so the no-op gate above compares against it, not a stale one.
            Ok(()) => painted.map(|mut painted| {
                painted.selected = frame.selected;
                painted
            }),
            Err(_) => None,
        };
        if result.is_ok() {
            self.targets = targets;
        }
        // A failed paint left the document stale: keep the card dirty so the next tick that
        // reaches `update` retries. No timer is armed; the caller logs each error rate-limited.
        if result.is_err() {
            self.dirty = true;
            self.projected_settings = None;
        }
        self.frame = Some(frame);
        result
    }

    /// Moves a pending show to visible once its hold delay has passed. Returns true when the card
    /// became visible in this call. A card that is already visible, or has no pending show, is untouched.
    fn advance_show(&mut self, now: Instant) -> bool {
        if self.show_at.is_some_and(|at| now >= at) {
            self.show_at = None;
            self.visible = true;
            self.dirty = true;
            return true;
        }
        false
    }

    /// Records one snapshot. Returns true when the card must hide now.
    fn apply(&mut self, frame: SwitcherFrame, now: Instant) -> bool {
        if !frame.open {
            let was_visible = self.visible;
            let surfaces = std::mem::take(&mut self.surfaces);
            *self = Self {
                surfaces,
                ..Self::default()
            };
            return was_visible;
        }
        let immediate = frame.immediate;
        // A repeated snapshot (same selection, same preview generations) changes nothing on screen.
        if self
            .frame
            .as_ref()
            .is_none_or(|held| !held.same_content(&frame))
        {
            self.dirty = true;
        }
        self.frame = Some(frame);
        if immediate {
            self.show_at = None;
            self.visible = true;
        } else if !self.visible && self.show_at.is_none() {
            self.show_at = Some(now + HOLD_DELAY);
        }
        false
    }

    /// `previous` is the frame whose rows the document shows, used to skip rewriting thumbnails
    /// the document already holds. Only read when `rows_changed` is set.
    #[allow(clippy::too_many_arguments)]
    fn paint_and_show(
        &mut self,
        runtime: &mut SurfaceRuntime,
        frame: &SwitcherFrame,
        rows_changed: bool,
        previous: Option<&SwitcherFrame>,
        targets: &[(Rect, f32)],
        settings: Option<&SettingsSnapshot>,
        icons: SwitcherIcons<'_>,
    ) -> Result<(), UiBackendError> {
        let old_len = self.surfaces.len();
        while self.surfaces.len() > targets.len() {
            if let Some(surface) = self.surfaces.pop() {
                let _ = runtime.destroy(surface);
            }
        }
        while self.surfaces.len() < targets.len() {
            let surface = create(runtime)?;
            self.surfaces.push(surface);
        }
        let (width, height) = card_size(frame.entries.len());
        let project_settings = self.projected_settings.as_ref() != settings;
        let SwitcherIcons {
            applications,
            mut loader,
        } = icons;
        for (index, &(output, scale)) in targets.iter().enumerate() {
            let surface = self.surfaces[index];
            let fresh = index >= old_len;
            let scale = runtime.apply_output_scale(surface, scale)?;
            let width = (width as f32 * scale).round() as i32;
            let height = (height as f32 * scale).round() as i32;
            let card = placement(output, width, height);
            if let Some(settings) = settings {
                // The projection is a pure function of the settings, so unchanged settings leave
                // the document as it is and the cycle skips the whole-document rewrite.
                if project_settings || fresh {
                    runtime.with_document(surface, |document| {
                        settings_projection::project(document, settings, SurfaceKind::Switcher)
                    })?;
                }
                let (opacity, blur) = settings_projection::surface_backdrop_percents(settings);
                runtime.set_popup_backdrop(surface, Some((opacity, blur)))?;
            }
            let icon_px = switcher_icon_device_px(scale);
            let surface_rows_changed = rows_changed || fresh;
            let surface_previous = if fresh { None } else { previous };
            runtime.with_document(surface, |document| {
                if surface_rows_changed {
                    paint_scaled(
                        document,
                        frame,
                        surface_previous,
                        SwitcherIcons {
                            applications,
                            loader: loader.as_deref_mut(),
                        },
                        icon_px,
                    )
                } else {
                    // Same rows: only the highlight moved, so the row nodes keep what they show.
                    paint_highlight(document, frame)
                }
            })?;
            runtime.move_resize(
                surface,
                card.x,
                card.y,
                card.width as u32,
                card.height as u32,
            )?;
            runtime.show(surface)?;
            runtime.redraw(surface)?;
        }
        self.projected_settings = settings.cloned();
        Ok(())
    }
}

/// Hides every retained surface, attempting all of them even if one hide fails.
fn hide_all(
    runtime: &mut SurfaceRuntime,
    surfaces: &[SurfaceHandle],
) -> Result<(), UiBackendError> {
    let mut first_error = None;
    for &surface in surfaces {
        if let Err(error) = runtime.hide(surface)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn create(runtime: &mut SurfaceRuntime) -> Result<SurfaceHandle, UiBackendError> {
    let document = decode_document(COMPILED_UI).map_err(UiBackendError::Document)?;
    let (width, height) = card_size(ROWS);
    runtime.create_surface(
        UiTemplate::new(document),
        SurfaceConfig {
            width: width as u32,
            height: height as u32,
            title: "FlameWM switcher".to_owned(),
            role: SurfaceRole::Overlay,
            input: SurfaceInputMode::PassThrough,
            initially_visible: false,
            x: 0,
            y: 0,
        },
    )
}

/// Largest preview box inside a row; the row keeps its height, a thumbnail never grows it.
const THUMB_BOX_W: f32 = 64.0;
const THUMB_BOX_H: f32 = 36.0;

/// Opacity of a minimised or other-workspace preview. Not a CSS token: the UI compiler accepts only colour and length custom properties.
pub const HIDDEN_PREVIEW_OPACITY: f32 = 0.45;

/// Small label on a row whose window is not on screen; empty for a visible window.
fn state_label(entry: &SwitcherEntry) -> &'static str {
    if entry.minimised {
        "minimised"
    } else if entry.other_workspace {
        "other workspace"
    } else {
        ""
    }
}

/// Display size for a `w` x `h` preview fitted into the row box. Never upscales.
#[must_use]
pub fn thumb_fit(w: u32, h: u32) -> (f32, f32) {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let scale = (THUMB_BOX_W / w).min(THUMB_BOX_H / h).min(1.0);
    (w * scale, h * scale)
}

/// Moves the highlight to the selected row's slot in the visible window.
fn paint_highlight(
    document: &mut impl UiDocumentAccess,
    frame: &SwitcherFrame,
) -> Result<(), String> {
    let window = visible_window(frame.entries.len(), frame.selected);
    let highlight = frame
        .selected
        .min(frame.entries.len().saturating_sub(1))
        .saturating_sub(window.start);
    document.position(
        "switcher-highlight",
        0.0,
        (highlight as i32 * ROW_HEIGHT) as f32,
    )
}

/// The preview the row in `slot` shows in `previous`, the frame painted last. `None` when that row
/// showed an icon or no row.
fn shown_preview(previous: Option<&SwitcherFrame>, slot: usize) -> Option<&SwitcherPreview> {
    let previous = previous?;
    let window = visible_window(previous.entries.len(), previous.selected);
    let index = window.start + slot;
    if index >= window.end {
        return None;
    }
    previous.previews.get(index).and_then(Option::as_ref)
}

/// Device-pixel row icon edge for the card at effective output `scale` (the
/// value `apply_output_scale` returned in `paint_and_show`, i.e. the scale the
/// CSS 20px icon lives under). Identical to [`SWITCHER_ICON_PX`] at 100%.
#[must_use]
fn switcher_icon_device_px(scale: f32) -> u32 {
    ((SWITCHER_ICON_PX as f32 * scale).round() as u32).max(1)
}

/// 100%-scale paint entry retained for the row tests below; production goes
/// through [`paint_scaled`] with the card's effective output scale.
#[cfg(test)]
fn paint(
    document: &mut impl UiDocumentAccess,
    frame: &SwitcherFrame,
    previous: Option<&SwitcherFrame>,
    icons: SwitcherIcons<'_>,
) -> Result<(), String> {
    paint_scaled(document, frame, previous, icons, SWITCHER_ICON_PX)
}

fn paint_scaled(
    document: &mut impl UiDocumentAccess,
    frame: &SwitcherFrame,
    previous: Option<&SwitcherFrame>,
    icons: SwitcherIcons<'_>,
    icon_px: u32,
) -> Result<(), String> {
    paint_highlight(document, frame)?;
    let SwitcherIcons {
        applications,
        mut loader,
    } = icons;
    let window = visible_window(frame.entries.len(), frame.selected);
    let ids = row_node_ids();
    for (slot, node) in ids.iter().enumerate().take(ROWS) {
        let row = slot + 1;
        let (row_id, label_id, icon_id, thumb_id, state_id) =
            (&node.row, &node.label, &node.icon, &node.thumb, &node.state);
        let index = window.start + slot;
        match frame.entries.get(index).filter(|_| index < window.end) {
            Some(entry) => {
                document.text_ref(label_id, row_label(entry))?;
                document.visible(row_id, true)?;
                let hidden = entry.minimised || entry.other_workspace;
                let dim = if hidden { HIDDEN_PREVIEW_OPACITY } else { 1.0 };
                document.opacity(icon_id, dim)?;
                document.opacity(thumb_id, dim)?;
                document.text_ref(state_id, state_label(entry))?;
                document.visible(state_id, hidden)?;
                if let Some(preview) = frame.previews.get(index).and_then(Option::as_ref) {
                    let (w, h) = thumb_fit(preview.width, preview.height);
                    // The slot already holds this exact buffer when the last paint showed the same
                    // `Arc` at the same size: it is written once per buffer, not once per paint.
                    let already_shown = shown_preview(previous, slot).is_some_and(|shown| {
                        shown.width == preview.width
                            && shown.height == preview.height
                            && Arc::ptr_eq(&shown.pixels, &preview.pixels)
                    });
                    if !already_shown {
                        // Shared pixels: the document keeps the same buffer, so the upload never
                        // copies preview bytes.
                        document.image_rgba8_shared(
                            thumb_id,
                            preview.source(),
                            preview.width,
                            preview.height,
                            Arc::clone(&preview.pixels),
                        )?;
                    }
                    document.size(thumb_id, w, h)?;
                    document.visible(icon_id, false)?;
                    document.visible(thumb_id, true)?;
                } else {
                    document.visible(icon_id, true)?;
                    document.visible(thumb_id, false)?;
                    let name = switcher_icon_name(&entry.app_id, applications);
                    crate::async_projection::schedule_visible(
                        document,
                        icon_id,
                        &mut loader,
                        IconTarget::SwitcherRow(row as u8),
                        &name,
                        icon_px,
                        icon_px,
                    )?;
                }
            }
            None => document.visible(row_id, false)?,
        }
    }
    Ok(())
}

/// Node ids for one switcher row. They depend only on the row number, so they are formatted once
/// instead of four times per row on every selection change.
struct RowNodeIds {
    row: String,
    label: String,
    icon: String,
    thumb: String,
    state: String,
}

fn row_node_ids() -> &'static [RowNodeIds; ROWS] {
    static IDS: OnceLock<[RowNodeIds; ROWS]> = OnceLock::new();
    IDS.get_or_init(|| {
        std::array::from_fn(|slot| {
            let row = slot + 1;
            RowNodeIds {
                row: format!("switcher-row-{row}"),
                label: format!("switcher-row-{row}-label"),
                icon: format!("switcher-row-{row}-icon"),
                thumb: format!("switcher-row-{row}-thumb"),
                state: format!("switcher-row-{row}-state"),
            }
        })
    })
}

#[cfg(test)]
mod row_node_id_tests {
    use super::row_node_ids;

    #[test]
    fn row_ids_match_the_formatted_row_names() {
        let ids = row_node_ids();
        assert_eq!(ids[0].row, "switcher-row-1");
        assert_eq!(ids[0].state, "switcher-row-1-state");
        assert_eq!(ids[7].icon, "switcher-row-8-icon");
        assert_eq!(ids[7].thumb, "switcher-row-8-thumb");
    }
}

#[cfg(test)]
mod tests {

    /// The card markup is compiled once at startup; a duplicate `id` makes the whole document
    /// fail to build and the Alt+Tab card is then never shown (the shell only logs it).
    #[test]
    fn switcher_markup_has_unique_ids_and_every_row_id_paint_writes() {
        let html = include_str!("../../../ui/shell/switcher.html");
        let mut ids: Vec<&str> = Vec::new();
        for part in html.split("id=\"").skip(1) {
            ids.push(part.split('"').next().unwrap_or_default());
        }
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        let before = sorted.len();
        sorted.dedup();
        assert_eq!(
            before,
            sorted.len(),
            "duplicate ids in switcher.html: {ids:?}"
        );
        for row in 1..=ROWS {
            for suffix in ["", "-label", "-icon", "-thumb", "-state"] {
                let id = format!("switcher-row-{row}{suffix}");
                assert!(ids.contains(&id.as_str()), "switcher.html lacks id {id}");
            }
        }
        assert!(ids.contains(&"switcher-highlight"));
        // `text_ref` needs an existing text child: the markup carries a zero-width space.
        for row in 1..=ROWS {
            for suffix in ["-label", "-state"] {
                let open = format!("id=\"switcher-row-{row}{suffix}\"");
                let at = html.find(&open).expect("id present");
                let tail = &html[at..];
                let body = &tail[tail.find('>').expect("tag end") + 1..];
                assert!(
                    !body.starts_with('<'),
                    "switcher-row-{row}{suffix} has no text child (use &#8203;)"
                );
            }
        }
    }
    use super::*;

    fn entry(title: &str, app_id: &str) -> SwitcherEntry {
        SwitcherEntry {
            title: title.to_owned(),
            app_id: app_id.to_owned(),
            minimised: false,
            other_workspace: false,
            thumb: None,
        }
    }

    fn thumb_entry(generation: u64, rgba: Vec<u8>) -> SwitcherEntry {
        SwitcherEntry {
            title: String::new(),
            app_id: String::new(),
            minimised: false,
            other_workspace: false,
            thumb: Some(SwitcherThumb {
                width: 1,
                height: 1,
                generation,
                rgba: Arc::new(rgba),
            }),
        }
    }

    fn switcher_row(title: &str, minimised: bool, other_workspace: bool) -> SwitcherEntry {
        SwitcherEntry {
            title: title.to_owned(),
            app_id: String::new(),
            thumb: None,
            minimised,
            other_workspace,
        }
    }

    // A minimised or other-workspace row dims its preview and names its state; a visible row does neither.
    #[test]
    fn hidden_rows_dim_their_preview_and_name_their_state() {
        let frame = SwitcherFrame {
            open: true,
            immediate: false,
            selected: 0,
            entries: vec![
                switcher_row("Visible", false, false),
                switcher_row("Minimised", true, false),
                switcher_row("Elsewhere", false, true),
            ],
            previews: vec![None, None, None],
        };
        let mut inner = crate::test_recorder::NullDocument;
        let mut doc = crate::test_recorder::Recording::new(&mut inner);
        let no_icons = SwitcherIcons {
            applications: &[],
            loader: None,
        };
        paint(&mut doc, &frame, None, no_icons).expect("paint");
        let rec = &doc.recorded;
        assert_eq!(rec.opacities.get("switcher-row-1-thumb"), Some(&1.0));
        assert_eq!(
            rec.opacities.get("switcher-row-2-thumb"),
            Some(&HIDDEN_PREVIEW_OPACITY)
        );
        assert_eq!(
            rec.opacities.get("switcher-row-3-icon"),
            Some(&HIDDEN_PREVIEW_OPACITY)
        );
        assert_eq!(rec.visible.get("switcher-row-1-state"), Some(&false));
        assert_eq!(
            rec.texts.get("switcher-row-2-state").map(String::as_str),
            Some("minimised")
        );
        assert_eq!(
            rec.texts.get("switcher-row-3-state").map(String::as_str),
            Some("other workspace")
        );
    }

    // A tracked preview is identified by generation: the record keeps no pixels and an equal repeat matches.
    #[test]
    fn applied_record_matches_tracked_previews_without_pixels() {
        let signal = vec![thumb_entry(7, vec![9, 9, 9, 255])];
        let applied = AppliedSwitcher::record(true, false, 0, &signal);
        assert!(applied.entries[0]
            .thumb
            .as_ref()
            .is_some_and(|t| t.rgba.is_empty()));
        assert!(applied.matches(true, false, 0, &signal));
        let mut reference = thumb_entry(7, Vec::new());
        assert!(applied.matches(true, false, 0, std::slice::from_ref(&reference)));
        assert!(!applied.matches(true, false, 1, &signal));
        reference.thumb = None;
        assert!(!applied.matches(true, false, 0, std::slice::from_ref(&reference)));
    }

    // Regression: an unchanged preview arrives as a reference and the shell reuses the same
    // buffer handle, so resolution and repaint never copy preview bytes.
    #[test]
    fn thumb_cache_reuses_pixels_for_reference_entries() {
        let mut cache = SwitcherThumbCache::default();
        let mut first = vec![thumb_entry(5, vec![1, 2, 3, 255])];
        let fresh = cache.resolve(&mut first);
        let fresh = fresh[0].as_ref().expect("fresh preview");
        assert_eq!(*fresh.pixels, vec![1, 2, 3, 255]);
        assert_eq!(fresh.source(), "switcher-thumb-1x1-g5");
        assert!(
            first[0].thumb.as_ref().is_some_and(|t| t.rgba.is_empty()),
            "the entry keeps metadata only"
        );

        let mut again = vec![thumb_entry(5, Vec::new())];
        let reused = cache.resolve(&mut again);
        let reused = reused[0].as_ref().expect("cached preview");
        assert!(
            Arc::ptr_eq(&fresh.pixels, &reused.pixels),
            "a reference shares the cached buffer instead of copying it"
        );
    }

    // Regression: the cache keeps only generations the latest snapshot names; a missing one
    // yields no preview instead of an empty image.
    #[test]
    fn thumb_cache_prunes_unnamed_generations_and_drops_missing_references() {
        let mut cache = SwitcherThumbCache::default();
        let named = cache.resolve(&mut [
            thumb_entry(5, vec![1, 2, 3, 255]),
            thumb_entry(6, vec![0; 4]),
        ]);
        assert!(named.iter().all(Option::is_some));
        assert_eq!(cache.len(), 2);

        let kept = cache.resolve(&mut [thumb_entry(6, Vec::new())]);
        assert_eq!(cache.len(), 1, "generation 5 is no longer named");
        assert!(kept[0].is_some());

        let mut stale = vec![thumb_entry(5, Vec::new())];
        assert!(cache.resolve(&mut stale)[0].is_none());
        assert_eq!(stale[0].thumb, None);

        cache.resolve(&mut []);
        assert!(cache.is_empty(), "a closed snapshot names nothing");
    }

    // LEGACY-DEFAULT: pixels with generation 0 (older WMs) render directly, uncached.
    #[test]
    fn thumb_cache_leaves_untracked_pixels_alone() {
        let mut cache = SwitcherThumbCache::default();
        let mut rows = vec![thumb_entry(0, vec![9, 9, 9, 255])];
        let previews = cache.resolve(&mut rows);
        assert_eq!(
            previews[0].as_ref().map(|p| p.pixels.as_ref().clone()),
            Some(vec![9, 9, 9, 255])
        );
        assert_eq!(cache.len(), 0);
    }

    fn frame(open: bool, immediate: bool, count: usize) -> SwitcherFrame {
        SwitcherFrame {
            open,
            immediate,
            selected: 0,
            entries: (0..count).map(|i| entry(&format!("w{i}"), "")).collect(),
            previews: vec![None; count],
        }
    }

    #[test]
    fn window_scrolls_only_past_the_visible_rows() {
        assert_eq!(visible_window(3, 2), 0..3);
        assert_eq!(visible_window(20, 0), 0..8);
        assert_eq!(visible_window(20, 7), 0..8);
        assert_eq!(visible_window(20, 8), 1..9);
        assert_eq!(visible_window(20, 19), 12..20);
        assert_eq!(visible_window(0, 0), 0..0);
    }

    #[test]
    fn card_height_follows_the_visible_row_count() {
        assert_eq!(
            card_size(1),
            (CARD_WIDTH, CARD_CHROME + LIST_GAP + ROW_HEIGHT)
        );
        assert_eq!(
            card_size(50).1,
            CARD_CHROME + LIST_GAP + ROW_HEIGHT * ROWS as i32
        );
    }

    #[test]
    fn card_centres_on_the_output_and_clamps() {
        let output = Rect::new(1920, 0, 1000, 800);
        assert_eq!(placement(output, 400, 200), Rect::new(2220, 300, 400, 200));
        assert_eq!(placement(output, 2000, 2000), Rect::new(1920, 0, 1000, 800));
    }

    fn output(
        id: &str,
        geometry: Rect,
        connected: bool,
        scale_percent: u16,
    ) -> flamewm_api::display::OutputSnapshot {
        flamewm_api::display::OutputSnapshot {
            id: flamewm_api::OutputId::new(id),
            connector: id.to_owned(),
            edid_identity: String::new(),
            connected,
            primary: false,
            geometry,
            current_mode: flamewm_api::ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: scale_percent,
            rotation: flamewm_api::display::Rotation::Normal,
        }
    }

    #[test]
    fn switcher_targets_accept_one_output_or_many() {
        let left = Rect::new(0, 0, 1920, 1080);
        assert_eq!(
            (left, 1.0).switcher_targets(),
            vec![(left, 1.0)],
            "a single output keeps the legacy one-target paint"
        );
        let both = vec![(left, 1.0), (Rect::new(1920, 0, 1280, 1024), 1.5)];
        assert_eq!(both.clone().switcher_targets(), both);
    }

    #[test]
    fn output_targets_include_every_active_output_with_a_positive_size() {
        let mut snapshot = ShellSnapshot::default();
        let left = Rect::new(0, 0, 1920, 1080);
        let right = Rect::new(1920, 0, 1280, 1024);
        snapshot.displays.outputs = vec![
            output("LEFT", left, true, 100),
            output("OFF", Rect::new(0, 0, 800, 600), false, 100),
            output("ZERO", Rect::new(0, 0, 0, 1080), true, 100),
            output("RIGHT", right, true, 150),
        ];
        assert_eq!(
            output_targets(&snapshot),
            vec![(left, 1.0), (right, 1.5)],
            "disconnected and zero-size outputs stay excluded"
        );
        // Every active output gets the same card, centred on its own rectangle.
        let (width, height) = card_size(2);
        assert_eq!(
            placement(left, width, height),
            Rect::new(750, 488, 420, 104)
        );
        assert_eq!(
            placement(right, width, height),
            Rect::new(2350, 460, 420, 104)
        );
        snapshot.displays.outputs.clear();
        assert_eq!(output_targets(&snapshot), Vec::new());
    }

    #[test]
    fn row_label_prefers_title_then_app_class() {
        assert_eq!(row_label(&entry("Files", "org.files")), "Files");
        assert_eq!(row_label(&entry("", "org.files")), "org.files");
        assert_eq!(row_label(&entry("", "")), "Window");
    }

    #[test]
    fn non_immediate_open_waits_for_the_hold_delay() {
        let mut controller = SwitcherController::default();
        let now = Instant::now();
        assert!(!controller.apply(frame(true, false, 3), now));
        assert_eq!(controller.deadline(), Some(now + HOLD_DELAY));
        assert!(!controller.visible, "not shown before the delay");
    }

    #[test]
    fn immediate_open_shows_without_waiting() {
        let mut controller = SwitcherController::default();
        controller.apply(frame(true, true, 3), Instant::now());
        assert!(controller.visible);
        assert_eq!(controller.deadline(), None);
    }

    // Idle repaint guard: a repeated snapshot with the same selection and preview generations
    // marks nothing dirty, while a selection move still repaints.
    #[test]
    fn repeated_snapshot_does_not_repaint() {
        let mut controller = SwitcherController::default();
        let now = Instant::now();
        controller.apply(frame(true, true, 2), now);
        controller.dirty = false;
        controller.apply(frame(true, true, 2), now);
        assert!(!controller.dirty, "an identical snapshot repaints nothing");
        let mut moved = frame(true, true, 2);
        moved.selected = 1;
        controller.apply(moved, now);
        assert!(controller.dirty, "a selection move repaints");
    }

    #[test]
    fn quick_tap_close_cancels_the_pending_show() {
        let mut controller = SwitcherController::default();
        let now = Instant::now();
        controller.apply(frame(true, false, 3), now);
        let hide = controller.apply(frame(false, false, 0), now);
        assert!(!hide, "a card that never showed has nothing to hide");
        assert_eq!(controller.deadline(), None);
        assert!(controller.frame.is_none());
    }

    // The hold delay ends on its own: the pending show fires at its deadline with no further
    // snapshot or input, and then there is no deadline left to wake for.
    #[test]
    fn pending_show_fires_at_its_deadline_without_input() {
        let mut controller = SwitcherController::default();
        let now = Instant::now();
        controller.apply(frame(true, false, 3), now);
        let just_before = (now + HOLD_DELAY)
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert!(!controller.advance_show(just_before));
        assert!(!controller.visible);
        assert!(controller.advance_show(now + HOLD_DELAY));
        assert!(controller.visible && controller.dirty);
        assert_eq!(controller.deadline(), None, "no wake is armed once shown");
        assert!(!controller.advance_show(now + HOLD_DELAY * 2), "shows once");
    }

    // An immediate snapshot that arrives during the hold shows the card now and drops the wait.
    #[test]
    fn immediate_snapshot_supersedes_a_pending_hold() {
        let mut controller = SwitcherController::default();
        let now = Instant::now();
        controller.apply(frame(true, false, 3), now);
        controller.apply(frame(true, true, 3), now + Duration::from_millis(10));
        assert!(controller.visible);
        assert_eq!(controller.deadline(), None);
    }

    // Single window: the WM never opens the switcher below two windows, so no open snapshot
    // arrives and the card stays hidden. A close without an open is a no-op.
    #[test]
    fn close_without_an_open_card_is_a_no_op() {
        let mut controller = SwitcherController::default();
        assert!(!controller.apply(frame(false, false, 0), Instant::now()));
        assert!(!controller.visible);
        assert_eq!(controller.deadline(), None);
    }

    #[test]
    fn fullscreen_focus_output_needs_a_focused_fullscreen_window() {
        // (focused, fullscreen, output)
        let picked = fullscreen_focus_output([
            (false, true, 1),
            (true, false, 2),
            (true, true, 3),
            (true, true, 4),
        ]);
        assert_eq!(picked, Some(3), "first focused fullscreen window wins");
        assert_eq!(fullscreen_focus_output([(true, false, 2)]), None);
        assert_eq!(
            fullscreen_focus_output(Vec::<(bool, bool, u8)>::new()),
            None
        );
    }

    #[test]
    fn close_after_show_requests_a_hide() {
        let mut controller = SwitcherController::default();
        controller.apply(frame(true, true, 2), Instant::now());
        assert!(controller.apply(frame(false, false, 0), Instant::now()));
        assert!(!controller.visible);
    }

    #[test]
    fn switcher_row_icons_are_image_nodes_with_row_ids() {
        let html = include_str!("../../../ui/shell/switcher.html");
        for row in 1..=ROWS {
            let open = format!("<img id=\"switcher-row-{row}-icon\"");
            assert!(html.contains(&open), "row {row} icon must be an img node");
        }
    }

    #[test]
    fn switcher_row_icon_target_maps_to_its_node_and_surface() {
        use crate::icon_loader::DependentSurface;
        assert_eq!(
            crate::async_projection::icon_node_id_for_target(IconTarget::SwitcherRow(3)),
            "switcher-row-3-icon"
        );
        assert_eq!(
            IconLoader::dependent_surface(IconTarget::SwitcherRow(1)),
            DependentSurface::Switcher
        );
    }

    fn app(id: &str, icon: &str, wm_class: &str) -> DesktopApplication {
        DesktopApplication {
            id: flamewm_api::DesktopAppId::new(id),
            name: id.to_owned(),
            generic_name: String::new(),
            comment: String::new(),
            startup_wm_class: wm_class.to_owned(),
            argv: Vec::new(),
            keywords: Vec::new(),
            icon_name: icon.to_owned(),
            categories: Vec::new(),
        }
    }

    // A known appId asks its desktop icon for its own row; the name resolves by id, then by
    // StartupWMClass.
    #[test]
    fn known_app_id_requests_its_desktop_icon_on_the_row() {
        assert_eq!(
            switcher_icon_name(
                "org.switcher.Files",
                &[app("org.switcher.Files", "files-icon", "")]
            ),
            "files-icon"
        );
        assert_eq!(
            switcher_icon_name(
                "editor-wm",
                &[app("org.switcher.Editor", "editor-icon", "editor-wm")]
            ),
            "editor-icon"
        );

        let _guard = crate::async_projection::icon_test_lock().lock();
        crate::async_projection::test_reset_icon_bindings();
        let applications = vec![app("org.switcher.Files", "switcher-test-files-icon", "")];
        let frame = SwitcherFrame {
            open: true,
            immediate: true,
            selected: 0,
            entries: vec![entry("Files", "org.switcher.Files")],
            previews: vec![None],
        };
        let (mut loader, requests) = crate::icon_loader::test_loader();
        let mut inner = crate::test_recorder::NullDocument;
        let mut doc = crate::test_recorder::Recording::new(&mut inner);
        let icons = SwitcherIcons {
            applications: &applications,
            loader: Some(&mut loader),
        };
        paint(&mut doc, &frame, None, icons).expect("paint");
        assert!(loader.is_pending(
            IconTarget::SwitcherRow(1),
            "switcher-test-files-icon",
            SWITCHER_ICON_PX,
            SWITCHER_ICON_PX
        ));
        assert!(matches!(
            requests.try_recv(),
            Ok(crate::icon_loader::WorkerMsg::Icon(req))
                if req.target == IconTarget::SwitcherRow(1) && req.name == "switcher-test-files-icon"
        ));
    }

    // An unknown or empty appId requests the generic application glyph, never a brand icon.
    #[test]
    fn unknown_app_id_falls_back_to_the_generic_application_icon() {
        assert_eq!(
            switcher_icon_name("org.switcher.Missing", &[]),
            GENERIC_APP_ICON
        );
        assert_eq!(switcher_icon_name("", &[]), GENERIC_APP_ICON);

        let _guard = crate::async_projection::icon_test_lock().lock();
        crate::async_projection::test_reset_icon_bindings();
        let frame = SwitcherFrame {
            open: true,
            immediate: true,
            selected: 0,
            entries: vec![entry("Missing", "org.switcher.Missing")],
            previews: vec![None],
        };
        let (mut loader, _requests) = crate::icon_loader::test_loader();
        let mut inner = crate::test_recorder::NullDocument;
        let mut doc = crate::test_recorder::Recording::new(&mut inner);
        let icons = SwitcherIcons {
            applications: &[],
            loader: Some(&mut loader),
        };
        paint(&mut doc, &frame, None, icons).expect("paint");
        assert!(loader.is_pending(
            IconTarget::SwitcherRow(1),
            GENERIC_APP_ICON,
            SWITCHER_ICON_PX,
            SWITCHER_ICON_PX
        ));
    }
}
