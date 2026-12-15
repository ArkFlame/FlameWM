use flamewm_api::system::{AudioDefaultOutputAction, MAX_VOLUME_PERCENT};
use flamewm_api::system::{
    AudioEndpointKind, AudioEndpointSnapshot, AudioMuteAction, AudioSnapshot, AudioTarget,
    AudioVolumeAction, ServiceAvailability, SystemAction, SystemSnapshot,
};
use flamewm_control_core::ControlRequest;
use flamewm_shell_core::status::AudioSettings;
use flamewm_shell_core::status::AudioTab;
use flamewm_shell_core::{AudioPopoverModel, AudioView};

use super::super::intent::StatusIntent;
use super::ceil_div;

/// Rows materialized by the audio popup template on each paged view.
pub const AUDIO_SLOT_COUNT: usize = AUDIO_POPUP_ROWS;

/// One explicit boost press on a mixer row, in percent.
pub const AUDIO_BOOST_STEP: u8 = 10;

/// Rows materialized by the Audio Volume popup template (`audio-slot-1..4`).
pub const AUDIO_POPUP_ROWS: usize = 4;
/// Vertical pitch of one popup row group, including its 8px CSS bottom margin.
pub const AUDIO_ROW_HEIGHT: u32 = 92;
/// Pixel height of `#audio-list` in `ui/shell/audio.html`.
pub const AUDIO_LIST_VIEWPORT: u32 = 336;
/// Slider track left edge and width in popup coordinates (see audio.html).
pub const AUDIO_TRACK_X: f32 = 58.0;
pub const AUDIO_TRACK_WIDTH: f32 = 350.0;
/// Track and fill height, matching `.audio-track` and `.audio-track-fill` in ui/shell/audio.html.
/// The fill shares the track's height and radius, so the iOS-style pill reads as one control.
pub const AUDIO_TRACK_HEIGHT: f32 = 16.0;
/// Round knob, matching `.audio-thumb` in ui/shell/audio.html. The knob stays inside the track:
/// its centre travels from `AUDIO_THUMB_SIZE / 2` to `AUDIO_TRACK_WIDTH - AUDIO_THUMB_SIZE / 2`.
pub const AUDIO_THUMB_SIZE: f32 = 16.0;

/// Identity of one visible-row projection.
///
/// `revision` is the audio helper's status revision; `generation` and
/// `server_generation` fence a restarted helper or `PulseAudio` server; `content`
/// hashes every snapshot field a row is built from. The content hash is the
/// safety net for snapshot paths that carry a default revision (the control-wire
/// decoder, the unavailable reset) and for a helper whose revision restarts:
/// the memo can never serve rows for a different model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VisibleRowsKey {
    revision: u64,
    generation: u64,
    server_generation: u64,
    content: u64,
}

impl VisibleRowsKey {
    fn of(snapshot: &AudioSnapshot, tab: flamewm_shell_core::status::AudioTab) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        // Exhaustive matches, not `matches!`: a future variant must not collide
        // with an existing one in the memo key.
        match tab {
            flamewm_shell_core::status::AudioTab::Devices => 0_u8,
            flamewm_shell_core::status::AudioTab::Applications => 1,
        }
        .hash(&mut hasher);
        for endpoint in snapshot.endpoints() {
            endpoint.id.hash(&mut hasher);
            match endpoint.kind {
                AudioEndpointKind::Sink => 0_u8,
                AudioEndpointKind::Source => 1,
            }
            .hash(&mut hasher);
            endpoint.description.hash(&mut hasher);
            endpoint.volume_percent.hash(&mut hasher);
            endpoint.muted.hash(&mut hasher);
            endpoint.is_default.hash(&mut hasher);
        }
        for stream in snapshot.streams() {
            stream.id.hash(&mut hasher);
            stream.app_name.hash(&mut hasher);
            stream.app_id.hash(&mut hasher);
            stream.process_binary.hash(&mut hasher);
            stream.media_name.hash(&mut hasher);
            stream.name.hash(&mut hasher);
            stream.volume_percent.hash(&mut hasher);
            stream.muted.hash(&mut hasher);
        }
        Self {
            revision: snapshot.revision,
            generation: snapshot.generation,
            server_generation: snapshot.server_generation,
            content: hasher.finish(),
        }
    }
}

