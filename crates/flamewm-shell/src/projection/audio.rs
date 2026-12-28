use super::*;
use crate::taskbar::status::audio::{AUDIO_THUMB_SIZE, AUDIO_TRACK_HEIGHT, AUDIO_TRACK_WIDTH};
use flamewm_equalizer::dsp::{BAND_COUNT, GAIN_LIMIT_DB};

thread_local! {
    /// Digest of the audio model this thread projected last. The quick-control
    /// host keeps one audio popup document for the process lifetime, so a repeat
    /// event with an identical model would rewrite ~100 node properties to the
    /// values the document already holds. A fresh document starts with the cache
    /// empty and therefore gets one full write.
    ///
    /// Audit (E47): `UiDocumentAccess` exposes no document identity/generation,
    /// and the production `UiDocumentView` is a per-call temporary, so keying
    /// these caches by the access pointer would be unsound. Correctness rests
    /// on the surface owner instead: `HelperSurfaces::ensure` decodes the audio
    /// document once, close only unmaps it, and it is destroyed only at
    /// shutdown (`quick_controls/host/surfaces.rs`). No `replace_document`
    /// path exists for this surface, and `ensure` calls
    /// [`reset_audio_projection_cache`] on every actual (re)creation, so a
    /// decode after a drained shutdown cannot inherit a stale digest.
    static LAST_AUDIO_PROJECTION: std::cell::RefCell<Option<u64>> =
        const { std::cell::RefCell::new(None) };
    /// Last focus ring painted by [`project_audio_focus`]: (focus, rows,
    /// accent). Lets a focus move touch only the previous and current
    /// targets instead of repainting every slot; same process-lifetime
    /// document assumption as `LAST_AUDIO_PROJECTION` (see its audit note).
    static LAST_AUDIO_FOCUS: std::cell::RefCell<Option<AudioFocusKey>> =
        const { std::cell::RefCell::new(None) };
}

/// `(focus stop, visible rows, accent ARGB)` cached by [`project_audio_focus`].
type AudioFocusKey = (Option<usize>, usize, [u8; 4]);

/// Allocation-free digest of everything [`project_audio_full`] paints: tab,
/// raise-maximum cap, live accent (the raise track), and the visible rows.
/// Equal digests mean every write would repeat the current document values.
fn audio_projection_digest(
    devices: bool,
    settings: flamewm_shell_core::status::AudioSettings,
    rows: &[crate::taskbar::status::audio::RowSource],
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    devices.hash(&mut hasher);
    settings.raise_maximum.hash(&mut hasher);
    let accent = crate::projection::task_accent();
    u32::from_be_bytes([accent.r, accent.g, accent.b, accent.a]).hash(&mut hasher);
    rows.len().hash(&mut hasher);
    for row in rows {
        row.id.hash(&mut hasher);
        row.label.hash(&mut hasher);
        row.subtitle.hash(&mut hasher);
        row.icon_name.hash(&mut hasher);
        row.volume_percent.hash(&mut hasher);
        row.muted.hash(&mut hasher);
        row.selected.hash(&mut hasher);
        let is_stream = row.kind == crate::taskbar::status::audio::AudioRowKind::Stream;
        is_stream.hash(&mut hasher);
    }
    hasher.finish()
}

/// Clears this thread's audio projection caches, forcing the next projection
/// onto any document to write in full. `HelperSurfaces::ensure` calls it when
/// it actually creates the audio surface; tests call it for each freshly
/// decoded document (see `AudioRecorder::new`).
pub fn reset_audio_projection_cache() {
    LAST_AUDIO_PROJECTION.with(|last| *last.borrow_mut() = None);
    LAST_AUDIO_FOCUS.with(|last| *last.borrow_mut() = None);
}

/// Full audio projection: Devices/Applications tabs, `RangeSpec` slider state,
/// mute + percent, raise-maximum cap. Scroll/virtualized lists are declared
/// in the template (`overflow-y:auto` on `#audio-list`); the retained
/// `scroll_offset` selects the visible window without truncating the model.
///
/// Element ids are built once per row in two reused capacity-reserved buffers,
/// so a refresh allocates nothing per property; `text_ref` keeps string values
/// borrowed until the document actually stores a change.
pub fn project_audio_full(
    document: &mut impl UiDocumentAccess,
    snapshot: &ShellSnapshot,
    applications: &[DesktopApplication],
    tab: flamewm_shell_core::status::AudioTab,
    settings: flamewm_shell_core::status::AudioSettings,
    scroll_offset: u32,
) -> Result<(), String> {
    use std::fmt::Write as _;

    let devices = tab == flamewm_shell_core::status::AudioTab::Devices;
    // Rows come from the tab-filtered, scroll-windowed list shared with host routing.
    let rows = crate::taskbar::status::audio::visible_rows_shared(
        &snapshot.system.audio,
        applications,
        tab,
        scroll_offset,
    );
    let digest = audio_projection_digest(devices, settings, &rows);
    if LAST_AUDIO_PROJECTION.with(|last| *last.borrow() == Some(digest)) {
        return Ok(());
    }
    for (id, active) in [("audio-tab-devices", devices), ("audio-tab-apps", !devices)] {
        paint_active_tab(document, id, active)?;
    }
    document.visible("audio-empty", rows.is_empty())?;
    document.text_ref(
        "audio-empty",
        if rows.is_empty() {
            if devices {
                "No audio devices"
            } else {
                "No active applications"
            }
        } else {
            ""
        },
    )?;
    // Reused across rows and properties; buffers grow only to the widest projected value.
    let mut slot_id = String::with_capacity(32);
    let mut value = String::with_capacity(8);
    for slot in 0..crate::taskbar::status::audio::AUDIO_POPUP_ROWS {
        let n = slot + 1;
        let row = rows.get(slot);
        slot_id.clear();
        let _ = write!(slot_id, "audio-slot-{n}");
        let base = slot_id.len();
        document.visible(&slot_id, row.is_some())?;
        let Some(row) = row else { continue };
        // Per-row RangeSpec under the current 100/150 cap; fill snapped into it.
        let spec = settings.slider_spec(row.volume_percent);
        let shown = spec.snap(f32::from(row.volume_percent));
        let is_stream = row.kind == crate::taskbar::status::audio::AudioRowKind::Stream;
        let is_input = row.id.starts_with("endpoint:source:");

        slot_id.truncate(base);
        slot_id.push_str("-label");
        document.text_ref(&slot_id, &row.label)?;
        // Stream title under the application name; endpoint rows leave it empty and hidden.
        slot_id.truncate(base);
        slot_id.push_str("-subtitle");
        document.visible(&slot_id, !row.subtitle.is_empty())?;
        document.text_ref(&slot_id, &row.subtitle)?;
        slot_id.truncate(base);
        slot_id.push_str("-default");
        let selectable =
            devices && !is_stream && (row.id.starts_with("endpoint:sink:") || is_input);
        document.visible(&slot_id, selectable)?;
        document.attribute(
            &slot_id,
            "aria-pressed",
            if row.selected { "true" } else { "false" },
        )?;
        let label = match (is_input, row.selected) {
            (false, true) => "Default output",
            (false, false) => "Set as default output",
            (true, true) => "Default input",
            (true, false) => "Set as default input",
        };
        document.attribute(&slot_id, "aria-label", label)?;
        slot_id.push_str("-on");
        document.visible(&slot_id, row.selected)?;
        slot_id.truncate(base);
        slot_id.push_str("-default-off");
        document.visible(&slot_id, !row.selected)?;
        value.clear();
        let _ = write!(value, "{}%", row.volume_percent);
        slot_id.truncate(base);
        slot_id.push_str("-value");
        document.text_ref(&slot_id, &value)?;
        // The row's own icon is the mute toggle; the red strike over it follows the mute state.
        slot_id.truncate(base);
        slot_id.push_str("-mute-slash");
        document.visible(&slot_id, row.muted)?;
        slot_id.truncate(base);
        slot_id.push_str("-fill");
        document.size(
            &slot_id,
            audio_fill_width(shown, spec.max),
            AUDIO_TRACK_HEIGHT,
        )?;
        slot_id.truncate(base);
        slot_id.push_str("-thumb");
        document.position(&slot_id, audio_thumb_left(shown, spec.max), AUDIO_THUMB_TOP)?;
        // WAI-ARIA 1.2 slider: range from aria-valuemin/max, current value from aria-valuenow.
        // Precedent: .vendor has no ARIA slider or dialog code (grep hits were unrelated); WAI-ARIA 1.2 APG slider.
        slot_id.truncate(base);
        slot_id.push_str("-track");
        document.attribute(&slot_id, "role", "slider")?;
        document.attribute(&slot_id, "aria-valuemin", "0")?;
        value.clear();
        let _ = write!(value, "{:.0}", spec.max);
        document.attribute(&slot_id, "aria-valuemax", &value)?;
        value.clear();
        let _ = write!(value, "{shown:.0}");
        document.attribute(&slot_id, "aria-valuenow", &value)?;
        for (suffix, visible) in [
            ("-icon-out", !is_stream && !is_input),
            ("-icon-in", !is_stream && is_input),
            ("-icon-app", is_stream),
        ] {
            slot_id.truncate(base);
            slot_id.push_str(suffix);
            document.visible(&slot_id, visible)?;
        }
    }
    document.toggle(
        "audio-raise-track",
        "audio-raise-knob",
        settings.raise_maximum,
    )?;
    paint_toggle_fill(document, "audio-raise-track", settings.raise_maximum)?;
    LAST_AUDIO_PROJECTION.with(|last| *last.borrow_mut() = Some(digest));
    Ok(())
}

