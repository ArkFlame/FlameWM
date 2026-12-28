//! Volume and brightness OSD: one retained overlay surface driven by the system snapshot.
//!
//! The surface is created lazily on the first visible change, never shown for a
//! kind's baseline snapshot, and hidden at the single deadline. No timer is owned
//! here; the shell loop must wake at [`OsdController::deadline`].

use std::time::{Duration, Instant};

use flamewm_api::settings::{SettingValue, SettingsSnapshot};
use flamewm_api::Rect;
use flamewm_ui_x11::{
    decode_document, SurfaceConfig, SurfaceHandle, SurfaceInputMode, SurfaceRole, SurfaceRuntime,
    UiBackendError, UiDocumentAccess, UiTemplate,
};

use crate::settings_projection::{self, SurfaceKind};

const COMPILED_UI: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-osd.rwr"));

pub const OSD_WIDTH: i32 = 215;
pub const OSD_HEIGHT: i32 = 37;
pub const TRACK_W: i32 = 129;
pub const TRACK_H: i32 = 5;
pub const HOLD: Duration = Duration::from_millis(1200);
pub const FADE: Duration = Duration::from_millis(180);
/// Workspace card hold. With [`FADE`] the card is gone 800 ms after the switch.
pub const WORKSPACE_HOLD: Duration = Duration::from_millis(620);
/// Settings key that turns the workspace switch card on. Default off.
pub const WORKSPACE_OSD_KEY: &str = "workspaceOsd";

/// Which system value the card shows. Each kind keeps its own baseline, so a
/// volume change never re-shows a stale brightness level and vice versa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Brightness,
    /// Default input (microphone) mute state; the card shows "On" or "Muted", never a percent.
    Microphone,
}

impl OsdKind {
    fn slot(self) -> usize {
        match self {
            Self::Volume => 0,
            Self::Brightness => 1,
            Self::Microphone => 2,
        }
    }
}

/// One level as the shell observes it in the snapshot, clamped to the live cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub kind: OsdKind,
    /// Percent as shown and scaled: volume against `max`, brightness against 100.
    pub volume: u8,
    pub muted: bool,
    /// Full-track percent: the live volume cap, or 100 for brightness.
    pub max: u8,
}

impl Level {
    /// `volume` is the sink's real level, never clamped: the card must show what the sink holds.
    /// `max` is the live volume cap (`AudioSettings::max_percent`): 150 with raise maximum, else
    /// 100. It only sets the full-track scale, so lowering the cap moves no observed level.
    #[must_use]
    pub fn new(volume: u8, muted: bool, max: u8) -> Self {
        Self {
            kind: OsdKind::Volume,
            volume,
            muted,
            max,
        }
    }

    /// Panel backlight percentage (`0..=100`); never muted.
    #[must_use]
    pub fn brightness(percent: u8) -> Self {
        Self {
            kind: OsdKind::Brightness,
            volume: percent.min(100),
            muted: false,
            max: 100,
        }
    }

    /// Default input mute state. A live input shows a full track labelled "On"; a muted one an
    /// empty track labelled "Muted". Only the mute flag is observed, so input volume moves no card.
    #[must_use]
    pub fn microphone(muted: bool) -> Self {
        Self {
            kind: OsdKind::Microphone,
            volume: 100,
            muted,
            max: 100,
        }
    }

    /// Filled track width in logical px, full at `max`. Muted shows an empty track.
    #[must_use]
    pub fn fill_width(self) -> i32 {
        if self.muted || self.max == 0 {
            return 0;
        }
        (i32::from(self.volume) * TRACK_W / i32::from(self.max)).min(TRACK_W)
    }

    /// Card text: `"Muted"`, else the percent. Written into `buf` rather than a fresh `String`:
    /// the OSD paints on every key repeat, so it formats into stack storage and hands the document
    /// a borrow, which only copies when the text actually changed. `buf` is four bytes, enough for
    /// `"255%"` (the largest `u8` volume plus the percent sign).
    fn label_ref(self, buf: &mut [u8; 4]) -> &str {
        if self.muted {
            return "Muted";
        }
        if self.kind == OsdKind::Microphone {
            return "On";
        }
        let mut value = u32::from(self.volume);
        let mut divisor = 100;
        let mut len = 0;
        let mut started = false;
        for _ in 0..3 {
            let digit = (value / divisor) as u8;
            value %= divisor;
            if digit != 0 || started || divisor == 1 {
                buf[len] = b'0' + digit;
                len += 1;
                started = true;
            }
            divisor /= 10;
        }
        buf[len] = b'%';
        len += 1;
        // Only ASCII digits and '%' were written, so the slice is valid UTF-8.
        std::str::from_utf8(&buf[..len]).unwrap_or("")
    }
}

/// The levels one shell turn feeds the card. A `None` kind has nothing to show this turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Feed {
    pub volume: Option<Level>,
    pub brightness: Option<Level>,
    pub microphone: Option<Level>,
}

/// One output as the OSD sees it: geometry, shell scale, and identity flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsdOutput {
    pub geometry: Rect,
    pub scale_percent: u16,
    pub primary: bool,
    pub connected: bool,
}

/// Output the card centres on: the preferred output (the pointer output, or the shown panel's
/// output), else the snapshot primary, else the first connected output, else the first output.
/// `None` only when there are no outputs at all.
#[must_use]
pub fn target_output(panel: Option<OsdOutput>, outputs: &[OsdOutput]) -> Option<OsdOutput> {
    panel
        .or_else(|| outputs.iter().copied().find(|output| output.primary))
        .or_else(|| outputs.iter().copied().find(|output| output.connected))
        .or_else(|| outputs.first().copied())
}

/// Device-px size of the card at one output scale (rounded per axis, at least one pixel).
#[must_use]
pub fn device_size(scale: f32) -> (u32, u32) {
    // A zero extent is an X protocol error (BadValue) at `move_resize`, so a scale small enough
    // to round an axis down to zero (or a non-finite one) still yields a one-pixel window.
    (
        ((OSD_WIDTH as f32 * scale).round() as u32).max(1),
        ((OSD_HEIGHT as f32 * scale).round() as u32).max(1),
    )
}