thread_local! {
    static VISIBLE_ROWS_CACHE: std::cell::RefCell<Option<(VisibleRowsKey, u32, Vec<RowSource>)>> =
        const { std::cell::RefCell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRowKind {
    Endpoint,
    Stream,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioRowView {
    pub slot: usize,
    pub id: String,
    pub kind: AudioRowKind,
    pub label: String,
    pub volume_percent: u8,
    pub muted: bool,
    pub selected: bool,
}

/// Paged audio rows with stable model IDs.
///
/// Rows come only from `snapshot.audio.endpoints`/`snapshot.audio.streams`.
/// No synthetic rows are fabricated; paging selects a stable window and the
/// full model is preserved. Stable IDs are `endpoint:sink:<id>` /
/// `endpoint:source:<id>` for endpoints (kind included so a sink and a
/// source sharing a numeric id can never collide) and `stream:<id>`.
///
/// Legacy `endpoint:<id>` rows (no kind segment) resolve sink-first for
/// backward compatibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPopoverView {
    pub popover: AudioPopoverModel,
    pub active_page: usize,
    pub page_count: usize,
    pub visible_rows: Vec<AudioRowView>,
}

/// Single availability predicate for audio visibility, popover and actions.
/// `Unknown` means pending (the provider has not reported yet): it stays
/// visible and its actions are allowed, because the write is revision- and
/// generation-fenced and a rejected write is reconciled by the provider.
/// Only `Unavailable` disables the surface.
#[must_use]
pub fn audio_available(snapshot: &SystemSnapshot) -> bool {
    snapshot.audio.availability != ServiceAvailability::Unavailable
}

/// Deprecated duplicate of the core gated audio view: no production
/// callers (grep: no `audio::project(` outside this file; the in-file
/// availability test is the only remaining caller).
///
/// Parity verified field-by-field against
/// `StatusViews::from_snapshot_gated` in `flamewm-shell-core/src/status.rs`,
/// which `status::views` in `mod.rs` uses as the single source:
/// `visible` (`availability != Unavailable`, also set by `apply` via
/// `audio_available`), `enabled` (`== Available`), gated `muted`, the
/// volume-bucket icon, the visibility-gated `sink_name` label, and
/// `volume_percent.min(100)` all match exactly, with no intentional
/// divergence. `StatusViews::from_snapshot` itself delegates to the
/// gated constructor, so `apply` re-setting `visible` is idempotent.
/// Use `StatusViews::from_snapshot_gated(snapshot).audio` instead.
#[must_use]
#[deprecated(
    since = "0.2.48",
    note = "use StatusViews::from_snapshot_gated(snapshot).audio"
)]
pub fn project(snapshot: &SystemSnapshot) -> AudioView {
    apply(
        flamewm_shell_core::StatusViews::from_snapshot(snapshot).audio,
        snapshot,
    )
}

/// Applies the audio visibility rule to a base view already derived from the
/// same snapshot, so a caller that needs all three status views computes
/// `StatusViews::from_snapshot` once instead of once per widget.
#[must_use]
pub fn apply(mut view: AudioView, snapshot: &SystemSnapshot) -> AudioView {
    view.visible = audio_available(snapshot);
    view
}

#[must_use]
pub fn page_count(snapshot: &AudioSnapshot) -> usize {
    ceil_div(
        snapshot.endpoints().len() + snapshot.streams().len(),
        AUDIO_SLOT_COUNT,
    )
}

/// Page containing the default endpoint when present, else the first page.
/// Keeps the selected endpoint visible while paging the full model.
#[must_use]
pub fn active_page(snapshot: &AudioSnapshot) -> usize {
    let position = snapshot
        .endpoints()
        .iter()
        .position(|endpoint| endpoint.is_default);
    match position {
        Some(index) => index / AUDIO_SLOT_COUNT,
        None => 0,
    }
}

/// `(slot, row)` pairs for the active page, endpoints first then streams.
#[must_use]
pub fn paged_rows(snapshot: &AudioSnapshot) -> Vec<(usize, RowSource)> {
    paged_rows_for_page(snapshot, active_page(snapshot))
}

#[must_use]
pub fn paged_rows_for_page(snapshot: &AudioSnapshot, page: usize) -> Vec<(usize, RowSource)> {
    let total = snapshot.endpoints().len() + snapshot.streams().len();
    if total == 0 {
        return Vec::new();
    }
    let pages = ceil_div(total, AUDIO_SLOT_COUNT);
    let clamped = page.min(pages.saturating_sub(1));
    // Slice the page out before constructing rows: skipping a mapped
    // iterator would still build (and discard) each skipped RowSource.
    let endpoints = snapshot.endpoints();
    let streams = snapshot.streams();
    let start = clamped * AUDIO_SLOT_COUNT;
    let end = (start + AUDIO_SLOT_COUNT).min(total);
    let mut rows = Vec::with_capacity(end - start);
    if start < endpoints.len() {
        rows.extend(
            endpoints[start..end.min(endpoints.len())]
                .iter()
                .map(RowSource::from_endpoint),
        );
    }
    if end > endpoints.len() {
        let stream_start = start.saturating_sub(endpoints.len());
        rows.extend(
            streams[stream_start..end - endpoints.len()]
                .iter()
                .map(RowSource::from_stream),
        );
    }
    rows.into_iter().enumerate().collect()
}

/// Stable row identity for audio slot `slot` on the active page.
#[must_use]
pub fn slot_id(snapshot: &AudioSnapshot, slot: usize) -> Option<String> {
    paged_rows(snapshot)
        .into_iter()
        .find(|(page_slot, _)| *page_slot == slot)
        .map(|(_, row)| row.stable_id().to_owned())
}