/// Keyboard focus ring: the focused slider row gets the live accent outline; the raise-maximum
/// switch is the stop after the `rows` visible rows. The others clear it.
/// The caller runs this after every [`project_audio_full`], even when that
/// early-returns on an unchanged digest, so a repeat paint with the same
/// focus writes nothing and a focus move touches only the previous and
/// current targets. A rows/accent change or first paint repaints all.
/// Surface y of the top of the equalizer sliders' lane, and its height. The host maps pointer
/// positions to dB with the same numbers (see `quick_controls::host::equalizer`).
pub const EQ_LANE_TOP: f32 = 186.0;
pub const EQ_LANE_HEIGHT: f32 = 180.0;

/// Preset rows the picker shows at once; the host scrolls a window over the full list.
pub const EQ_PICKER_ROWS: usize = 6;

/// Equalizer section of the audio popup, as the host computed it from its settings.
pub struct EqualizerView<'a> {
    pub open: bool,
    pub enabled: bool,
    /// Preset name, or `Custom` while the sliders differ from every saved preset.
    pub preset: &'a str,
    pub bands: [i8; BAND_COUNT],
    /// Save applies to unsaved sliders only; Delete to a saved custom preset only.
    pub can_save: bool,
    pub can_delete: bool,
    /// The preset list replaces the sliders while open.
    pub picker_open: bool,
    /// The visible window of the preset list, at most `EQ_PICKER_ROWS` names.
    pub picker_rows: Vec<&'a str>,
}

/// Shows either the volume tabs and list, or the equalizer, and writes the sliders.
pub fn project_equalizer(
    document: &mut impl UiDocumentAccess,
    eq: &EqualizerView<'_>,
) -> Result<(), String> {
    let title = if eq.open { "Equalizer" } else { "Audio Volume" };
    document.text("audio-title", title.to_owned())?;
    document.visible("audio-eq-open", !eq.open)?;
    document.visible("audio-eq-back", eq.open)?;
    document.visible("audio-tabs-row", !eq.open)?;
    document.visible("audio-list", !eq.open)?;
    document.visible("audio-footer", !eq.open)?;
    document.visible("audio-eq", eq.open)?;
    document.toggle("eq-switch-track", "eq-switch-knob", eq.enabled)?;
    document.text(
        "eq-state-label",
        if eq.enabled { "On" } else { "Off" }.to_owned(),
    )?;
    document.visible("eq-controls", eq.enabled)?;
    document.text("eq-preset-name", eq.preset.to_owned())?;
    document.visible("eq-save", eq.can_save)?;
    document.visible("eq-delete", eq.can_delete)?;
    document.visible("eq-bands", !eq.picker_open)?;
    document.visible("eq-picker", eq.picker_open)?;
    for slot in 0..EQ_PICKER_ROWS {
        let id = format!("eq-pick-{slot}");
        match eq.picker_rows.get(slot) {
            Some(name) => {
                document.text(&id, (*name).to_owned())?;
                document.visible(&id, true)?;
            }
            None => document.visible(&id, false)?,
        }
    }
    for (index, db) in eq.bands.iter().enumerate() {
        project_equalizer_band(document, index, *db)?;
    }
    Ok(())
}

fn project_equalizer_band(
    document: &mut impl UiDocumentAccess,
    index: usize,
    db: i8,
) -> Result<(), String> {
    const TRACK_WIDTH: f32 = 6.0;
    const THUMB_SIZE: f32 = 14.0;
    const TRACK_LEFT: f32 = 17.0;
    const THUMB_LEFT: f32 = 13.0;
    let centre = EQ_LANE_HEIGHT / 2.0;
    let per_db = centre / f32::from(GAIN_LIMIT_DB);
    let shown = f32::from(db);
    let knob = centre - shown * per_db;
    let (fill_top, fill_height) = if db >= 0 {
        (knob, centre - knob)
    } else {
        (centre, knob - centre)
    };
    let value = if db == 0 {
        "0".to_owned()
    } else {
        format!("{db:+}")
    };
    document.text(&format!("eq-band-{index}-value"), value)?;
    document.position(&format!("eq-band-{index}-fill"), TRACK_LEFT, fill_top)?;
    document.size(&format!("eq-band-{index}-fill"), TRACK_WIDTH, fill_height)?;
    document.position(
        &format!("eq-band-{index}-thumb"),
        THUMB_LEFT,
        knob - THUMB_SIZE / 2.0,
    )
}

pub fn project_audio_focus(
    document: &mut impl UiDocumentAccess,
    focus: Option<usize>,
    rows: usize,
) -> Result<(), String> {
    let accent = crate::projection::task_accent();
    let accent_key = [accent.r, accent.g, accent.b, accent.a];
    let key: AudioFocusKey = (focus, rows, accent_key);
    let prev = LAST_AUDIO_FOCUS.with(|last| *last.borrow());
    if prev == Some(key) {
        return Ok(());
    }
    if let Some((prev_focus, _, _)) =
        prev.filter(|(_, prev_rows, prev_accent)| *prev_rows == rows && *prev_accent == accent_key)
    {
        paint_audio_focus_target(document, prev_focus, rows, accent, false)?;
        paint_audio_focus_target(document, focus, rows, accent, true)?;
    } else {
        for slot in 0..crate::taskbar::status::audio::AUDIO_POPUP_ROWS {
            paint_audio_focus_target(document, Some(slot), rows, accent, focus == Some(slot))?;
        }
        if rows >= crate::taskbar::status::audio::AUDIO_POPUP_ROWS {
            if focus == Some(rows) {
                paint_audio_focus_target(document, focus, rows, accent, true)?;
            } else {
                document.border_clear("audio-raise-track")?;
            }
        }
    }
    LAST_AUDIO_FOCUS.with(|last| *last.borrow_mut() = Some(key));
    Ok(())
}

/// One target with the original semantics: a slot stop paints its row
/// border, and a stop at `rows` also paints the raise track.
fn paint_audio_focus_target(
    document: &mut impl UiDocumentAccess,
    target: Option<usize>,
    rows: usize,
    accent: UiColor,
    active: bool,
) -> Result<(), String> {
    let Some(slot) = target else {
        return Ok(());
    };
    if slot < crate::taskbar::status::audio::AUDIO_POPUP_ROWS {
        let row = format!("audio-slot-{}", slot + 1);
        if active {
            document.border(&row, accent)?;
        } else {
            document.border_clear(&row)?;
        }
    }
    if slot == rows {
        if active {
            document.border("audio-raise-track", accent)?;
        } else {
            document.border_clear("audio-raise-track")?;
        }
    }
    Ok(())
}

/// App icon pixels for the audio popup. The resolver is built for the packaged asset root and the
/// user's icon theme on a worker thread, because scanning the theme directories is too slow for the
/// UI thread. Until that build lands the previous resolver (or none) is used, so the popup paints
/// its template glyphs and fills in the app icons on a later projection. The resolver keeps its raster
/// cache, so a repeat projection only re-applies cached rasters.
#[derive(Default)]
pub struct AudioIcons {
    /// Packaged root and theme the current or in-flight resolver was built for.
    key: Option<(std::path::PathBuf, String)>,
    /// The resolver for `key`, once the worker has delivered it.
    resolver: Option<IconResolver>,
    /// Receives the resolver for `key` while it is building. A worker that failed to start or
    /// panicked disconnects the channel, and the popup keeps its template glyphs.
    building: Option<std::sync::mpsc::Receiver<IconResolver>>,
    /// When the last build failed to start or died. The same key is retried once this has passed,
    /// on the next projection; a key change always starts a build at once.
    failed_at: Option<std::time::Instant>,
}