/// Card rect centred on the full `output` geometry (not the strut-reduced work
/// area), clamped so it never leaves the output. Signed origins are preserved.
#[must_use]
pub fn placement(output: Rect, scale: f32) -> Rect {
    let (width, height) = device_size(scale);
    let width = i32::try_from(width).unwrap_or(i32::MAX);
    let height = i32::try_from(height).unwrap_or(i32::MAX);
    let x = output
        .x
        .saturating_add(output.width.saturating_sub(width).div_euclid(2));
    let y = output
        .y
        .saturating_add(output.height.saturating_sub(height).div_euclid(2));
    let max_x = output
        .x
        .saturating_add(output.width)
        .saturating_sub(width)
        .max(output.x);
    let max_y = output
        .y
        .saturating_add(output.height)
        .saturating_sub(height)
        .max(output.y);
    Rect::new(
        x.clamp(output.x, max_x),
        y.clamp(output.y, max_y),
        width,
        height,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Hold,
    Fade,
}

/// Coalescing state: one deadline shared by every change.
#[derive(Debug)]
pub struct OsdState {
    /// Last observed level per `OsdKind` slot; the first observation of each kind is a baseline.
    last: [Option<Level>; 3],
    /// Last observed active workspace index; the first observation is the baseline.
    last_workspace: Option<usize>,
    stage: Stage,
    deadline: Option<Instant>,
    /// Fade after the hold; `ZERO` under reducedMotion, so the card hides at the end of its hold.
    fade: Duration,
    /// Output whose brightness `last[Brightness]` describes. A switch re-baselines it, so the
    /// pointer crossing onto another monitor never shows a card for a level it did not change.
    brightness_source: Option<String>,
    /// Default output sink whose level `last[Volume]` describes. A switch, or the sink vanishing
    /// (a session drop or VT switch), re-baselines it: the sink coming back is not a user change.
    volume_sink: Option<String>,
    /// Default input source whose mute state `last[Microphone]` describes. A different source
    /// re-baselines it, so a new default microphone never shows a card for a state it did not change.
    input_source: Option<String>,
}

impl OsdState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            last: [None, None, None],
            last_workspace: None,
            stage: Stage::Hold,
            deadline: None,
            fade: FADE,
            brightness_source: None,
            volume_sink: None,
            input_source: None,
        }
    }

    /// Applies `flamewm_api::motion::motion_scale` (hundredths; 0 = reducedMotion, no fade).
    pub fn set_motion(&mut self, scale: u16) {
        self.fade = if scale == 0 {
            Duration::ZERO
        } else {
            FADE * 100 / u32::from(scale)
        };
    }

    /// Names the output the next brightness level comes from. A different output starts a new
    /// baseline, so the first level read there is never shown as a change.
    pub fn observe_brightness_source(&mut self, source: &str) {
        if self.brightness_source.as_deref() != Some(source) {
            self.brightness_source = Some(source.to_owned());
            self.last[OsdKind::Brightness.slot()] = None;
        }
    }

    /// Names the default output sink the next volume level comes from; `None` when there is no
    /// default sink. A different sink, or no sink, starts a new volume baseline, so a level read
    /// from a sink that just appeared (or replaced the previous one) is never shown as a change.
    /// Allocates only when the sink actually changes.
    pub fn observe_volume_sink(&mut self, sink: Option<&str>) {
        if self.volume_sink.as_deref() != sink {
            self.volume_sink = sink.map(str::to_owned);
            self.last[OsdKind::Volume.slot()] = None;
        }
    }

    /// Names the default input source the next microphone mute state comes from; `None` when there
    /// is no default input. Same baseline rule as [`OsdState::observe_volume_sink`].
    pub fn observe_input_source(&mut self, source: Option<&str>) {
        if self.input_source.as_deref() != source {
            self.input_source = source.map(str::to_owned);
            self.last[OsdKind::Microphone.slot()] = None;
        }
    }

    /// Records one observed level for its kind. The first observation of a kind is
    /// the baseline and never shows. Returns `true` when the card must be painted
    /// and shown. Each change replaces the single deadline with a fresh hold.
    pub fn observe(&mut self, level: Level, now: Instant) -> bool {
        let Some(previous) = self.last[level.kind.slot()].replace(level) else {
            return false;
        };
        // Only the sink reading moves the card. `max` is display scale, so a cap change is not a
        // change in what the sink holds.
        if previous.kind == level.kind
            && previous.volume == level.volume
            && previous.muted == level.muted
        {
            return false;
        }
        self.stage = Stage::Hold;
        self.deadline = Some(now + HOLD);
        true
    }

    /// Records the active workspace index. The first observation is the baseline and never
    /// shows. A change starts the workspace hold when `show` is set. It is recorded even when
    /// the setting is off, so enabling it later never replays a stale switch.
    pub fn observe_workspace(&mut self, index: usize, show: bool, now: Instant) -> bool {
        let Some(previous) = self.last_workspace.replace(index) else {
            return false;
        };
        if previous == index || !show {
            return false;
        }
        self.stage = Stage::Hold;
        self.deadline = Some(now + WORKSPACE_HOLD);
        true
    }

    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Advances the single deadline. Returns `true` when the card must hide.
    pub fn expire(&mut self, now: Instant) -> bool {
        let Some(at) = self.deadline else {
            return false;
        };
        if now < at {
            return false;
        }
        match self.stage {
            Stage::Hold if self.fade.is_zero() => {
                self.stage = Stage::Hold;
                self.deadline = None;
                true
            }
            Stage::Hold => {
                self.stage = Stage::Fade;
                self.deadline = Some(now + self.fade);
                false
            }
            Stage::Fade => {
                self.stage = Stage::Hold;
                self.deadline = None;
                true
            }
        }
    }
}

impl Default for OsdState {
    fn default() -> Self {
        Self::new()
    }
}

/// Owns the single retained overlay surface and its coalescing state. The shell
/// loop publishes [`OsdController::deadline`] to the reactor wake slot, so it
/// wakes exactly then; with no deadline the loop idles.
#[derive(Default)]
pub struct OsdController {
    state: OsdState,
    surface: Option<SurfaceHandle>,
    /// True while the surface shows the workspace card; that surface is destroyed at hide.
    workspace_card: bool,
    /// Workspace identity and label currently painted on the retained workspace card.
    workspace_index: Option<usize>,
    workspace_label: Option<String>,
    /// Settings revision last applied to [`OsdState::set_motion`]. A sampled tick repeats while a
    /// key is held or a card fades, so the `reducedMotion`/`animationSpeed` lookups run only when
    /// the snapshot revision moves.
    motion_revision: Option<u64>,
    /// Level of the last painted level card. `None` before the first paint and after a workspace
    /// card, when the next paint must write every visibility instead of only what changed.
    painted: Option<Level>,
    /// Settings last projected into the document. A held key repaints with the same settings, so
    /// the projection runs only when they change or the surface is new. Compared by value, not by
    /// revision: a derived value such as `wallpaperMeanRgb` changes with the revision unchanged.
    projected_settings: Option<SettingsSnapshot>,
}