#[must_use]
pub fn popover(snapshot: &SystemSnapshot) -> Option<AudioPopoverModel> {
    if !audio_available(snapshot) {
        return None;
    }
    // Only the audio model: the shared popover projection would also build the
    // media details and every network access-point row.
    AudioPopoverModel::from_snapshot(snapshot)
}

#[must_use]
pub fn popover_view(snapshot: &SystemSnapshot) -> Option<AudioPopoverView> {
    let popover = popover(snapshot)?;
    let count = page_count(&snapshot.audio);
    let page = active_page(&snapshot.audio).min(count.saturating_sub(1));
    let visible_rows = paged_rows_for_page(&snapshot.audio, page)
        .into_iter()
        .map(|(slot, row)| row.into_view(slot))
        .collect();
    Some(AudioPopoverView {
        popover,
        active_page: page,
        page_count: count,
        visible_rows,
    })
}

/// Devices-tab rank: default output, other outputs, then inputs.
fn endpoint_rank(endpoint: &AudioEndpointSnapshot) -> u8 {
    match (endpoint.kind, endpoint.is_default) {
        (AudioEndpointKind::Sink, true) => 0,
        (AudioEndpointKind::Sink, false) => 1,
        (AudioEndpointKind::Source, _) => 2,
    }
}

/// Devices-tab order without allocating or sorting a pointer vector: three
/// filtered passes over the provider slice, equivalent to a stable sort by
/// [`endpoint_rank`] because each pass preserves provider order.
fn ordered_endpoints(snapshot: &AudioSnapshot) -> impl Iterator<Item = &AudioEndpointSnapshot> {
    (0..=2).flat_map(move |rank| {
        snapshot
            .endpoints()
            .iter()
            .filter(move |endpoint| endpoint_rank(endpoint) == rank)
    })
}

/// Total rows on `tab`, without materializing row labels or ids.
#[must_use]
pub fn tab_row_count(snapshot: &AudioSnapshot, tab: flamewm_shell_core::status::AudioTab) -> usize {
    match tab {
        flamewm_shell_core::status::AudioTab::Applications => snapshot.streams().len(),
        flamewm_shell_core::status::AudioTab::Devices => snapshot.endpoints().len(),
    }
}

/// Visible popup rows for `tab` at `scroll_offset` (px). Projection and host
/// routing both call this so `audio.slot.N.*` always names the projected row.
#[must_use]
pub fn visible_rows(
    snapshot: &AudioSnapshot,
    tab: flamewm_shell_core::status::AudioTab,
    scroll_offset: u32,
) -> Vec<RowSource> {
    let key = VisibleRowsKey::of(snapshot, tab);
    if let Some(rows) = VISIBLE_ROWS_CACHE.with(|cache| {
        cache
            .borrow()
            .as_ref()
            .and_then(|(cached_key, cached_offset, rows)| {
                (*cached_key == key && *cached_offset == scroll_offset).then(|| rows.clone())
            })
    }) {
        return rows;
    }
    // The window is computed from the row count, so only the visible rows build
    // their owned ids and labels; the full tab list used to be materialized first.
    let total = tab_row_count(snapshot, tab);
    let (first, last) = flamewm_shell_core::status::visible_window(
        total,
        AUDIO_ROW_HEIGHT,
        AUDIO_LIST_VIEWPORT,
        scroll_offset,
    );
    let shown = last.saturating_sub(first).min(AUDIO_POPUP_ROWS);
    let rows: Vec<RowSource> = match tab {
        AudioTab::Applications => snapshot
            .streams()
            .iter()
            .skip(first)
            .take(shown)
            .map(RowSource::from_stream)
            .collect(),
        // Popup order: default output, other outputs, then inputs.
        AudioTab::Devices => ordered_endpoints(snapshot)
            .skip(first)
            .take(shown)
            .map(RowSource::from_endpoint)
            .collect(),
    };
    VISIBLE_ROWS_CACHE.with(|cache| {
        *cache.borrow_mut() = Some((key, scroll_offset, rows.clone()));
    });
    rows
}

#[must_use]
pub fn default_endpoint_row(snapshot: &AudioSnapshot) -> Option<RowSource> {
    // The default *output* sink only: `is_default` is also set on the default source (microphone),
    // and the media keys adjust the default sink, so the OSD must read that same endpoint.
    default_row_of_kind(snapshot, AudioEndpointKind::Sink)
}

/// Default input (microphone) endpoint row for the battery popup's microphone row.
#[must_use]
pub fn default_source_row(snapshot: &AudioSnapshot) -> Option<RowSource> {
    default_row_of_kind(snapshot, AudioEndpointKind::Source)
}

fn default_row_of_kind(snapshot: &AudioSnapshot, kind: AudioEndpointKind) -> Option<RowSource> {
    default_endpoint_of_kind(snapshot, kind).map(RowSource::from_endpoint)
}