/// How long a failed resolver build waits before the next projection tries again.
const BUILD_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

impl AudioIcons {
    /// Starts building for `packaged_root` and `theme` when they changed, and adopts a finished build.
    /// A missing root leaves the compiled template glyph in place.
    pub fn ensure(&mut self, packaged_root: Option<&std::path::Path>, theme: &str) {
        let Some(root) = packaged_root else {
            return;
        };
        let now = std::time::Instant::now();
        let key_changed = self
            .key
            .as_ref()
            .is_none_or(|(key_root, key_theme)| key_root != root || key_theme != theme);
        let retry_due = self.building.is_none()
            && self
                .failed_at
                .is_some_and(|failed| now.duration_since(failed) >= BUILD_RETRY);
        if key_changed || retry_due {
            self.key = Some((root.to_path_buf(), theme.to_owned()));
            self.failed_at = None;
            self.building = Self::spawn_build(root.to_path_buf(), theme.to_owned());
            if self.building.is_none() {
                self.failed_at = Some(now);
            }
        }
        let Some(building) = &self.building else {
            return;
        };
        match building.try_recv() {
            Ok(resolver) => {
                self.resolver = Some(resolver);
                self.building = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.building = None;
                self.failed_at = Some(now);
            }
        }
    }

    /// `true` while a resolver for the current root and theme is still building. The caller
    /// schedules a projection to pick it up.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.building.is_some()
    }

    fn spawn_build(
        root: std::path::PathBuf,
        theme: String,
    ) -> Option<std::sync::mpsc::Receiver<IconResolver>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("audio-icon-resolver".to_owned())
            .spawn(move || {
                let resolver =
                    IconResolver::from_environment_with_theme(root, 0, Some(theme.as_str()));
                let _ = tx.send(resolver);
            });
        match spawned {
            Ok(_) => Some(rx),
            Err(err) => {
                flamewm_api::diag_eprintln!("audio icons: resolver thread not started: {err}");
                None
            }
        }
    }

    fn resolve(&mut self, icon_name: &str, px: u32) -> Option<RuntimeImage> {
        let resolver = self.resolver.as_mut()?;
        let size = IconSize::new(px, px);
        if let Ok(image) = resolve_icon(resolver, icon_name, size) {
            return Some(image);
        }
        resolver
            .prepare_generic_application(size)
            .ok()
            .map(RuntimeImage::from)
    }
}

/// Size of `.audio-row-icon` in `ui/shell/audio.html`.
const AUDIO_APP_ICON_PX: u32 = 20;

/// Paints the resolved desktop-entry icon for each visible playback stream. Endpoint rows keep
/// the static output/input glyphs projected by [`project_audio_full`].
pub fn project_audio_icons(
    document: &mut impl UiDocumentAccess,
    audio: &flamewm_api::system::AudioSnapshot,
    applications: &[DesktopApplication],
    tab: flamewm_shell_core::status::AudioTab,
    scroll_offset: u32,
    icons: &mut AudioIcons,
    packaged_root: Option<&std::path::Path>,
    icon_theme: &str,
) -> Result<(), String> {
    use std::fmt::Write as _;

    if tab != flamewm_shell_core::status::AudioTab::Applications {
        return Ok(());
    }
    icons.ensure(packaged_root, icon_theme);
    let rows =
        crate::taskbar::status::audio::visible_rows_shared(audio, applications, tab, scroll_offset);
    let mut icon_id = String::with_capacity(24);
    for (slot, row) in rows.iter().enumerate() {
        if row.kind != crate::taskbar::status::audio::AudioRowKind::Stream {
            continue;
        }
        let Some(image) = icons.resolve(&row.icon_name, AUDIO_APP_ICON_PX) else {
            continue;
        };
        icon_id.clear();
        let _ = write!(icon_id, "audio-slot-{}-icon-app", slot + 1);
        document.image_rgba8(&icon_id, image)?;
    }
    Ok(())
}

/// Lane x of the track's left edge (the `.audio-lane` starts 6px left of the track in audio.html).
const AUDIO_LANE_TRACK_OFFSET: f32 = 6.0;

/// Thumb top in lane coordinates: centres the knob on the track height.
const AUDIO_THUMB_TOP: f32 = (AUDIO_TRACK_HEIGHT - AUDIO_THUMB_SIZE) / 2.0;

/// Fill width: the knob's left half, the value's share of the knob travel, and the right half.
/// At 0% the fill is one knob wide, so the knob sits flush at the track's left end; at max the
/// fill spans the track and the knob sits flush at the right end.
fn audio_fill_width(shown: f32, max: f32) -> f32 {
    AUDIO_THUMB_SIZE / 2.0
        + shown / max * (AUDIO_TRACK_WIDTH - AUDIO_THUMB_SIZE)
        + AUDIO_THUMB_SIZE / 2.0
}

/// Thumb left edge in lane coordinates: the knob's left edge is the fill end minus one knob,
/// so it stays inside the track. `value_from_pointer` inverts this mapping for drag.
fn audio_thumb_left(shown: f32, max: f32) -> f32 {
    AUDIO_LANE_TRACK_OFFSET + shown / max * (AUDIO_TRACK_WIDTH - AUDIO_THUMB_SIZE)
}

#[cfg(test)]
mod audio_template_tests {
    use super::*;
    use crate::taskbar::status::audio::AUDIO_TRACK_X;
    use flamewm_api::system::{
        AudioEndpointKind, AudioEndpointSnapshot, AudioStreamSnapshot, ServiceAvailability,
    };
    use flamewm_shell_core::status::{AudioSettings, AudioTab};

    const AUDIO_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-audio.rwr"));

    // Forwards every write to the real compiled audio template while recording
    // what the projection assigned, so the test reads back per-row state.
    #[derive(Default)]
    struct Recorded {
        texts: std::collections::HashMap<String, String>,
        visible: std::collections::HashMap<String, bool>,
        widths: std::collections::HashMap<String, f32>,
        positions: std::collections::HashMap<String, (f32, f32)>,
        toggles: std::collections::HashMap<String, bool>,
        backgrounds: std::collections::HashMap<String, UiColor>,
        attributes: std::collections::HashMap<(String, String), String>,
    }