impl OsdController {
    /// The pending hide deadline, if a card is showing.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.state.deadline()
    }

    /// Whether the card on screen is a level card: the last paint was one and its deadline has
    /// not hidden it yet. A workspace paint clears `painted`, and a hide clears the deadline.
    fn level_card_visible(&self) -> bool {
        self.painted.is_some() && self.state.deadline().is_some()
    }

    /// Forwards [`OsdState::observe_brightness_source`]; see there.
    pub fn observe_brightness_source(&mut self, source: &str) {
        self.state.observe_brightness_source(source);
    }

    /// Forwards [`OsdState::observe_volume_sink`]; see there.
    pub fn observe_volume_sink(&mut self, sink: Option<&str>) {
        self.state.observe_volume_sink(sink);
    }

    /// Forwards [`OsdState::observe_input_source`]; see there.
    pub fn observe_input_source(&mut self, source: Option<&str>) {
        self.state.observe_input_source(source);
    }

    /// Feeds one snapshot level per kind, hides at the deadline, then re-arms the timer.
    /// `None` means the kind has no state to show (no default endpoint, no backlight).
    /// `settings` styles the card (accent, surface fill, backdrop) on every show; `None`
    /// keeps the stylesheet defaults. When several kinds changed in one tick the card shows
    /// the first of them in the order brightness, microphone, volume; each still rebaselines.
    pub fn update(
        &mut self,
        runtime: &mut SurfaceRuntime,
        feed: Feed,
        target: impl FnOnce() -> (Rect, f32),
        settings: Option<&SettingsSnapshot>,
        now: Instant,
    ) -> Result<(), UiBackendError> {
        let result = self.observe(runtime, feed, target, settings, now);
        result.and_then(|()| self.expire(runtime, now))
    }

    fn observe(
        &mut self,
        runtime: &mut SurfaceRuntime,
        feed: Feed,
        target: impl FnOnce() -> (Rect, f32),
        settings: Option<&SettingsSnapshot>,
        now: Instant,
    ) -> Result<(), UiBackendError> {
        let Feed {
            volume,
            brightness,
            microphone,
        } = feed;
        if let Some(settings) = settings {
            // The fade only follows `reducedMotion`/`animationSpeed`: re-derive it when the
            // settings snapshot moves, not on every sampled tick of a held key or a fade.
            if self.motion_revision != Some(settings.revision) {
                self.state
                    .set_motion(flamewm_api::motion::motion_scale(settings));
                self.motion_revision = Some(settings.revision);
            }
        }
        let volume_changed = volume.is_some_and(|level| self.state.observe(level, now));
        let brightness_changed = brightness.is_some_and(|level| self.state.observe(level, now));
        let microphone_changed = microphone.is_some_and(|level| self.state.observe(level, now));
        // A cap change keeps the sink reading, so `observe` reports nothing, yet a visible card's
        // track was scaled against the old cap. Repaint it in place; a hidden card stays hidden.
        let volume_rescaled = !volume_changed
            && self.level_card_visible()
            && volume.is_some_and(|level| {
                self.painted.is_some_and(|painted| {
                    painted.kind == level.kind
                        && painted.volume == level.volume
                        && painted.muted == level.muted
                        && painted.max != level.max
                })
            });
        let Some(level) = brightness
            .filter(|_| brightness_changed)
            .or_else(|| microphone.filter(|_| microphone_changed))
            .or_else(|| volume.filter(|_| volume_changed || volume_rescaled))
        else {
            // No level moved this tick. A settings change still restyles a card that
            // is on screen; a hidden card (or unchanged settings) projects nothing.
            return self.refresh_visible_projection(runtime, settings, now);
        };
        // The output lookup runs only when the card shows, so idle ticks allocate nothing.
        let (work, scale) = target();
        let surface = self.ensure_surface(runtime)?;
        self.workspace_card = false;
        self.workspace_index = None;
        self.workspace_label = None;
        // Taken before the document write: after a part-way failure no level is trusted, so the
        // next paint writes every visibility.
        let previous = self.painted.take();
        let scale = runtime.apply_output_scale(surface, scale)?;
        let card = placement(work, scale);
        let project =
            settings.filter(|settings| self.projected_settings.as_ref() != Some(*settings));
        // One document pass for styles and values: the backdrop is a runtime property, so it
        // needs no second document borrow per show.
        runtime.with_document(surface, |document| {
            if let Some(settings) = project {
                settings_projection::project(document, settings, SurfaceKind::Osd)?;
            }
            paint(document, level, previous)
        })?;
        if let Some(settings) = project {
            self.projected_settings = Some(settings.clone());
        }
        self.painted = Some(level);
        if let Some(settings) = settings {
            let (opacity, blur) = settings_projection::surface_backdrop_percents(settings);
            runtime.set_popup_backdrop(surface, Some((opacity, blur)))?;
        }
        runtime.move_resize(
            surface,
            card.x,
            card.y,
            card.width as u32,
            card.height as u32,
        )?;
        runtime.show(surface)?;
        runtime.redraw(surface)
    }

    /// Feeds the active workspace index (`None` when the snapshot has no workspaces). A change
    /// shows the workspace card for [`WORKSPACE_HOLD`] + [`FADE`] when `workspaceOsd` is on. The
    /// card takes the same surface glass and backdrop as the level card. Call before
    /// [`OsdController::update`], which owns the shared hide deadline.
    pub fn update_workspace(
        &mut self,
        runtime: &mut SurfaceRuntime,
        active: Option<usize>,
        names: &[String],
        target: impl FnOnce() -> (Rect, f32),
        settings: Option<&SettingsSnapshot>,
        now: Instant,
    ) -> Result<(), UiBackendError> {
        let Some(index) = active else {
            return Ok(());
        };
        // The active index repeats on every shell wake. Recording the same index is a no-op, so
        // skip the settings lookup that decides whether a change would show the card.
        if self.state.last_workspace == Some(index) {
            // Same index: nothing shows, but a settings change restyles a visible card.
            return self.refresh_visible_projection(runtime, settings, now);
        }
        if !self
            .state
            .observe_workspace(index, workspace_osd_enabled(settings), now)
        {
            return Ok(());
        }
        let label = workspace_label(index, names);
        let (work, scale) = target();
        let surface = self.ensure_surface(runtime)?;
        let scale = runtime.apply_output_scale(surface, scale)?;
        let card = placement(work, scale);
        let project =
            settings.filter(|settings| self.projected_settings.as_ref() != Some(*settings));
        // The workspace card hides the level rows, so the next level paint must write them all.
        // Cleared before the write so a failed workspace paint cannot leave a level to skip against.
        self.painted = None;
        runtime.with_document(surface, |document| {
            if let Some(settings) = project {
                settings_projection::project(document, settings, SurfaceKind::Osd)?;
            }
            paint_workspace(document, &label)
        })?;
        if let Some(settings) = project {
            self.projected_settings = Some(settings.clone());
        }
        // Same glass material as the level card: the root fill's blur needs the backdrop beneath.
        match settings {
            Some(settings) => {
                let (opacity, blur) = settings_projection::surface_backdrop_percents(settings);
                runtime.set_popup_backdrop(surface, Some((opacity, blur)))?;
            }
            None => runtime.set_popup_backdrop(surface, None)?,
        }
        runtime.move_resize(
            surface,
            card.x,
            card.y,
            card.width as u32,
            card.height as u32,
        )?;
        runtime.show(surface)?;
        self.workspace_card = true;
        self.workspace_index = Some(index);
        self.workspace_label = Some(label);
        runtime.redraw(surface)
    }

    /// Refreshes only the label when the visible workspace card's identity was renamed.
    /// This does not alter the shared hold deadline or reproject the card.
    pub fn workspace_renamed(
        &mut self,
        id: usize,
        new_name: &str,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        if !self.workspace_card || self.workspace_index != Some(id) {
            return Ok(());
        }
        let label = workspace_label_from_name(id, new_name);
        if self.workspace_label.as_deref() == Some(label.as_str()) {
            return Ok(());
        }
        let Some(surface) = self.surface else {
            return Ok(());
        };
        runtime.with_document(surface, |document| {
            document.text_ref("osd-workspace", &label)
        })?;
        runtime.redraw(surface)?;
        self.workspace_label = Some(label);
        Ok(())
    }

    /// Reprojects `settings` onto a card that is already on screen when no level or
    /// workspace change is showing this tick. Bounded gate: hidden cards (no surface,
    /// or the deadline has elapsed this tick) and settings equal to the last projected
    /// snapshot skip the projection entirely; the next show projects either way. A
    /// visible card in its fade stage still repaints here, and the shared deadline is
    /// never moved, so fade/hide timing is unchanged.
    fn refresh_visible_projection(
        &mut self,
        runtime: &mut SurfaceRuntime,
        settings: Option<&SettingsSnapshot>,
        now: Instant,
    ) -> Result<(), UiBackendError> {
        enum VisibleCard {
            Level(Level),
            Workspace(String),
        }

        let Some(settings) = settings else {
            return Ok(());
        };
        // Cheap gates first: most turns have no card on screen, and the settings compare below is
        // a deep compare that would otherwise run on every idle turn for nothing.
        let Some(surface) = self.surface else {
            return Ok(());
        };
        if self.state.deadline().is_none_or(|at| now >= at) {
            return Ok(());
        }
        if self.projected_settings.as_ref() == Some(settings) {
            return Ok(());
        }
        let card = if self.workspace_card {
            match &self.workspace_label {
                Some(label) => VisibleCard::Workspace(label.clone()),
                None => return Ok(()),
            }
        } else {
            match self.painted {
                Some(level) => VisibleCard::Level(level),
                None => return Ok(()),
            }
        };
        runtime.with_document(surface, |document| {
            settings_projection::project(document, settings, SurfaceKind::Osd)?;
            match &card {
                // `None` previous: rewrite every visibility, so a part-way failure
                // above cannot leave the card half restyled on the retry tick.
                VisibleCard::Level(level) => paint(document, *level, None),
                VisibleCard::Workspace(label) => paint_workspace(document, label),
            }
        })?;
        self.projected_settings = Some(settings.clone());
        let (opacity, blur) = settings_projection::surface_backdrop_percents(settings);
        runtime.set_popup_backdrop(surface, Some((opacity, blur)))?;
        runtime.redraw(surface)
    }

    fn ensure_surface(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<SurfaceHandle, UiBackendError> {
        if let Some(surface) = self.surface {
            return Ok(surface);
        }
        let surface = create(runtime)?;
        self.surface = Some(surface);
        self.projected_settings = None;
        Ok(surface)
    }

    /// Hides the card once the single deadline has fully elapsed. A workspace card destroys its
    /// surface, so an idle shell keeps no OSD surface after a switch card. The deadline advances
    /// even with no surface, so a failed create never leaves a past deadline to wake on.
    fn expire(&mut self, runtime: &mut SurfaceRuntime, now: Instant) -> Result<(), UiBackendError> {
        if !self.state.expire(now) {
            return Ok(());
        }
        let Some(surface) = self.surface else {
            return Ok(());
        };
        if self.workspace_card {
            self.workspace_card = false;
            self.workspace_index = None;
            self.workspace_label = None;
            self.surface = None;
            runtime.destroy(surface)
        } else {
            runtime.hide(surface)
        }
    }
}