/// The default endpoint of `kind` as the raw model reading, without building the row's
/// owned id/label strings. Per-turn readers (the volume OSD) use this.
///
/// This single short-circuiting `find` is the direct lookup, not a redundant
/// scan: `AudioSnapshot` carries no default endpoint id or index (only the
/// sink's `sink_name` string, with no source counterpart), and endpoint ids
/// are provider ids, not slice indices. The producer sets `is_default` on
/// the endpoint(s) matching those names, so flag-plus-kind is the only
/// index-free key available. `ordered_endpoints`' three ranked passes are
/// not involved here; endpoint counts are hardware sinks/sources.
fn default_endpoint_of_kind(
    snapshot: &AudioSnapshot,
    kind: AudioEndpointKind,
) -> Option<&AudioEndpointSnapshot> {
    snapshot
        .endpoints()
        .iter()
        .find(|endpoint| endpoint.is_default && endpoint.kind == kind)
}

/// Live `(volume_percent, muted)` of the default output sink, allocation-free: the volume OSD
/// reads it on every shell turn and only needs those two fields.
#[must_use]
pub fn default_sink_level(snapshot: &AudioSnapshot) -> Option<(u8, bool)> {
    default_endpoint_of_kind(snapshot, AudioEndpointKind::Sink)
        .map(|endpoint| (endpoint.volume_percent, endpoint.muted))
}

/// Resolve a stable endpoint/stream row id into one revision-fenced action.
#[must_use]
pub fn system_action_for_row(
    snapshot: &SystemSnapshot,
    row_id: &str,
    percent: Option<u8>,
    muted: Option<bool>,
) -> Option<ControlRequest> {
    if !audio_available(snapshot) {
        return None;
    }
    let target = if let Some(rest) = row_id.strip_prefix("endpoint:") {
        let (kind, id): (flamewm_api::system::AudioEndpointKind, u32) =
            if let Some((kind_name, id_text)) = rest.split_once(':') {
                let id = id_text.parse::<u32>().ok()?;
                match kind_name {
                    "sink" => (flamewm_api::system::AudioEndpointKind::Sink, id),
                    "source" => (flamewm_api::system::AudioEndpointKind::Source, id),
                    _ => return None,
                }
            } else {
                // Legacy `endpoint:<id>` resolves sink-first, matching the
                // documented compatibility rule when sink/source ids overlap.
                let id = rest.parse::<u32>().ok()?;
                let endpoint = snapshot
                    .audio
                    .endpoints()
                    .iter()
                    .find(|endpoint| {
                        endpoint.id == id
                            && endpoint.kind == flamewm_api::system::AudioEndpointKind::Sink
                    })
                    .or_else(|| {
                        snapshot
                            .audio
                            .endpoints()
                            .iter()
                            .find(|endpoint| endpoint.id == id)
                    })?;
                (endpoint.kind, id)
            };
        snapshot
            .audio
            .endpoints()
            .iter()
            .find(|endpoint| endpoint.id == id && endpoint.kind == kind)?;
        AudioTarget::Endpoint { id, kind }
    } else {
        let id = row_id.strip_prefix("stream:")?;
        let id = id.parse::<u32>().ok()?;
        snapshot
            .audio
            .streams()
            .iter()
            .find(|stream| stream.id == id)?;
        AudioTarget::Stream { id }
    };
    volume_action(snapshot, target, percent, muted)
}

/// Volume target and percent carried by a held drag write, if it is one.
#[must_use]
pub fn pending_volume(request: &ControlRequest) -> Option<(AudioTarget, u8)> {
    match request {
        ControlRequest::SystemAction {
            action: SystemAction::SetVolume(action),
            ..
        } => Some((action.target, action.percent)),
        _ => None,
    }
}

/// Confirmed volume percent for `target`, if that row is present in `audio`.
#[must_use]
pub fn target_volume(audio: &AudioSnapshot, target: AudioTarget) -> Option<u8> {
    match target {
        AudioTarget::Endpoint { id, kind } => audio
            .endpoints
            .iter()
            .find(|endpoint| endpoint.id == id && endpoint.kind == kind)
            .map(|endpoint| endpoint.volume_percent),
        AudioTarget::Stream { id } => audio
            .streams
            .iter()
            .find(|stream| stream.id == id)
            .map(|stream| stream.volume_percent),
    }
}

/// Copy of `audio` with only `target`'s volume replaced by `percent`: the drag's
/// optimistic projection. Mute and every other field stay confirmed, and the result is
/// `None` when the target is no longer in the snapshot, so no row is invented.
#[must_use]
pub fn optimistic_volume(
    audio: &AudioSnapshot,
    target: AudioTarget,
    percent: u8,
) -> Option<AudioSnapshot> {
    let mut audio = audio.clone();
    match target {
        AudioTarget::Endpoint { id, kind } => {
            let endpoint = audio
                .endpoints
                .iter_mut()
                .find(|endpoint| endpoint.id == id && endpoint.kind == kind)?;
            endpoint.volume_percent = percent;
        }
        AudioTarget::Stream { id } => {
            let stream = audio.streams.iter_mut().find(|stream| stream.id == id)?;
            stream.volume_percent = percent;
        }
    }
    Some(audio)
}