    struct AudioRecorder<'a> {
        document: &'a mut flamewm_ui_x11::UiDocument,
        recorded: Recorded,
    }

    impl<'a> AudioRecorder<'a> {
        fn new(document: &'a mut flamewm_ui_x11::UiDocument) -> Self {
            // Each recorder wraps a freshly decoded document, which must receive one full
            // projection even when an earlier test in this thread projected the same model.
            reset_audio_projection_cache();
            Self::new_keeping_cache(document)
        }

        /// Recorder for consecutive projections of the same document: leaves the
        /// thread's last-projection digest alone so the second call can skip.
        fn new_keeping_cache(document: &'a mut flamewm_ui_x11::UiDocument) -> Self {
            Self {
                document,
                recorded: Recorded::default(),
            }
        }
    }

    impl UiDocumentAccess for AudioRecorder<'_> {
        fn text(&mut self, id: &str, text: String) -> Result<(), String> {
            self.recorded.texts.insert(id.to_owned(), text.clone());
            UiDocumentAccess::text(self.document, id, text)
        }
        fn visible(&mut self, id: &str, visible: bool) -> Result<(), String> {
            self.recorded.visible.insert(id.to_owned(), visible);
            UiDocumentAccess::visible(self.document, id, visible)
        }
        fn size(&mut self, id: &str, width: f32, height: f32) -> Result<(), String> {
            self.recorded.widths.insert(id.to_owned(), width);
            UiDocumentAccess::size(self.document, id, width, height)
        }
        fn position(&mut self, id: &str, left: f32, top: f32) -> Result<(), String> {
            self.recorded.positions.insert(id.to_owned(), (left, top));
            UiDocumentAccess::position(self.document, id, left, top)
        }
        fn toggle(&mut self, track_id: &str, knob_id: &str, checked: bool) -> Result<(), String> {
            self.recorded.toggles.insert(track_id.to_owned(), checked);
            UiDocumentAccess::toggle(self.document, track_id, knob_id, checked)
        }
        fn background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
            self.recorded.backgrounds.insert(id.to_owned(), color);
            UiDocumentAccess::background(self.document, id, color)
        }
        fn background_clear(&mut self, id: &str) -> Result<(), String> {
            self.recorded.backgrounds.remove(id);
            UiDocumentAccess::background_clear(self.document, id)
        }
        fn attribute(&mut self, id: &str, name: &str, value: &str) -> Result<(), String> {
            self.recorded
                .attributes
                .insert((id.to_owned(), name.to_owned()), value.to_owned());
            UiDocumentAccess::attribute(self.document, id, name, value)
        }
        forward!(
            image_rgb8(id: &str, image: RuntimeImage),
            image_rgba8(id: &str, image: RuntimeImage),
            border(id: &str, color: UiColor),
            foreground(id: &str, color: UiColor),
            border_clear(id: &str),
            foreground_clear(id: &str),
            font_size(id: &str, size_px: f32),
            font_weight(id: &str, weight: u16),
            overflow(id: &str, x: flamewm_ui_x11::Overflow, y: flamewm_ui_x11::Overflow),
            layer(id: &str, layer: flamewm_ui_core::style::UiLayer),
        );
    }

    // Two outputs (default speakers at 120%, muted headphones at 40%), one
    // input at 70%, and two app streams at 80% and 25%.
    fn fixture_snapshot() -> crate::ShellSnapshot {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .audio
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints = vec![
            AudioEndpointSnapshot {
                id: 1,
                kind: AudioEndpointKind::Sink,
                name: "speakers".to_owned(),
                description: "Built-in Speakers".to_owned(),
                volume_percent: 120,
                muted: false,
                is_default: true,
            },
            AudioEndpointSnapshot {
                id: 2,
                kind: AudioEndpointKind::Sink,
                name: "headphones".to_owned(),
                description: "Headphones".to_owned(),
                volume_percent: 40,
                muted: true,
                is_default: false,
            },
            AudioEndpointSnapshot {
                id: 3,
                kind: AudioEndpointKind::Source,
                name: "mic".to_owned(),
                description: "Microphone".to_owned(),
                volume_percent: 70,
                muted: false,
                is_default: false,
            },
        ];
        std::rc::Rc::make_mut(&mut snapshot.system).audio.streams = vec![
            AudioStreamSnapshot {
                id: 10,
                endpoint_id: 1,
                name: "Firefox".to_owned(),
                media_name: Some("Track A".to_owned()),
                volume_percent: 80,
                muted: false,
                ..Default::default()
            },
            AudioStreamSnapshot {
                id: 11,
                endpoint_id: 1,
                name: "Spotify".to_owned(),
                volume_percent: 25,
                muted: true,
                ..Default::default()
            },
        ];
        snapshot
    }

    fn fixture(tab: AudioTab, raise_maximum: bool) -> Recorded {
        project(&fixture_snapshot(), tab, AudioSettings { raise_maximum })
    }

    fn project(
        snapshot: &crate::ShellSnapshot,
        tab: AudioTab,
        settings: AudioSettings,
    ) -> Recorded {
        let mut document =
            flamewm_ui_x11::decode_document(AUDIO_ARTIFACT).expect("audio artifact must decode");
        let mut recorder = AudioRecorder::new(&mut document);
        project_audio_full(
            &mut recorder,
            snapshot,
            &snapshot.applications,
            tab,
            settings,
            0,
        )
        .expect("every projected audio id must be a valid target");
        recorder.recorded
    }

    /// Same as `project`, but keeps the thread's last-projection digest so a
    /// repeat call can take the unchanged-model early return.
    fn project_keeping_cache(
        snapshot: &crate::ShellSnapshot,
        tab: AudioTab,
        settings: AudioSettings,
    ) -> Recorded {
        let mut document =
            flamewm_ui_x11::decode_document(AUDIO_ARTIFACT).expect("audio artifact must decode");
        let mut recorder = AudioRecorder::new_keeping_cache(&mut document);
        project_audio_full(
            &mut recorder,
            snapshot,
            &snapshot.applications,
            tab,
            settings,
            0,
        )
        .expect("every projected audio id must be a valid target");
        recorder.recorded
    }

    fn text<'a>(recorded: &'a Recorded, id: &str) -> &'a str {
        recorded.texts.get(id).map_or("<unset>", String::as_str)
    }

    #[test]
    fn devices_tab_projects_default_output_then_outputs_then_inputs_with_own_slider() {
        let recorded = fixture(AudioTab::Devices, false);
        assert_eq!(text(&recorded, "audio-slot-1-label"), "Built-in Speakers");
        assert_eq!(text(&recorded, "audio-slot-2-label"), "Headphones");
        assert_eq!(recorded.visible.get("audio-slot-1-default"), Some(&true));
        assert_eq!(recorded.visible.get("audio-slot-1-default-on"), Some(&true));
        assert_eq!(
            recorded.visible.get("audio-slot-1-default-off"),
            Some(&false)
        );
        assert_eq!(recorded.visible.get("audio-slot-2-default"), Some(&true));
        assert_eq!(
            recorded.visible.get("audio-slot-2-default-on"),
            Some(&false)
        );
        assert_eq!(
            recorded.visible.get("audio-slot-2-default-off"),
            Some(&true)
        );
        // The input row offers the same default control, labelled for inputs.
        assert_eq!(recorded.visible.get("audio-slot-3-default"), Some(&true));
        assert_eq!(
            recorded
                .attributes
                .get(&("audio-slot-3-default".to_owned(), "aria-label".to_owned()))
                .map(String::as_str),
            Some("Set as default input")
        );
        assert_eq!(text(&recorded, "audio-slot-3-label"), "Microphone");
        assert_eq!(recorded.visible.get("audio-slot-4"), Some(&false));
        // Cap 100: the 120% default output shows its real value but its fill snaps to the cap.
        assert_eq!(text(&recorded, "audio-slot-1-value"), "120%");
        assert_eq!(recorded.widths.get("audio-slot-1-fill"), Some(&350.0));
        assert_eq!(text(&recorded, "audio-slot-2-value"), "40%");
        assert_approx(
            recorded.widths.get("audio-slot-2-fill").copied(),
            16.0 + 334.0 * 0.4,
        );
        assert_eq!(recorded.visible.get("audio-slot-2-mute-slash"), Some(&true));
        assert_eq!(
            recorded.visible.get("audio-slot-1-mute-slash"),
            Some(&false)
        );
        assert_eq!(recorded.visible.get("audio-slot-1-icon-app"), Some(&false));
        // Output rows keep the volume icon; the source (microphone) row swaps to the input icon.
        assert_eq!(recorded.visible.get("audio-slot-1-icon-out"), Some(&true));
        assert_eq!(recorded.visible.get("audio-slot-1-icon-in"), Some(&false));
        assert_eq!(recorded.visible.get("audio-slot-3-icon-out"), Some(&false));
        assert_eq!(recorded.visible.get("audio-slot-3-icon-in"), Some(&true));
        assert_eq!(recorded.visible.get("audio-empty"), Some(&false));
        assert_eq!(recorded.toggles.get("audio-raise-track"), Some(&false));
    }

    /// Live-list regression: the open popup reprojects the same model after a USB output is
    /// connected. The new default output must appear, and the previous default must lose its
    /// marker, without reopening the popup.
    #[test]
    fn output_connected_while_open_is_listed_on_the_next_projection() {
        let settings = AudioSettings {
            raise_maximum: false,
        };
        let mut snapshot = fixture_snapshot();
        let _ = project_keeping_cache(&snapshot, AudioTab::Devices, settings);

        let audio = &mut std::rc::Rc::make_mut(&mut snapshot.system).audio;
        for endpoint in &mut audio.endpoints {
            endpoint.is_default = false;
        }
        audio.endpoints.push(AudioEndpointSnapshot {
            id: 4,
            kind: AudioEndpointKind::Sink,
            name: "alsa_output.usb-dac".to_owned(),
            description: "USB Audio DAC".to_owned(),
            volume_percent: 60,
            muted: false,
            is_default: true,
        });

        let recorded = project_keeping_cache(&snapshot, AudioTab::Devices, settings);
        assert_eq!(text(&recorded, "audio-slot-1-label"), "USB Audio DAC");
        assert_eq!(recorded.visible.get("audio-slot-1-default-on"), Some(&true));
        assert_eq!(text(&recorded, "audio-slot-2-label"), "Built-in Speakers");
        assert_eq!(
            recorded.visible.get("audio-slot-2-default-on"),
            Some(&false)
        );
        assert_eq!(
            recorded.visible.get("audio-slot-2-default-off"),
            Some(&true)
        );
        assert_eq!(text(&recorded, "audio-slot-3-label"), "Headphones");
        assert_eq!(text(&recorded, "audio-slot-4-label"), "Microphone");
    }

    #[test]
    fn device_rows_expose_slider_role_with_range_and_value() {
        // Speakers at 120% under the raised 150 cap: the slider range is 0..150 and now is 120.
        let recorded = fixture(AudioTab::Devices, true);
        let attr = |id: &str, name: &str| {
            recorded
                .attributes
                .get(&(id.to_owned(), name.to_owned()))
                .map(String::as_str)
        };
        assert_eq!(attr("audio-slot-1-track", "role"), Some("slider"));
        assert_eq!(attr("audio-slot-1-track", "aria-valuemin"), Some("0"));
        assert_eq!(attr("audio-slot-1-track", "aria-valuemax"), Some("150"));
        assert_eq!(attr("audio-slot-1-track", "aria-valuenow"), Some("120"));
    }

    #[test]
    fn raise_maximum_extends_the_slider_range_to_150_without_rescaling_values() {
        let recorded = fixture(AudioTab::Devices, true);
        assert_eq!(text(&recorded, "audio-slot-1-value"), "120%");
        assert_approx(
            recorded.widths.get("audio-slot-1-fill").copied(),
            16.0 + 334.0 * 0.8,
        );
        assert_approx(
            recorded.widths.get("audio-slot-2-fill").copied(),
            16.0 + 334.0 * 40.0 / 150.0,
        );
        assert_eq!(recorded.toggles.get("audio-raise-track"), Some(&true));
    }

    fn assert_approx(actual: Option<f32>, expected: f32) {
        let actual = actual.expect("fill width recorded");
        assert!(
            (actual - expected).abs() < 0.01,
            "got {actual}, want {expected}"
        );
    }

    fn assert_thumb_at(recorded: &Recorded, id: &str, left: f32) {
        let (x, y) = *recorded.positions.get(id).expect("thumb position recorded");
        assert!(
            (x - left).abs() < 0.01 && y == 0.0,
            "{id}: got ({x}, {y}), want ({left}, 0)"
        );
    }

    #[test]
    fn thumb_centre_maps_fraction_of_track_at_0_100_and_150_caps() {
        // The knob stays inside the track: left edge flush at 0% (lane x 6), right edge flush
        // at max (lane x 6 + 350 - 16 = 340 left edge).
        assert_eq!(audio_thumb_left(0.0, 100.0), 6.0);
        assert_eq!(audio_thumb_left(100.0, 100.0), 340.0);
        assert_eq!(audio_thumb_left(150.0, 150.0), 340.0);
        assert_eq!(audio_thumb_left(75.0, 150.0), 173.0);
        assert_eq!(
            AUDIO_THUMB_TOP, 0.0,
            "16px knob spans the 16px track height"
        );
        // Fill is one knob wide at 0% and spans the track at max.
        assert_eq!(audio_fill_width(0.0, 100.0), 16.0);
        assert_eq!(audio_fill_width(100.0, 100.0), 350.0);
    }

    #[test]
    fn thumb_position_follows_snapped_fill_under_cap() {
        // Cap 100: 120% snaps to the track end, so the knob's right edge is flush at lane 6 + 350.
        let capped = fixture(AudioTab::Devices, false);
        assert_thumb_at(&capped, "audio-slot-1-thumb", 340.0);
        assert_thumb_at(&capped, "audio-slot-2-thumb", 6.0 + 334.0 * 0.4);
        // Raise maximum: 120% of 150 is 0.8 of the travel.
        let raised = fixture(AudioTab::Devices, true);
        assert_thumb_at(&raised, "audio-slot-1-thumb", 6.0 + 334.0 * 0.8);
    }

    #[test]
    fn audio_icons_without_a_packaged_root_leave_the_template_glyph() {
        let mut icons = AudioIcons::default();
        icons.ensure(None, "breeze-dark");
        assert!(icons.key.is_none(), "no root means no build is started");
        assert!(icons.resolve("firefox", AUDIO_APP_ICON_PX).is_none());
    }

    #[test]
    fn audio_icons_rebuild_only_when_the_root_or_theme_changes() {
        let root = std::path::Path::new("/nonexistent/flamewm-audio-icons");
        let mut icons = AudioIcons::default();
        icons.ensure(Some(root), "breeze-dark");
        let first = icons.key.clone();
        assert_eq!(first, Some((root.to_path_buf(), "breeze-dark".to_owned())));
        icons.ensure(Some(root), "breeze-dark");
        assert_eq!(icons.key, first, "same root and theme keep the build");
        icons.ensure(Some(root), "Papirus");
        assert_eq!(
            icons.key,
            Some((root.to_path_buf(), "Papirus".to_owned())),
            "a theme change starts a build for the new theme"
        );
    }

    #[test]
    fn applications_tab_projects_playback_streams_with_app_icons() {
        let recorded = fixture(AudioTab::Applications, false);
        assert_eq!(text(&recorded, "audio-slot-1-label"), "Firefox");
        assert_eq!(text(&recorded, "audio-slot-2-label"), "Spotify");
        assert_eq!(recorded.visible.get("audio-slot-2-mute-slash"), Some(&true));
        assert_eq!(recorded.visible.get("audio-slot-1-icon-app"), Some(&true));
        assert_eq!(recorded.visible.get("audio-slot-1-icon-out"), Some(&false));
        // The stream's own title is the secondary line, so it never replaces the app name.
        assert_eq!(text(&recorded, "audio-slot-1-subtitle"), "Track A");
        assert_eq!(recorded.visible.get("audio-slot-1-subtitle"), Some(&true));
        assert_eq!(recorded.visible.get("audio-slot-2-subtitle"), Some(&false));
        // Endpoint rows never carry a stream subtitle.
        let devices = fixture(AudioTab::Devices, false);
        assert_eq!(devices.visible.get("audio-slot-1-subtitle"), Some(&false));
        assert_eq!(recorded.visible.get("audio-slot-3"), Some(&false));
        assert_eq!(
            recorded.backgrounds.get("audio-tab-apps"),
            Some(&ACTIVE_TAB_FILL)
        );
        assert_eq!(recorded.backgrounds.get("audio-tab-devices"), None);
    }

    #[test]
    fn devices_tab_active_fill_matches_calendar_tab_mechanism() {
        let recorded = fixture(AudioTab::Devices, false);
        assert_eq!(
            recorded.backgrounds.get("audio-tab-devices"),
            Some(&ACTIVE_TAB_FILL)
        );
        assert_eq!(recorded.backgrounds.get("audio-tab-apps"), None);
        assert!(!recorded.visible.contains_key("audio-tab-devices-bg"));
    }

    #[test]
    fn applications_tab_without_streams_shows_empty_state() {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .audio
            .availability = ServiceAvailability::Available;
        let recorded = project(&snapshot, AudioTab::Applications, AudioSettings::default());
        assert_eq!(recorded.visible.get("audio-empty"), Some(&true));
        assert_eq!(text(&recorded, "audio-empty"), "No active applications");
    }

    fn endpoint_row(volume_percent: u8, muted: bool) -> crate::taskbar::status::audio::RowSource {
        crate::taskbar::status::audio::RowSource {
            kind: crate::taskbar::status::audio::AudioRowKind::Endpoint,
            id: "endpoint:sink:1".to_owned(),
            label: "Speakers".to_owned(),
            subtitle: String::new(),
            icon_name: String::new(),
            volume_percent,
            muted,
            selected: false,
        }
    }

    #[test]
    fn projection_digest_changes_only_with_painted_state() {
        let rows = [endpoint_row(50, false)];
        let digest = audio_projection_digest(true, AudioSettings::default(), &rows);
        assert_eq!(
            digest,
            audio_projection_digest(true, AudioSettings::default(), &[endpoint_row(50, false)])
        );
        assert_ne!(
            digest,
            audio_projection_digest(false, AudioSettings::default(), &rows)
        );
        assert_ne!(
            digest,
            audio_projection_digest(
                true,
                AudioSettings {
                    raise_maximum: true
                },
                &rows
            )
        );
        assert_ne!(
            digest,
            audio_projection_digest(true, AudioSettings::default(), &[endpoint_row(51, false)])
        );
        assert_ne!(
            digest,
            audio_projection_digest(true, AudioSettings::default(), &[endpoint_row(50, true)])
        );
        assert_ne!(
            digest,
            audio_projection_digest(true, AudioSettings::default(), &[])
        );
    }

    #[test]
    fn identical_repeat_projection_skips_every_write() {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .audio
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints = vec![AudioEndpointSnapshot {
            id: 1,
            kind: AudioEndpointKind::Sink,
            name: "speakers".to_owned(),
            description: "Built-in Speakers".to_owned(),
            volume_percent: 50,
            muted: false,
            is_default: true,
        }];
        reset_audio_projection_cache();
        let first = project_keeping_cache(&snapshot, AudioTab::Devices, AudioSettings::default());
        assert_eq!(text(&first, "audio-slot-1-label"), "Built-in Speakers");
        // Same model again: the document already holds every value, so nothing is written.
        let second = project_keeping_cache(&snapshot, AudioTab::Devices, AudioSettings::default());
        assert!(second.texts.is_empty(), "{:?}", second.texts);
        assert!(second.visible.is_empty(), "{:?}", second.visible);
        assert!(second.widths.is_empty(), "{:?}", second.widths);
        assert!(second.positions.is_empty(), "{:?}", second.positions);
        assert!(second.attributes.is_empty(), "{:?}", second.attributes);
        assert!(second.toggles.is_empty(), "{:?}", second.toggles);
        assert!(second.backgrounds.is_empty(), "{:?}", second.backgrounds);
        // A visible change still rewrites the row.
        std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints[0].volume_percent = 60;
        let third = project_keeping_cache(&snapshot, AudioTab::Devices, AudioSettings::default());
        assert_eq!(text(&third, "audio-slot-1-value"), "60%");
    }

    const POPUP_VIEWPORT: (f32, f32) = (459.0, 460.0);

    // Synthetic layout fixture: sink 0%, sink 100% and source 50% on Devices;
    // an app stream at 150% on Applications. Raise-maximum is on, so the cap is 150.
    // Raw PulseAudio sink ids never reach the popup; the Devices row shows the
    // endpoint description instead.
    #[test]
    fn popup_hides_raw_sink_name_and_devices_row_uses_description() {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .audio
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system).audio.sink_name =
            "alsa_output.pci-x".to_owned();
        std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints = vec![AudioEndpointSnapshot {
            id: 1,
            kind: AudioEndpointKind::Sink,
            name: "alsa_output.pci-x".to_owned(),
            description: "Built-in Audio Analog Stereo".to_owned(),
            volume_percent: 50,
            muted: false,
            is_default: true,
        }];
        let recorded = project(&snapshot, AudioTab::Devices, AudioSettings::default());
        assert!(
            recorded
                .texts
                .values()
                .all(|value| !value.contains("alsa_output")),
            "raw sink id leaked: {:?}",
            recorded.texts
        );
        assert!(!recorded.texts.contains_key("audio-details"));
        assert_eq!(
            text(&recorded, "audio-slot-1-label"),
            "Built-in Audio Analog Stereo"
        );
    }

    fn layout_document(
        snapshot: &crate::ShellSnapshot,
        tab: AudioTab,
    ) -> flamewm_ui_x11::UiDocument {
        let mut document =
            flamewm_ui_x11::decode_document(AUDIO_ARTIFACT).expect("audio artifact must decode");
        {
            let mut recorder = AudioRecorder::new(&mut document);
            project_audio_full(
                &mut recorder,
                snapshot,
                &snapshot.applications,
                tab,
                AudioSettings {
                    raise_maximum: true,
                },
                0,
            )
            .expect("every projected audio id must be a valid target");
        }
        document
    }

    fn layout_rect(document: &flamewm_ui_x11::UiDocument, id: &str) -> (f32, f32, f32, f32) {
        document
            .layout_box_by_id(id, POPUP_VIEWPORT)
            .unwrap_or_else(|| panic!("no layout box for {id}"))
    }

    fn overlaps(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
        a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
    }

    fn inside(inner: (f32, f32, f32, f32), outer: (f32, f32, f32, f32)) -> bool {
        inner.0 >= outer.0
            && inner.1 >= outer.1
            && inner.0 + inner.2 <= outer.0 + outer.2
            && inner.1 + inner.3 <= outer.1 + outer.3
    }

    fn layout_snapshot() -> crate::ShellSnapshot {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .audio
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints = vec![
            AudioEndpointSnapshot {
                id: 1,
                kind: AudioEndpointKind::Sink,
                name: "sink-zero".to_owned(),
                description: "Sink Zero".to_owned(),
                volume_percent: 0,
                muted: false,
                is_default: true,
            },
            AudioEndpointSnapshot {
                id: 2,
                kind: AudioEndpointKind::Sink,
                name: "sink-full".to_owned(),
                description: "Sink Full".to_owned(),
                volume_percent: 100,
                muted: false,
                is_default: false,
            },
            AudioEndpointSnapshot {
                id: 3,
                kind: AudioEndpointKind::Source,
                name: "source-half".to_owned(),
                description: "Source Half".to_owned(),
                volume_percent: 50,
                muted: false,
                is_default: false,
            },
        ];
        std::rc::Rc::make_mut(&mut snapshot.system).audio.streams = vec![AudioStreamSnapshot {
            id: 10,
            endpoint_id: 1,
            name: "Loud App".to_owned(),
            volume_percent: 150,
            muted: false,
            ..Default::default()
        }];
        snapshot
    }

    #[test]
    fn layout_thumbs_centre_on_track_fraction_with_labels_clear() {
        let snapshot = layout_snapshot();
        let devices = layout_document(&snapshot, AudioTab::Devices);
        let apps = layout_document(&snapshot, AudioTab::Applications);
        // (document, slot, percent): fraction = percent / 150 under raise-maximum.
        let rows = [
            (&devices, 1, 0.0_f32),
            (&devices, 2, 100.0),
            (&devices, 3, 50.0),
            (&apps, 1, 150.0),
        ];
        for (document, n, percent) in rows {
            let track = layout_rect(document, &format!("audio-slot-{n}-track"));
            let thumb = layout_rect(document, &format!("audio-slot-{n}-thumb"));
            let value = layout_rect(document, &format!("audio-slot-{n}-value"));
            let label = layout_rect(document, &format!("audio-slot-{n}-label"));
            // The row's visible icon (output, input or app stream) is the mute toggle.
            let mute = ["out", "in", "app"]
                .into_iter()
                .map(|kind| layout_rect(document, &format!("audio-slot-{n}-icon-{kind}")))
                .find(|rect| rect.2 > 0.0)
                .expect("one row icon is laid out");
            let group = layout_rect(document, &format!("audio-slot-{n}"));

            // Knob centre is inset by half a knob: X + d/2 + fraction * (W - d).
            let travel = track.2 - AUDIO_THUMB_SIZE;
            let expected_x = track.0 + AUDIO_THUMB_SIZE / 2.0 + (percent / 150.0) * travel;
            let fill = layout_rect(document, &format!("audio-slot-{n}-fill"));
            assert!(
                (fill.3 - track.3).abs() <= 1.0 && (fill.1 - track.1).abs() <= 1.0,
                "slot {n} ({percent}%): fill {fill:?} must share track {track:?} height and top"
            );
            assert!(
                (fill.2 - (AUDIO_THUMB_SIZE + (percent / 150.0) * travel)).abs() <= 1.0,
                "slot {n} ({percent}%): fill width {} != knob + value x travel",
                fill.2
            );
            assert!(
                thumb.0 >= track.0 - 1.0 && thumb.0 + thumb.2 <= track.0 + track.2 + 1.0,
                "slot {n} ({percent}%): knob {thumb:?} must stay inside track {track:?}"
            );
            let thumb_cx = thumb.0 + thumb.2 / 2.0;
            assert!(
                (thumb_cx - expected_x).abs() <= 1.0,
                "slot {n} ({percent}%): thumb centre x {thumb_cx} != expected {expected_x} (track {track:?} thumb {thumb:?} group {group:?})"
            );
            assert!(
                ((track.0 - group.0) - AUDIO_TRACK_X).abs() <= 1.0
                    && (track.2 - AUDIO_TRACK_WIDTH).abs() <= 1.0,
                "slot {n}: track {track:?} is not at row x {AUDIO_TRACK_X} width {AUDIO_TRACK_WIDTH}"
            );
            let thumb_cy = thumb.1 + thumb.3 / 2.0;
            let track_cy = track.1 + track.3 / 2.0;
            assert!(
                (thumb_cy - track_cy).abs() <= 1.0,
                "slot {n}: thumb centre y {thumb_cy} != track centre y {track_cy}"
            );
            assert!(
                thumb.0 >= 0.0 && thumb.0 + thumb.2 <= POPUP_VIEWPORT.0,
                "slot {n}: thumb {thumb:?} leaves the popup width"
            );
            assert!(
                !overlaps(value, thumb),
                "slot {n} ({percent}%): percent label {value:?} intersects thumb {thumb:?}"
            );
            assert!(
                !overlaps(value, label),
                "slot {n}: value label {value:?} intersects name label {label:?}"
            );
            if n <= 2 && std::ptr::eq(document, &raw const devices) {
                let selector = layout_rect(document, &format!("audio-slot-{n}-default"));
                assert!(value.0 + value.2 <= selector.0);
                assert!(inside(selector, group));
            }
            assert!(
                inside(mute, group),
                "slot {n}: mute icon {mute:?} is outside row {group:?}"
            );
        }
    }
}