fn create(runtime: &mut SurfaceRuntime) -> Result<SurfaceHandle, UiBackendError> {
    let document = decode_document(COMPILED_UI).map_err(UiBackendError::Document)?;
    runtime.create_surface(
        UiTemplate::new(document),
        SurfaceConfig {
            width: OSD_WIDTH as u32,
            height: OSD_HEIGHT as u32,
            title: "FlameWM OSD".to_owned(),
            role: SurfaceRole::Overlay,
            input: SurfaceInputMode::PassThrough,
            initially_visible: false,
            x: 0,
            y: 0,
            identity: None,
        },
    )
}

/// Whether `workspaceOsd` is on. Default off: only an explicit `true` shows the card.
#[must_use]
pub fn workspace_osd_enabled(settings: Option<&SettingsSnapshot>) -> bool {
    matches!(
        settings.and_then(|settings| settings.values.get(WORKSPACE_OSD_KEY)),
        Some(SettingValue::Boolean(true))
    )
}

/// Card text for the 0-based workspace `index`: "N  Name" when named, else "Workspace N".
#[must_use]
pub fn workspace_label(index: usize, names: &[String]) -> String {
    workspace_label_from_name(index, names.get(index).map_or("", String::as_str))
}

fn workspace_label_from_name(index: usize, name: &str) -> String {
    // The index comes from the WM snapshot; a corrupt value must not overflow the display number.
    let number = index.saturating_add(1);
    let name = name.trim();
    match (!name.is_empty()).then_some(name) {
        Some(name) => format!("{number}  {name}"),
        None => format!("Workspace {number}"),
    }
}