/// Revision- and generation-fenced volume/mute request for a resolved target.
fn volume_action(
    snapshot: &SystemSnapshot,
    target: AudioTarget,
    percent: Option<u8>,
    muted: Option<bool>,
) -> Option<ControlRequest> {
    let action = match (percent, muted) {
        (Some(percent), None) if percent <= MAX_VOLUME_PERCENT => {
            SystemAction::SetVolume(AudioVolumeAction {
                target,
                percent,
                generation: snapshot.audio.generation,
                server_generation: snapshot.audio.server_generation,
            })
        }
        (None, Some(muted)) => SystemAction::SetMute(AudioMuteAction {
            target,
            muted,
            generation: snapshot.audio.generation,
            server_generation: snapshot.audio.server_generation,
        }),
        _ => return None,
    };
    Some(ControlRequest::SystemAction {
        action,
        expected_revision: snapshot.revision,
    })
}

#[must_use]
pub fn default_output_request(snapshot: &SystemSnapshot, row_id: &str) -> Option<ControlRequest> {
    if !audio_available(snapshot) {
        return None;
    }
    let id = row_id.strip_prefix("endpoint:sink:")?.parse::<u32>().ok()?;
    let endpoint = snapshot
        .audio
        .endpoints()
        .iter()
        .find(|endpoint| endpoint.id == id && endpoint.kind == AudioEndpointKind::Sink)?;
    if endpoint.is_default {
        return None;
    }
    Some(ControlRequest::SystemAction {
        action: SystemAction::SetDefaultOutput(AudioDefaultOutputAction {
            endpoint_id: id,
            generation: snapshot.audio.generation,
            server_generation: snapshot.audio.server_generation,
        }),
        expected_revision: snapshot.revision,
    })
}

/// One wheel tick over the volume tray: moves the default output sink by one media step and
/// clamps it to `0..=cap` (the live "raise maximum" cap). `None` when no default sink is
/// available or the step leaves the volume unchanged, so a clamped tick sends nothing.
#[must_use]
pub fn wheel_volume_request(
    snapshot: &SystemSnapshot,
    cap: u8,
    up: bool,
) -> Option<ControlRequest> {
    if !audio_available(snapshot) {
        return None;
    }
    // Resolve the endpoint directly: building the row's owned id/label only to parse
    // the id back into the same target was two allocations per wheel tick.
    let endpoint = default_endpoint_of_kind(&snapshot.audio, AudioEndpointKind::Sink)?;
    let current = endpoint.volume_percent;
    // An upward tick must never lower the level: when the live level is above the cap
    // (raise-maximum was just turned off at 140%), clamping to the cap is a decrease.
    if up && current >= cap {
        return None;
    }
    let percent = flamewm_platform::system::stepped_volume(current, up, cap);
    if percent == current {
        return None;
    }
    volume_action(
        snapshot,
        AudioTarget::Endpoint {
            id: endpoint.id,
            kind: endpoint.kind,
        },
        Some(percent),
        None,
    )
}

/// Trimmed candidate text, or `None` when absent or blank.
fn non_blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSource {
    pub kind: AudioRowKind,
    pub id: String,
    pub label: String,
    pub volume_percent: u8,
    pub muted: bool,
    pub selected: bool,
}

impl RowSource {
    fn endpoint_kind_name(kind: flamewm_api::system::AudioEndpointKind) -> &'static str {
        match kind {
            flamewm_api::system::AudioEndpointKind::Sink => "sink",
            flamewm_api::system::AudioEndpointKind::Source => "source",
        }
    }

    #[must_use]
    pub fn from_endpoint(endpoint: &flamewm_api::system::AudioEndpointSnapshot) -> Self {
        let fallback = match endpoint.kind {
            flamewm_api::system::AudioEndpointKind::Sink => "Output device",
            flamewm_api::system::AudioEndpointKind::Source => "Input device",
        };
        let label = non_blank(Some(&endpoint.description))
            .unwrap_or(fallback)
            .to_owned();
        Self {
            kind: AudioRowKind::Endpoint,
            id: format!(
                "endpoint:{}:{}",
                Self::endpoint_kind_name(endpoint.kind),
                endpoint.id
            ),
            label,
            volume_percent: endpoint.volume_percent,
            muted: endpoint.muted,
            selected: endpoint.is_default,
        }
    }

    #[must_use]
    pub fn from_stream(stream: &flamewm_api::system::AudioStreamSnapshot) -> Self {
        Self {
            kind: AudioRowKind::Stream,
            id: format!("stream:{}", stream.id),
            label: [
                stream.app_name.as_deref(),
                stream.app_id.as_deref(),
                stream.process_binary.as_deref(),
                stream.media_name.as_deref(),
                Some(stream.name.as_str()),
            ]
            .into_iter()
            .find_map(non_blank)
            .unwrap_or("Unknown application")
            .to_owned(),
            volume_percent: stream.volume_percent,
            muted: stream.muted,
            selected: false,
        }
    }

    #[must_use]
    pub fn stable_id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn into_view(self, slot: usize) -> AudioRowView {
        AudioRowView {
            slot,
            id: self.id,
            kind: self.kind,
            label: self.label,
            volume_percent: self.volume_percent,
            muted: self.muted,
            selected: self.selected,
        }
    }
}