#[cfg(test)]
mod audio_list_css_tests {
    /// The device list must keep the template's 336px height: a stale shared `max-height`
    /// would clip the third row and leave a dead band above the footer.
    #[test]
    fn audio_list_is_not_capped_below_its_template_height() {
        let css = include_str!("../../../../ui/shell/flamewm.css");
        let start = css.find(".audio-list {").expect("audio-list rule");
        let body = &css[start..start + css[start..].find('}').expect("rule end")];
        assert!(!body.contains("max-height"), "{body}");
        assert!(include_str!("../../../../ui/shell/audio.html")
            .contains(".audio-list { position:relative; height:324px;"));
    }

    /// The volume popup has no Back button: it closes only, so nothing is stranded behind it. Its
    /// title is the shared popup header, the same one the Wi-Fi popup uses, and the equalizer
    /// button sits in that header.
    #[test]
    fn audio_header_is_the_shared_title_without_back_button() {
        let html = include_str!("../../../../ui/shell/audio.html");
        assert!(!html.contains("audio-back"), "back button must be removed");
        assert!(!html.contains("audio.back"), "back action must be removed");
        assert!(
            html.contains(r#"<div id="audio-title" class="popup-header-title">Audio Volume</div>"#),
            "title must use the shared header"
        );
        assert!(
            html.contains(r#"data-action="audio.eq.open""#),
            "equalizer button must open the equalizer"
        );
    }
}

#[cfg(test)]
mod audio_render_tests {
    //! Headless pixels of the real audio popup. The compiled template is projected, laid out and
    //! painted through the software chain (`PaintCommand` -> glyph masks -> `PixelOp` -> RGBA8),
    //! so the slider is checked on painted pixels, not only on layout boxes. Set
    //! `FLAMEWM_AUDIO_SHOT_DIR` to also dump each step as a raw RGBA8 frame.
    use super::*;
    use flamewm_api::system::{AudioEndpointKind, AudioEndpointSnapshot, ServiceAvailability};
    use flamewm_shell_core::status::{AudioSettings, AudioTab};

    const AUDIO_ARTIFACT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/flamewm-audio.rwr"));
    const VIEWPORT: (f32, f32) = (459.0, 460.0);
    /// Opaque panel-like backdrop the popup is composited over.
    const BACKDROP: [u8; 4] = [30, 33, 35, 255];

    fn output_snapshot(percent: u8) -> crate::ShellSnapshot {
        let mut snapshot = crate::ShellSnapshot::default();
        std::rc::Rc::make_mut(&mut snapshot.system)
            .audio
            .availability = ServiceAvailability::Available;
        std::rc::Rc::make_mut(&mut snapshot.system).audio.endpoints = vec![AudioEndpointSnapshot {
            id: 1,
            kind: AudioEndpointKind::Sink,
            name: "speakers".to_owned(),
            description: "Built-in Speakers".to_owned(),
            volume_percent: percent,
            muted: false,
            is_default: true,
        }];
        snapshot
    }

    /// The Devices tab projected at `percent` with the 100% cap (no raise-maximum).
    fn popup(percent: u8) -> flamewm_ui_x11::UiDocument {
        reset_audio_projection_cache();
        let mut document =
            flamewm_ui_x11::decode_document(AUDIO_ARTIFACT).expect("audio artifact must decode");
        project_audio_full(
            &mut document,
            &output_snapshot(percent),
            &[],
            AudioTab::Devices,
            AudioSettings {
                raise_maximum: false,
            },
            0,
        )
        .expect("every projected audio id must be a valid target");
        // The host always projects the equalizer section, closed by default; a fresh document
        // would otherwise lay it out in the flow.
        project_equalizer(
            &mut document,
            &EqualizerView {
                open: false,
                enabled: false,
                preset: "Default",
                bands: [0; BAND_COUNT],
                can_save: false,
                can_delete: false,
                picker_open: false,
                picker_rows: Vec::new(),
            },
        )
        .expect("every equalizer id must be a valid target");
        document
    }

    /// A host state with the equalizer switched on, so its sliders and picker are laid out.
    fn enabled_host() -> crate::quick_controls::host::equalizer::EqualizerUi {
        // No selection, so the preset list opens at its first row.
        let settings = flamewm_equalizer::settings::Settings {
            enabled: true,
            selected: None,
            ..Default::default()
        };
        crate::quick_controls::host::equalizer::EqualizerUi::with_settings(settings)
    }

    /// Projects the host's real equalizer state (not a hand-made view) onto `document`.
    fn project_host_state(
        document: &mut flamewm_ui_x11::UiDocument,
        ui: &crate::quick_controls::host::equalizer::EqualizerUi,
    ) {
        project_equalizer(document, &ui.view()).expect("every equalizer id must be a valid target");
    }

    /// A shown node has a non-zero layout box; a hidden one collapses to nothing.
    fn is_shown(document: &flamewm_ui_x11::UiDocument, id: &str) -> bool {
        document
            .layout_box_by_id(id, VIEWPORT)
            .is_some_and(|(_, _, width, height)| width > 0.0 && height > 0.0)
    }

    /// The equalizer view paints its switch, preset row and ten sliders. Each fill is as tall as
    /// its dB offset from the zero line, so the drawn curve matches the stored one.
    #[test]
    fn equalizer_view_paints_sliders_at_their_db_offsets() {
        let out_dir = std::env::var_os("FLAMEWM_AUDIO_SHOT_DIR").map(std::path::PathBuf::from);
        let bands = [6, 4, 2, 0, -2, -2, 0, 2, 4, 6];
        let mut document = popup(50);
        project_equalizer(
            &mut document,
            &EqualizerView {
                open: true,
                enabled: true,
                preset: "My mix",
                bands,
                can_save: false,
                can_delete: true,
                picker_open: false,
                picker_rows: Vec::new(),
            },
        )
        .expect("every equalizer id must be a valid target");
        let centre = EQ_LANE_HEIGHT / 2.0;
        let per_db = centre / 20.0;
        let up = rect_of(&document, "eq-band-0-fill");
        let down = rect_of(&document, "eq-band-4-fill");
        let up_lane = rect_of(&document, "eq-band-0-lane");
        let down_lane = rect_of(&document, "eq-band-4-lane");
        assert!(
            (up.3 - 6.0 * per_db).abs() < 0.01,
            "+6 dB fill height {}",
            up.3
        );
        assert!(
            (down.3 - 2.0 * per_db).abs() < 0.01,
            "-2 dB fill height {}",
            down.3
        );
        assert!(
            (up.1 + up.3 - (up_lane.1 + centre)).abs() < 0.01,
            "boost fill must end at the zero line"
        );
        assert!(
            (down.1 - (down_lane.1 + centre)).abs() < 0.01,
            "cut fill must start at the zero line"
        );
        let frame =
            flamewm_ui_x11::test_support::paint_popup_software(document, VIEWPORT, BACKDROP);
        if let Some(dir) = &out_dir {
            std::fs::write(dir.join("eq-open.rgba"), &frame).expect("write shot");
        }
    }

    /// Paints `document` and writes the frame when `FLAMEWM_AUDIO_SHOT_DIR` is set.
    fn paint_and_dump(name: &str, document: flamewm_ui_x11::UiDocument) {
        let frame =
            flamewm_ui_x11::test_support::paint_popup_software(document, VIEWPORT, BACKDROP);
        if let Some(dir) = std::env::var_os("FLAMEWM_AUDIO_SHOT_DIR") {
            std::fs::write(std::path::Path::new(&dir).join(name), &frame).expect("write shot");
        }
    }

    /// Delete and Save follow the host's real state through the projection: a built-in preset
    /// never shows Delete, Save shows only for unsaved sliders, and a saved custom preset shows
    /// Delete and hides Save.
    #[test]
    fn equalizer_buttons_follow_the_host_state_through_projection() {
        use crate::quick_controls::host::equalizer::EqualizerUi;
        let mut settings = flamewm_equalizer::settings::Settings {
            enabled: true,
            ..Default::default()
        };
        assert!(settings.select("Rock"));
        let mut ui = EqualizerUi::with_settings(settings);
        ui.apply_action("audio.eq.open");

        let mut document = popup(50);
        project_host_state(&mut document, &ui);
        assert!(
            !is_shown(&document, "eq-delete"),
            "built-in Rock must not show Delete"
        );
        assert!(
            !is_shown(&document, "eq-save"),
            "unchanged built-in must not show Save"
        );
        paint_and_dump("eq-builtin.rgba", document);

        // Dragging a slider to -16 dB leaves the preset: the sliders are unsaved.
        ui.begin_drag(3, EQ_LANE_TOP + EQ_LANE_HEIGHT * 0.9);
        ui.end_drag();
        let mut document = popup(50);
        project_host_state(&mut document, &ui);
        assert!(
            is_shown(&document, "eq-save"),
            "unsaved sliders must show Save"
        );
        assert!(
            !is_shown(&document, "eq-delete"),
            "unsaved sliders must not show Delete"
        );
        paint_and_dump("eq-unsaved.rgba", document);

        assert!(ui.apply_action("eq.save"));
        let mut document = popup(50);
        project_host_state(&mut document, &ui);
        assert!(
            !is_shown(&document, "eq-save"),
            "a saved preset must hide Save"
        );
        assert!(
            is_shown(&document, "eq-delete"),
            "a saved custom preset must show Delete"
        );
        paint_and_dump("eq-custom.rgba", document);
    }

    /// The back button shows only in the equalizer view, and the glyph only in the volume view.
    #[test]
    fn back_button_and_title_switch_with_the_equalizer_view() {
        let mut ui = enabled_host();
        let document = popup(50);
        assert!(!is_shown(&document, "audio-eq-back"));
        assert!(is_shown(&document, "audio-eq-open"));
        assert!(is_shown(&document, "audio-list"));

        ui.apply_action("audio.eq.open");
        let mut document = popup(50);
        project_host_state(&mut document, &ui);
        assert!(is_shown(&document, "audio-eq-back"));
        assert!(!is_shown(&document, "audio-eq-open"));
        assert!(!is_shown(&document, "audio-list"));
        assert!(is_shown(&document, "eq-bands"));
        paint_and_dump("eq-open-back.rgba", document);
    }

    /// The preset name opens a list of every preset; the wheel scrolls it one row at a time and
    /// a row pick selects the preset under it.
    #[test]
    fn preset_picker_lists_rows_scrolls_and_picks() {
        let mut ui = enabled_host();
        ui.apply_action("audio.eq.open");
        assert!(ui.apply_action("eq.picker.toggle"));
        let mut document = popup(50);
        project_host_state(&mut document, &ui);
        assert!(is_shown(&document, "eq-picker"));
        assert!(!is_shown(&document, "eq-bands"));
        assert!(is_shown(&document, "eq-pick-0"));
        assert!(is_shown(&document, "eq-pick-5"));
        paint_and_dump("eq-picker-top.rgba", document);

        assert!(ui.scroll_picker(48.0), "wheel down must move the window");
        let mut document = popup(50);
        project_host_state(&mut document, &ui);
        paint_and_dump("eq-picker-scrolled.rgba", document);
    }

    /// Open the projected native surface on an isolated X11 display for visual review.
    /// Close it by clicking the back button.
    #[test]
    #[ignore = "requires an X11 display and interactive close"]
    fn native_audio_preview() {
        use flamewm_ui_x11::{
            SurfaceConfig, SurfaceInputMode, SurfaceRole, SurfaceRuntime, UiTemplate,
        };
        let mut snapshot = output_snapshot(50);
        let audio = &mut std::rc::Rc::make_mut(&mut snapshot.system).audio;
        audio.endpoints.push(AudioEndpointSnapshot {
            id: 2,
            kind: AudioEndpointKind::Sink,
            name: "headphones".into(),
            description: "Very long USB headphones and external audio output device".into(),
            volume_percent: 100,
            muted: false,
            is_default: false,
        });
        let mut document = flamewm_ui_x11::decode_document(AUDIO_ARTIFACT).unwrap();
        reset_audio_projection_cache();
        project_audio_full(
            &mut document,
            &snapshot,
            &[],
            AudioTab::Devices,
            AudioSettings::default(),
            0,
        )
        .unwrap();
        flamewm_ui_x11::install_default_layout_measure();
        let mut runtime = SurfaceRuntime::new().unwrap();
        runtime
            .create_surface(
                UiTemplate::new(document),
                SurfaceConfig {
                    width: 459,
                    height: 460,
                    title: "FlameWM audio preview".into(),
                    role: SurfaceRole::Normal,
                    input: SurfaceInputMode::Interactive,
                    initially_visible: true,
                    x: 0,
                    y: 0,
                    identity: None,
                },
            )
            .unwrap();
        let mut reactor = flamewm_reactor::Reactor::new().unwrap();
        flamewm_ui_x11::run_surface_runtime_with_reactor_access(
            &mut runtime,
            &mut reactor,
            |_event, _runtime| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
    }

    fn pixel(frame: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * VIEWPORT.0 as usize + x as usize) * 4;
        [frame[i], frame[i + 1], frame[i + 2], frame[i + 3]]
    }

    /// Bright enough to be the white fill or knob rather than the dim track.
    fn is_fill(pixel: [u8; 4]) -> bool {
        pixel[0] > 200 && pixel[1] > 200 && pixel[2] > 200
    }

    fn rect_of(document: &flamewm_ui_x11::UiDocument, id: &str) -> (f32, f32, f32, f32) {
        document
            .layout_box_by_id(id, VIEWPORT)
            .unwrap_or_else(|| panic!("no layout box for {id}"))
    }

    #[test]
    fn slider_paints_pill_track_fill_and_knob_at_every_step() {
        let out_dir = std::env::var_os("FLAMEWM_AUDIO_SHOT_DIR").map(std::path::PathBuf::from);
        for percent in [0u8, 25, 50, 75, 100] {
            let document = popup(percent);
            let track = rect_of(&document, "audio-slot-1-track");
            let fill = rect_of(&document, "audio-slot-1-fill");
            let knob = rect_of(&document, "audio-slot-1-thumb");
            let frame =
                flamewm_ui_x11::test_support::paint_popup_software(document, VIEWPORT, BACKDROP);
            if let Some(dir) = &out_dir {
                std::fs::write(dir.join(format!("audio-{percent:03}.rgba")), &frame)
                    .expect("write shot");
            }
            let mid_y = (track.1 + track.3 / 2.0) as u32;

            // Fill and track share a height: the fill column is white for exactly the track rows.
            if percent > 0 {
                let column = (fill.0 + fill.2 / 2.0) as u32;
                let top = track.1 as u32;
                let rows = (top..top + track.3 as u32)
                    .filter(|&y| is_fill(pixel(&frame, column, y)))
                    .count();
                assert_eq!(
                    rows, track.3 as usize,
                    "{percent}%: fill rows must match track height"
                );
                assert!(
                    !is_fill(pixel(&frame, column, top - 2)),
                    "{percent}%: fill leaks above track"
                );
                assert!(
                    !is_fill(pixel(&frame, column, top + track.3 as u32 + 1)),
                    "{percent}%: fill leaks below track"
                );
            } else {
                assert!(
                    !is_fill(pixel(&frame, (track.0 + track.2 / 2.0) as u32, mid_y)),
                    "0%: track must be unfilled"
                );
            }

            // The knob is white at its centre and stays inside the track at every step.
            let knob_centre = (knob.0 + knob.2 / 2.0, knob.1 + knob.3 / 2.0);
            assert!(
                is_fill(pixel(&frame, knob_centre.0 as u32, knob_centre.1 as u32)),
                "{percent}%: knob must paint white at its centre"
            );
            assert!(
                knob.0 >= track.0 - 1.0 && knob.0 + knob.2 <= track.0 + track.2 + 1.0,
                "{percent}%: knob {knob:?} leaves track {track:?}"
            );
            let expected_x = track.0
                + AUDIO_THUMB_SIZE / 2.0
                + (track.2 - AUDIO_THUMB_SIZE) * f32::from(percent) / 100.0;
            assert!(
                (knob_centre.0 - expected_x).abs() <= 1.0,
                "{percent}%: knob centre {} != inset expectation {expected_x}",
                knob_centre.0
            );
        }
    }
}