/// The one glyph a level card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Glyph {
    VolumeHigh,
    VolumeMuted,
    Brightness,
    MicLive,
    MicMuted,
}

/// Glyph nodes in `ui/shell/osd.html`, each paired with the glyph that lights it.
const GLYPH_NODES: [(&str, Glyph); 5] = [
    ("osd-icon-high", Glyph::VolumeHigh),
    ("osd-icon-muted", Glyph::VolumeMuted),
    ("osd-icon-brightness", Glyph::Brightness),
    ("osd-icon-mic", Glyph::MicLive),
    ("osd-icon-mic-muted", Glyph::MicMuted),
];

/// The glyph a level card shows: exactly one of the volume pair, the brightness glyph, or one of
/// the microphone pair.
fn glyph(kind: OsdKind, muted: bool) -> Glyph {
    match (kind, muted) {
        (OsdKind::Volume, false) => Glyph::VolumeHigh,
        (OsdKind::Volume, true) => Glyph::VolumeMuted,
        (OsdKind::Brightness, _) => Glyph::Brightness,
        (OsdKind::Microphone, false) => Glyph::MicLive,
        (OsdKind::Microphone, true) => Glyph::MicMuted,
    }
}

/// Workspace card: the number and name only. The glyphs, track and fill stay hidden.
fn paint_workspace(document: &mut impl UiDocumentAccess, label: &str) -> Result<(), String> {
    for (id, _) in GLYPH_NODES {
        document.visible(id, false)?;
    }
    document.visible("osd-track", false)?;
    document.visible("osd-fill", false)?;
    document.visible("osd-text", false)?;
    document.visible("osd-workspace", true)?;
    document.text_ref("osd-workspace", label)
}

/// Level card. `previous` is the level of the last painted level card, or `None` after a fresh
/// surface or a workspace card, when every visibility must be written. Between two level cards
/// the track, fill and text stay visible, so only the icons that actually moved are rewritten.
fn paint(
    document: &mut impl UiDocumentAccess,
    level: Level,
    previous: Option<Level>,
) -> Result<(), String> {
    let shown = glyph(level.kind, level.muted);
    match previous {
        None => {
            document.visible("osd-workspace", false)?;
            document.visible("osd-track", true)?;
            document.visible("osd-fill", true)?;
            document.visible("osd-text", true)?;
            paint_icons(document, shown)?;
        }
        Some(previous) if glyph(previous.kind, previous.muted) != shown => {
            paint_icons(document, shown)?;
        }
        Some(_) => {}
    }
    document.size("osd-fill", level.fill_width() as f32, TRACK_H as f32)?;
    let mut label = [0u8; 4];
    document.text_ref("osd-text", level.label_ref(&mut label))
}