/// True for input (source) endpoint rows: `endpoint:source:<id>`.
#[must_use]
pub fn row_is_input(row: &RowSource) -> bool {
    row.id.starts_with("endpoint:source:")
}

/// Slider cap for one row: input devices allow the full explicit boost range
/// ([`MAX_VOLUME_PERCENT`]) so a microphone can be raised above 100% without
/// enabling the output "raise maximum" switch; every other row keeps that switch.
#[must_use]
pub fn row_max_percent(settings: AudioSettings, row: &RowSource) -> u8 {
    if row_is_input(row) {
        MAX_VOLUME_PERCENT
    } else {
        settings.max_percent()
    }
}

/// Slider spec for one row at `value` under its own cap.
#[must_use]
pub fn row_slider_spec(
    settings: AudioSettings,
    row: &RowSource,
    value: u8,
) -> flamewm_ui_core::range::RangeSpec {
    flamewm_ui_core::range::RangeSpec::new(
        0.0,
        f32::from(row_max_percent(settings, row)),
        1.0,
        f32::from(value),
    )
}

/// One explicit boost press: raise the row by [`AUDIO_BOOST_STEP`], capped at
/// [`MAX_VOLUME_PERCENT`]. `None` when the row is already at or above the
/// accepted maximum or audio is unavailable, so a clamped press sends nothing
/// (and a boost can never turn into a decrease).
#[must_use]
pub fn boost_request(snapshot: &SystemSnapshot, row: &RowSource) -> Option<ControlRequest> {
    if row.volume_percent >= MAX_VOLUME_PERCENT {
        return None;
    }
    let percent = row
        .volume_percent
        .saturating_add(AUDIO_BOOST_STEP)
        .min(MAX_VOLUME_PERCENT);
    system_action_for_row(snapshot, &row.id, Some(percent), None)
}

#[must_use]
pub fn intent(snapshot: &SystemSnapshot) -> Option<StatusIntent> {
    audio_available(snapshot).then_some(StatusIntent::Audio)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_api::system::{AudioEndpointKind, AudioEndpointSnapshot, AudioStreamSnapshot};

    #[test]
    fn default_endpoint_row_is_the_default_sink_even_when_a_default_source_is_listed_first() {
        let snapshot = AudioSnapshot {
            availability: ServiceAvailability::Available,
            endpoints: vec![
                AudioEndpointSnapshot {
                    id: 7,
                    kind: AudioEndpointKind::Source,
                    name: "mic".to_owned(),
                    description: String::new(),
                    volume_percent: 20,
                    muted: false,
                    is_default: true,
                },
                AudioEndpointSnapshot {
                    id: 3,
                    kind: AudioEndpointKind::Sink,
                    name: "sink".to_owned(),
                    description: String::new(),
                    volume_percent: 60,
                    muted: false,
                    is_default: true,
                },
            ],
            ..AudioSnapshot::default()
        };
        let row = default_endpoint_row(&snapshot).expect("default sink row");
        assert_eq!(row.id, "endpoint:sink:3");
        assert_eq!(row.volume_percent, 60);
    }

    #[test]
    fn endpoint_row_maps_to_revision_fenced_volume_action() {
        let mut snapshot = SystemSnapshot {
            revision: 9,
            ..SystemSnapshot::default()
        };
        snapshot.audio.availability = ServiceAvailability::Available;
        snapshot.audio.generation = 3;
        snapshot.audio.server_generation = 4;
        snapshot.audio.endpoints.push(AudioEndpointSnapshot {
            id: 7,
            kind: AudioEndpointKind::Sink,
            name: "sink".to_owned(),
            description: String::new(),
            volume_percent: 50,
            muted: false,
            is_default: true,
        });
        assert_eq!(
            system_action_for_row(&snapshot, "endpoint:sink:7", Some(60), None),
            Some(ControlRequest::SystemAction {
                action: SystemAction::SetVolume(AudioVolumeAction {
                    target: AudioTarget::Endpoint {
                        id: 7,
                        kind: AudioEndpointKind::Sink
                    },
                    percent: 60,
                    generation: 3,
                    server_generation: 4
                }),
                expected_revision: 9
            })
        );
    }

    #[test]
    fn active_page_keeps_default_endpoint_and_stream_rows_reachable() {
        let mut snapshot = AudioSnapshot::default();
        for id in 1..=5 {
            snapshot.endpoints.push(AudioEndpointSnapshot {
                id,
                kind: AudioEndpointKind::Sink,
                name: format!("sink-{id}"),
                description: String::new(),
                volume_percent: 50,
                muted: false,
                is_default: id == 5,
            });
        }
        snapshot.streams.push(AudioStreamSnapshot {
            id: 9,
            endpoint_id: 5,
            name: "app".to_owned(),
            volume_percent: 50,
            muted: false,
            ..Default::default()
        });
        assert_eq!(active_page(&snapshot), 1);
        assert_eq!(slot_id(&snapshot, 0), Some("endpoint:sink:5".to_owned()));
        assert_eq!(slot_id(&snapshot, 1), Some("stream:9".to_owned()));
    }

    fn sink_fixture(availability: ServiceAvailability) -> SystemSnapshot {
        let mut snapshot = SystemSnapshot {
            revision: 5,
            ..SystemSnapshot::default()
        };
        snapshot.audio.availability = availability;
        snapshot.audio.generation = 1;
        snapshot.audio.server_generation = 2;
        snapshot.audio.endpoints.push(AudioEndpointSnapshot {
            id: 7,
            kind: AudioEndpointKind::Sink,
            name: "sink".to_owned(),
            description: String::new(),
            volume_percent: 50,
            muted: false,
            is_default: true,
        });
        snapshot
    }

    #[test]
    #[allow(deprecated)]
    fn availability_predicate_is_shared_by_visibility_popover_actions_and_intent() {
        for availability in [
            ServiceAvailability::Unknown,
            ServiceAvailability::Available,
            ServiceAvailability::Unavailable,
        ] {
            let snapshot = sink_fixture(availability);
            let allowed = audio_available(&snapshot);
            assert_eq!(
                project(&snapshot).visible,
                allowed,
                "{availability:?} visibility"
            );
            assert_eq!(
                popover(&snapshot).is_some(),
                allowed,
                "{availability:?} popover"
            );
            assert_eq!(
                system_action_for_row(&snapshot, "endpoint:sink:7", Some(60), None).is_some(),
                allowed,
                "{availability:?} volume action"
            );
            assert_eq!(
                intent(&snapshot).is_some(),
                allowed,
                "{availability:?} intent"
            );
        }
    }

    #[test]
    fn devices_order_is_default_output_other_outputs_then_inputs() {
        use flamewm_shell_core::status::AudioTab;
        let mut snapshot = AudioSnapshot::default();
        for (id, kind, is_default) in [
            (3, AudioEndpointKind::Source, false),
            (2, AudioEndpointKind::Sink, false),
            (1, AudioEndpointKind::Sink, true),
        ] {
            snapshot.endpoints.push(AudioEndpointSnapshot {
                id,
                kind,
                name: format!("dev-{id}"),
                description: String::new(),
                volume_percent: 10,
                muted: false,
                is_default,
            });
        }
        let ids: Vec<String> = visible_rows(&snapshot, AudioTab::Devices, 0)
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(
            ids,
            ["endpoint:sink:1", "endpoint:sink:2", "endpoint:source:3"]
        );
        assert_eq!(visible_rows(&snapshot, AudioTab::Applications, 0).len(), 0);
    }

    #[test]
    fn popup_window_caps_visible_rows_at_the_popup_slot_count() {
        use flamewm_shell_core::status::AudioTab;
        let mut snapshot = AudioSnapshot::default();
        for id in 1..=6 {
            snapshot.streams.push(AudioStreamSnapshot {
                id,
                endpoint_id: 1,
                name: format!("app-{id}"),
                volume_percent: 10,
                muted: false,
                ..Default::default()
            });
        }
        assert_eq!(
            visible_rows(&snapshot, AudioTab::Applications, 0).len(),
            AUDIO_POPUP_ROWS
        );
        let scrolled = visible_rows(&snapshot, AudioTab::Applications, AUDIO_ROW_HEIGHT);
        assert_eq!(scrolled[0].id, "stream:2");
    }

    fn wheel_percent(request: Option<ControlRequest>) -> Option<u8> {
        match request? {
            ControlRequest::SystemAction {
                action: SystemAction::SetVolume(AudioVolumeAction { percent, .. }),
                ..
            } => Some(percent),
            other => panic!("wheel must send SetVolume, got {other:?}"),
        }
    }

    #[test]
    fn wheel_steps_default_sink_by_one_media_step_each_tick() {
        let snapshot = sink_fixture(ServiceAvailability::Available);
        assert_eq!(
            wheel_percent(wheel_volume_request(&snapshot, 100, true)),
            Some(55)
        );
        assert_eq!(
            wheel_percent(wheel_volume_request(&snapshot, 100, false)),
            Some(45)
        );
    }

    #[test]
    fn wheel_up_clamps_to_live_cap_and_sends_nothing_at_cap() {
        let mut snapshot = sink_fixture(ServiceAvailability::Available);
        snapshot.audio.endpoints[0].volume_percent = 98;
        assert_eq!(
            wheel_percent(wheel_volume_request(&snapshot, 100, true)),
            Some(100)
        );
        snapshot.audio.endpoints[0].volume_percent = 100;
        assert_eq!(wheel_volume_request(&snapshot, 100, true), None);
        // Raise-maximum on: the same tick may pass 100 but never the 150 cap.
        snapshot.audio.endpoints[0].volume_percent = 148;
        assert_eq!(
            wheel_percent(wheel_volume_request(&snapshot, 150, true)),
            Some(150)
        );
    }

    #[test]
    fn wheel_down_clamps_at_zero_and_above_cap_follows_the_cap() {
        let mut snapshot = sink_fixture(ServiceAvailability::Available);
        snapshot.audio.endpoints[0].volume_percent = 3;
        assert_eq!(
            wheel_percent(wheel_volume_request(&snapshot, 100, false)),
            Some(0)
        );
        snapshot.audio.endpoints[0].volume_percent = 0;
        assert_eq!(wheel_volume_request(&snapshot, 100, false), None);
        // Lowering the cap below the current level clamps the step down to the cap.
        snapshot.audio.endpoints[0].volume_percent = 140;
        assert_eq!(
            wheel_percent(wheel_volume_request(&snapshot, 100, false)),
            Some(100)
        );
    }

    #[test]
    fn wheel_sends_nothing_without_default_sink_or_audio() {
        let mut snapshot = sink_fixture(ServiceAvailability::Available);
        snapshot.audio.endpoints.clear();
        assert_eq!(wheel_volume_request(&snapshot, 100, true), None);
        let unavailable = sink_fixture(ServiceAvailability::Unavailable);
        assert_eq!(wheel_volume_request(&unavailable, 100, true), None);
    }

    #[test]
    fn pending_unknown_audio_allows_volume_and_mute_actions() {
        let snapshot = sink_fixture(ServiceAvailability::Unknown);
        assert!(system_action_for_row(&snapshot, "endpoint:sink:7", None, Some(true)).is_some());
    }

    #[test]
    fn endpoint_without_description_is_labelled_output_device() {
        let endpoint = AudioEndpointSnapshot {
            id: 7,
            kind: AudioEndpointKind::Sink,
            name: "alsa_output.pci-x".to_owned(),
            description: "   ".to_owned(),
            volume_percent: 50,
            muted: false,
            is_default: true,
        };
        assert_eq!(RowSource::from_endpoint(&endpoint).label, "Output device");
        let described = AudioEndpointSnapshot {
            description: "Built-in Audio Analog Stereo".to_owned(),
            ..endpoint
        };
        assert_eq!(
            RowSource::from_endpoint(&described).label,
            "Built-in Audio Analog Stereo"
        );
    }

    #[test]
    fn stream_label_prefers_app_name_then_app_id_then_binary_then_media_then_name() {
        let base = AudioStreamSnapshot {
            id: 9,
            endpoint_id: 1,
            name: "  stream name  ".to_owned(),
            volume_percent: 50,
            muted: false,
            ..Default::default()
        };
        let label = |stream: &AudioStreamSnapshot| RowSource::from_stream(stream).label;
        assert_eq!(label(&base), "stream name");
        let media = AudioStreamSnapshot {
            media_name: Some("Track".to_owned()),
            ..base.clone()
        };
        assert_eq!(label(&media), "Track");
        let binary = AudioStreamSnapshot {
            process_binary: Some("firefox".to_owned()),
            media_name: Some("Track".to_owned()),
            ..base.clone()
        };
        assert_eq!(label(&binary), "firefox");
        let app_id = AudioStreamSnapshot {
            app_id: Some("org.mozilla.firefox".to_owned()),
            process_binary: Some("firefox".to_owned()),
            ..base.clone()
        };
        assert_eq!(label(&app_id), "org.mozilla.firefox");
        let app_name = AudioStreamSnapshot {
            app_name: Some("Firefox".to_owned()),
            app_id: Some("org.mozilla.firefox".to_owned()),
            ..base.clone()
        };
        assert_eq!(label(&app_name), "Firefox");
    }

    #[test]
    fn stream_label_skips_blank_candidates_and_falls_back_to_unknown_application() {
        let blank = AudioStreamSnapshot {
            id: 3,
            endpoint_id: 1,
            name: " ".to_owned(),
            app_name: Some("   ".to_owned()),
            app_id: Some(String::new()),
            process_binary: None,
            media_name: Some("\t".to_owned()),
            ..Default::default()
        };
        let row = RowSource::from_stream(&blank);
        assert_eq!(row.label, "Unknown application");
        assert_eq!(row.id, "stream:3");
    }
}