/// Writes every glyph visibility as one group: exactly `shown` is lit.
fn paint_icons(document: &mut impl UiDocumentAccess, shown: Glyph) -> Result<(), String> {
    for (id, node_glyph) in GLYPH_NODES {
        document.visible(id, node_glyph == shown)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Card corner radius declared in `ui/shell/osd.html`; production code reads only the document.
    const OSD_RADIUS: i32 = 18;

    /// The card text for `level`, as the document receives it.
    fn label(level: Level) -> String {
        let mut buf = [0u8; 4];
        level.label_ref(&mut buf).to_owned()
    }

    fn settings_with_workspace_osd(value: Option<bool>) -> SettingsSnapshot {
        let mut values = BTreeMap::new();
        if let Some(value) = value {
            values.insert(WORKSPACE_OSD_KEY.to_owned(), SettingValue::Boolean(value));
        }
        SettingsSnapshot {
            revision: 1,
            values,
        }
    }

    fn work(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect::new(x, y, width, height)
    }

    #[test]
    fn workspace_osd_is_off_unless_explicitly_on() {
        assert!(!workspace_osd_enabled(None));
        assert!(!workspace_osd_enabled(Some(&settings_with_workspace_osd(
            None
        ))));
        assert!(!workspace_osd_enabled(Some(&settings_with_workspace_osd(
            Some(false)
        ))));
        assert!(workspace_osd_enabled(Some(&settings_with_workspace_osd(
            Some(true)
        ))));
    }

    #[test]
    fn workspace_card_hides_at_800_ms_total() {
        assert_eq!(WORKSPACE_HOLD + FADE, Duration::from_millis(800));
    }

    #[test]
    fn workspace_label_uses_number_and_name_with_fallback() {
        assert_eq!(workspace_label(0, &[]), "Workspace 1");
        let names = [String::new(), "  Dev ".to_owned()];
        assert_eq!(workspace_label(0, &names), "Workspace 1");
        assert_eq!(workspace_label(1, &names), "2  Dev");
        assert_eq!(workspace_label(4, &names), "Workspace 5");
    }

    #[test]
    fn workspace_first_observation_is_baseline_and_change_shows() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        assert!(!state.observe_workspace(0, true, t0));
        assert_eq!(state.deadline(), None);
        assert!(state.observe_workspace(1, true, t0));
        assert_eq!(state.deadline(), Some(t0 + WORKSPACE_HOLD));
        assert!(!state.observe_workspace(1, true, t0 + Duration::from_millis(100)));
        assert_eq!(state.deadline(), Some(t0 + WORKSPACE_HOLD));
    }

    #[test]
    fn same_sink_volume_change_still_shows() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe_volume_sink(Some("alsa_output.a"));
        assert!(!state.observe(Level::new(40, false, 100), t0));
        assert!(state.observe(Level::new(50, false, 100), t0));
        assert_eq!(state.deadline(), Some(t0 + HOLD));
    }

    #[test]
    fn default_sink_switch_rebaselines_volume_without_a_card() {
        // VT switch back: PipeWire falls back to a dummy sink at 100%, then restores the real one
        // at its own level. Neither transition is a user change.
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe_volume_sink(Some("alsa_output.real"));
        assert!(!state.observe(Level::new(40, false, 100), t0));
        state.observe_volume_sink(Some("auto_null"));
        assert!(!state.observe(Level::new(100, false, 100), t0));
        state.observe_volume_sink(Some("alsa_output.real"));
        assert!(!state.observe(Level::new(40, false, 100), t0));
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn sink_disappearing_and_returning_does_not_show() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe_volume_sink(Some("alsa_output.real"));
        assert!(!state.observe(Level::new(40, false, 100), t0));
        // Session drop: no default sink, so no volume level is read at all.
        state.observe_volume_sink(None);
        // Reconnect: the same sink returns at a level that differs from the last read.
        state.observe_volume_sink(Some("alsa_output.real"));
        assert!(!state.observe(Level::new(70, false, 100), t0));
        assert_eq!(state.deadline(), None);
        // After the baseline, a real change on that sink shows again.
        assert!(state.observe(Level::new(60, false, 100), t0));
    }

    #[test]
    fn unchanged_sink_across_empty_turns_keeps_its_baseline() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe_volume_sink(Some("alsa_output.real"));
        assert!(!state.observe(Level::new(40, false, 100), t0));
        state.observe_volume_sink(Some("alsa_output.real"));
        assert!(!state.observe(Level::new(40, false, 100), t0));
        assert!(state.observe(Level::new(40, true, 100), t0));
    }

    #[test]
    fn crossing_to_another_output_rebaselines_brightness_without_a_card() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe_brightness_source("eDP-1");
        assert!(!state.observe(Level::brightness(60), t0));
        // The pointer moves onto an external output whose level is 100: no card for that.
        state.observe_brightness_source("HDMI-A-1");
        assert!(!state.observe(Level::brightness(100), t0));
        assert_eq!(state.deadline(), None);
        // A real change on that output still shows.
        assert!(state.observe(Level::brightness(95), t0));
        assert!(state.deadline().is_some());
        // Naming the same source again keeps the baseline.
        state.observe_brightness_source("HDMI-A-1");
        assert!(!state.observe(Level::brightness(95), t0 + HOLD));
    }

    #[test]
    fn workspace_change_with_setting_off_never_shows_or_replays() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        assert!(!state.observe_workspace(0, false, t0));
        assert!(!state.observe_workspace(2, false, t0));
        assert_eq!(state.deadline(), None);
        assert!(
            !state.observe_workspace(2, true, t0),
            "re-enabling must not replay a switch"
        );
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn workspace_card_fades_then_hides_at_800_ms() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe_workspace(0, true, t0);
        state.observe_workspace(1, true, t0);
        assert!(!state.expire(
            t0 + (WORKSPACE_HOLD
                .checked_sub(Duration::from_millis(1))
                .unwrap())
        ));
        assert!(!state.expire(t0 + WORKSPACE_HOLD));
        assert!(state.expire(t0 + Duration::from_millis(800)));
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn card_centres_on_full_output_at_100_percent() {
        assert_eq!(
            placement(work(0, 0, 1350, 641), 1.0),
            Rect::new(567, 302, 215, 37)
        );
    }

    fn out(x: i32, primary: bool, connected: bool) -> OsdOutput {
        OsdOutput {
            geometry: Rect::new(x, 0, 1280, 800),
            scale_percent: 100,
            primary,
            connected,
        }
    }

    #[test]
    fn target_prefers_panel_output_then_primary_then_connected() {
        let a = out(0, true, true);
        let b = out(1280, false, true);
        assert_eq!(target_output(Some(b), &[a, b]), Some(b));
        assert_eq!(target_output(None, &[a, b]), Some(a));
        assert_eq!(target_output(None, &[out(0, false, false), b]), Some(b));
        assert_eq!(target_output(None, &[]), None);
    }

    #[test]
    fn no_primary_flagged_single_output_centres_on_that_output() {
        let only = out(0, false, true);
        let target = target_output(None, &[only]).expect("one output");
        assert_eq!(
            placement(target.geometry, 1.0),
            Rect::new(532, 381, 215, 37)
        );
    }

    #[test]
    fn two_outputs_with_panel_on_second_centres_on_second() {
        let first = out(0, true, true);
        let second = out(1280, false, true);
        let target = target_output(Some(second), &[first, second]).expect("target");
        assert_eq!(target.geometry.x, 1280);
        assert_eq!(
            placement(target.geometry, 1.0),
            Rect::new(1812, 381, 215, 37)
        );
    }

    #[test]
    fn card_clamps_inside_an_output_smaller_than_the_card() {
        assert_eq!(
            placement(work(0, 0, 150, 20), 1.0),
            Rect::new(0, 0, 215, 37)
        );
    }

    #[test]
    fn card_keeps_negative_origin_for_left_output() {
        assert_eq!(
            placement(work(-1920, -40, 1920, 1080), 1.0),
            Rect::new(-1068, 481, 215, 37)
        );
    }

    #[test]
    fn scale_125_and_150_round_device_size() {
        assert_eq!(device_size(1.25), (269, 46));
        assert_eq!(device_size(1.5), (323, 56));
        assert_eq!(
            placement(work(0, 0, 1920, 1080), 1.5),
            Rect::new(798, 512, 323, 56)
        );
        assert_eq!(
            placement(work(-1920, 0, 1920, 1080), 1.25),
            Rect::new(-1095, 517, 269, 46)
        );
    }

    #[test]
    fn fill_width_at_zero_quarter_half_full_and_max() {
        let fill = |volume| Level::new(volume, false, 150).fill_width();
        assert_eq!(fill(0), 0);
        assert_eq!(fill(25), 21);
        assert_eq!(fill(50), 43);
        assert_eq!(fill(100), 86);
        assert_eq!(fill(150), TRACK_W);
    }

    #[test]
    fn volume_above_max_fills_the_track_and_shows_the_real_level() {
        assert_eq!(Level::new(200, false, 150).fill_width(), TRACK_W);
        assert_eq!(label(Level::new(200, false, 150)), "200%");
    }

    #[test]
    fn without_raise_maximum_the_card_shows_the_real_level_over_a_full_track() {
        let level = Level::new(120, false, 100);
        assert_eq!(label(level), "120%");
        assert_eq!(level.fill_width(), TRACK_W);
        assert_eq!(Level::new(60, false, 100).fill_width(), 77);
        assert_eq!(label(Level::new(60, false, 100)), "60%");
    }

    #[test]
    fn raise_maximum_shows_up_to_150_percent() {
        assert_eq!(label(Level::new(120, false, 150)), "120%");
        assert_eq!(Level::new(120, false, 150).fill_width(), 103);
    }

    #[test]
    fn brightness_level_scales_against_100_and_is_never_muted() {
        let level = Level::brightness(140);
        assert_eq!(level.kind, OsdKind::Brightness);
        assert_eq!(label(level), "100%");
        assert_eq!(level.fill_width(), TRACK_W);
        assert_eq!(Level::brightness(50).fill_width(), 64);
        assert_eq!(Level::brightness(0).fill_width(), 0);
        assert_eq!(label(Level::brightness(70)), "70%");
    }

    #[test]
    fn lowering_the_cap_alone_never_shows_a_card() {
        // Regression: the cap used to clamp the observed level, so a cap change with an unchanged
        // sink showed a card at the clamped value. The sink did not move, so no card may show.
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe(Level::new(120, false, 150), t0);
        assert!(!state.observe(Level::new(120, false, 100), t0));
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn mute_shows_empty_track_and_muted_label() {
        let level = Level::new(80, true, 150);
        assert_eq!(level.fill_width(), 0);
        assert_eq!(label(level), "Muted");
    }

    #[test]
    fn device_width_scales_once_not_squared() {
        for (scale, expected) in [(1.0_f32, 215), (1.25, 269), (1.5, 323), (2.0, 430)] {
            let card = placement(work(0, 0, 3840, 2160), scale);
            assert_eq!(card.width, expected, "scale {scale}");
            assert_eq!(card.height, (37.0 * scale).round() as i32, "scale {scale}");
        }
        assert_ne!(placement(work(0, 0, 3840, 2160), 1.5).width, 484);
    }

    #[test]
    fn baseline_observation_does_not_show() {
        let mut state = OsdState::new();
        assert!(!state.observe(Level::new(40, false, 150), Instant::now()));
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn rejected_key_leaves_the_snapshot_level_and_never_shows() {
        // A media key only reaches the OSD through the snapshot. A key whose write the backend
        // rejects leaves the sink level unchanged, so the observed level repeats and no card shows.
        let mut state = OsdState::new();
        let t0 = Instant::now();
        assert!(!state.observe(Level::new(40, false, 150), t0));
        assert!(!state.observe(Level::new(40, false, 150), t0));
        assert_eq!(state.deadline(), None);
        assert!(state.observe(Level::new(45, false, 150), t0));
    }

    #[test]
    fn first_observation_of_each_kind_is_its_own_baseline() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        assert!(!state.observe(Level::new(40, false, 150), t0));
        assert!(!state.observe(Level::brightness(70), t0));
        assert_eq!(state.deadline(), None);
        assert!(state.observe(Level::brightness(75), t0));
    }

    #[test]
    fn switching_kind_shows_the_new_card_and_repeating_it_does_not() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        // Both kinds take their baseline first; only later changes paint.
        state.observe(Level::new(40, false, 150), t0);
        state.observe(Level::brightness(65), t0);
        assert!(state.observe(Level::new(45, false, 150), t0));
        assert!(state.observe(Level::brightness(70), t0 + Duration::from_millis(100)));
        assert_eq!(
            state.deadline(),
            Some(t0 + Duration::from_millis(100) + HOLD)
        );
        assert!(!state.observe(Level::brightness(70), t0 + Duration::from_millis(400)));
        assert_eq!(
            state.deadline(),
            Some(t0 + Duration::from_millis(100) + HOLD)
        );
        assert!(state.observe(Level::new(50, false, 150), t0 + Duration::from_millis(500)));
    }

    #[test]
    fn exactly_one_icon_is_visible_per_kind() {
        assert_eq!(glyph(OsdKind::Volume, false), Glyph::VolumeHigh);
        assert_eq!(glyph(OsdKind::Volume, true), Glyph::VolumeMuted);
        assert_eq!(glyph(OsdKind::Brightness, false), Glyph::Brightness);
        assert_eq!(glyph(OsdKind::Microphone, false), Glyph::MicLive);
        assert_eq!(glyph(OsdKind::Microphone, true), Glyph::MicMuted);
    }

    /// A level card painted over another level card with the same glyph already has its track,
    /// fill, text and workspace rows in place, so only the rows that carry the new value are
    /// written. This is the held-key repeat path: one write per repeat instead of nine.
    #[test]
    fn repeat_level_paint_writes_no_visibility() {
        use crate::test_recorder::{NullDocument, Recording};
        let mut inner = NullDocument;
        {
            let mut first = Recording::new(&mut inner);
            paint(&mut first, Level::new(40, false, 150), None).expect("first paint");
            // Workspace row, track, fill, text and the five glyph nodes.
            assert_eq!(
                first.recorded.visible.len(),
                9,
                "a fresh card writes every row"
            );
        }
        let mut second = Recording::new(&mut inner);
        paint(
            &mut second,
            Level::new(41, false, 150),
            Some(Level::new(40, false, 150)),
        )
        .expect("repeat paint");
        assert!(
            second.recorded.visible.is_empty(),
            "unchanged rows must not be rewritten: {:?}",
            second.recorded.visible
        );
        assert_eq!(
            second.recorded.texts.get("osd-text").map(String::as_str),
            Some("41%")
        );
    }

    /// Switching from brightness to a muted volume card moves all three glyphs, so the three
    /// icon visibilities are rewritten even though the card is not fresh.
    #[test]
    fn level_paint_after_another_kind_rewrites_the_glyphs() {
        use crate::test_recorder::{NullDocument, Recording};
        let mut inner = NullDocument;
        let mut rec = Recording::new(&mut inner);
        paint(
            &mut rec,
            Level::new(40, true, 150),
            Some(Level::brightness(70)),
        )
        .expect("kind switch paint");
        assert_eq!(
            rec.recorded.visible.len(),
            GLYPH_NODES.len(),
            "only the glyphs moved"
        );
        assert_eq!(rec.recorded.visible.get("osd-icon-high"), Some(&false));
        assert_eq!(rec.recorded.visible.get("osd-icon-muted"), Some(&true));
        assert_eq!(
            rec.recorded.visible.get("osd-icon-brightness"),
            Some(&false)
        );
        assert_eq!(rec.recorded.visible.get("osd-icon-mic-muted"), Some(&false));
    }

    /// The card resolves its brightness glyph at build time, so a renamed asset
    /// fails the shell build rather than the first key press.
    #[test]
    fn osd_document_declares_the_brightness_icon() {
        let source = include_str!("../../../ui/shell/osd.html");
        assert!(source.contains(r#"id="osd-workspace""#));
        assert!(source.contains(r#"id="osd-icon-brightness""#));
        assert!(source.contains("assets/breeze/video-display-brightness.svg"));
        assert!(source.contains(r"<title>FlameWM OSD</title>"));
    }

    /// Every glyph node the paint writes must exist in the document, or the paint fails.
    #[test]
    fn osd_document_declares_every_glyph_node() {
        let source = include_str!("../../../ui/shell/osd.html");
        for (id, _) in GLYPH_NODES {
            assert!(source.contains(&format!(r#"id="{id}""#)), "{id} missing");
        }
        assert!(source.contains("assets/breeze/audio-input-microphone.svg"));
        assert!(source.contains("assets/breeze/audio-input-microphone-muted.svg"));
    }

    #[test]
    fn microphone_mute_shows_on_and_muted_with_a_full_or_empty_track() {
        let live = Level::microphone(false);
        assert_eq!(live.kind, OsdKind::Microphone);
        assert_eq!(label(live), "On");
        assert_eq!(live.fill_width(), TRACK_W);
        let muted = Level::microphone(true);
        assert_eq!(label(muted), "Muted");
        assert_eq!(muted.fill_width(), 0);
    }

    #[test]
    fn microphone_baseline_is_per_source_and_mute_changes_show() {
        let t0 = Instant::now();
        let mut state = OsdState::new();
        state.observe_input_source(Some("alsa_input.mic"));
        assert!(!state.observe(Level::microphone(false), t0), "baseline");
        assert!(state.observe(Level::microphone(true), t0), "mute shows");
        assert!(
            !state.observe(Level::microphone(true), t0),
            "repeat is quiet"
        );
        // A different default source starts a fresh baseline: its first reading never shows.
        state.observe_input_source(Some("alsa_input.usb"));
        assert!(!state.observe(Level::microphone(false), t0));
        state.observe_input_source(None);
        state.observe_input_source(Some("alsa_input.usb"));
        assert!(
            !state.observe(Level::microphone(true), t0),
            "return is not a change"
        );
    }

    #[test]
    fn microphone_card_paints_its_own_glyph_pair() {
        use crate::test_recorder::{NullDocument, Recording};
        let mut inner = NullDocument;
        let mut rec = Recording::new(&mut inner);
        paint(
            &mut rec,
            Level::microphone(true),
            Some(Level::new(40, false, 100)),
        )
        .expect("microphone paint");
        assert_eq!(rec.recorded.visible.get("osd-icon-mic-muted"), Some(&true));
        assert_eq!(rec.recorded.visible.get("osd-icon-mic"), Some(&false));
        assert_eq!(rec.recorded.visible.get("osd-icon-high"), Some(&false));
        assert_eq!(
            rec.recorded.texts.get("osd-text").map(String::as_str),
            Some("Muted")
        );
    }

    #[test]
    fn unchanged_level_does_not_reset_deadline() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe(Level::new(40, false, 150), t0);
        assert!(!state.observe(Level::new(40, false, 150), t0 + Duration::from_millis(500)));
        assert!(state.observe(Level::new(45, false, 150), t0 + Duration::from_millis(500)));
        assert_eq!(
            state.deadline(),
            Some(t0 + Duration::from_millis(500) + HOLD)
        );
    }

    #[test]
    fn coalesced_changes_keep_one_deadline_that_moves_forward() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe(Level::new(40, false, 150), t0);
        state.observe(Level::new(45, false, 150), t0 + Duration::from_millis(100));
        state.observe(Level::new(50, false, 150), t0 + Duration::from_millis(900));
        assert_eq!(
            state.deadline(),
            Some(t0 + Duration::from_millis(900) + HOLD)
        );
        assert!(!state.expire(t0 + HOLD));
        assert_eq!(
            state.deadline(),
            Some(t0 + Duration::from_millis(900) + HOLD)
        );
    }

    #[test]
    fn hold_then_fade_then_hide_leaves_no_deadline() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe(Level::new(40, false, 150), t0);
        state.observe(Level::new(41, false, 150), t0);
        assert!(!state.expire(t0 + (HOLD.checked_sub(Duration::from_millis(1)).unwrap())));
        assert!(!state.expire(t0 + HOLD));
        assert_eq!(state.deadline(), Some(t0 + HOLD + FADE));
        assert!(state.expire(t0 + HOLD + FADE));
        assert_eq!(state.deadline(), None);
        assert!(!state.expire(t0 + HOLD * 10));
    }

    #[test]
    fn reduced_motion_hides_at_the_end_of_hold_without_a_fade() {
        let mut state = OsdState::new();
        state.set_motion(0);
        let t0 = Instant::now();
        state.observe(Level::new(40, false, 150), t0);
        state.observe(Level::new(41, false, 150), t0);
        assert!(!state.expire(t0 + (HOLD.checked_sub(Duration::from_millis(1)).unwrap())));
        assert!(state.expire(t0 + HOLD));
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn fade_duration_follows_motion_scale() {
        let mut state = OsdState::new();
        state.set_motion(50);
        let t0 = Instant::now();
        state.observe(Level::new(40, false, 150), t0);
        state.observe(Level::new(41, false, 150), t0);
        assert!(!state.expire(t0 + HOLD));
        assert_eq!(state.deadline(), Some(t0 + HOLD + FADE * 2));
    }

    #[test]
    fn change_during_fade_restarts_hold() {
        let mut state = OsdState::new();
        let t0 = Instant::now();
        state.observe(Level::new(40, false, 150), t0);
        state.observe(Level::new(41, false, 150), t0);
        assert!(!state.expire(t0 + HOLD));
        let t1 = t0 + HOLD + Duration::from_millis(50);
        assert!(state.observe(Level::new(41, true, 150), t1));
        assert_eq!(state.deadline(), Some(t1 + HOLD));
        assert!(!state.expire(t1 + (HOLD.checked_sub(Duration::from_millis(1)).unwrap())));
    }

    /// The backdrop/XShape mask radius is read from the document ROOT (`body`) only,
    /// so the card radius must be declared on the root rule, not just on `.osd-card`.
    #[test]
    fn osd_root_declares_card_corner_radius() {
        let source = include_str!("../../../ui/shell/osd.html");
        let body_rule = source
            .split("body {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("osd.html declares a body rule");
        assert!(
            body_rule.contains(&format!("border-radius:{OSD_RADIUS}px")),
            "body rule must carry border-radius:{OSD_RADIUS}px, got: {body_rule}"
        );
    }
}
