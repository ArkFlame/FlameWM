//! Flame Shell view models. No X11 widget/window owns product state here.

pub mod autohide;
pub mod clock;
pub mod dock;
pub mod menu_policy;
pub mod overview;
pub mod popup;
pub mod popup_session;
pub mod quickswitch;
pub mod selection;
pub mod session_confirm;
pub mod start_menu;
pub mod status;
pub mod workspaces;

mod calendar;
mod tasks;

use std::cmp::Ordering;

use flamewm_api::display::DisplaySnapshot;
use flamewm_api::system::{
    NetworkAccessPointSnapshot, NetworkKind, PlaybackState, ServiceAvailability, SystemSnapshot,
};
use flamewm_api::{OutputId, Rect, Size};
use flamewm_ui_core::IconRole;
use flamewm_ui_core::style::ShellMetrics;

pub use calendar::*;
pub use start_menu::{StartModel, StartSurfaceLayout, start_surface_layout};
pub use tasks::*;
pub use workspaces::workspace_labels;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkView {
    pub visible: bool,
    pub enabled: bool,
    pub icon: IconRole,
    pub label: String,
    pub strength_percent: u8,
    pub wifi_enabled: bool,
    pub networking_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioView {
    pub visible: bool,
    pub enabled: bool,
    pub icon: IconRole,
    pub label: String,
    pub volume_percent: u8,
    pub muted: bool,
    /// The default input (microphone) is muted; drives the tray badge. Never true without a backend.
    pub input_muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaView {
    pub visible: bool,
    pub enabled: bool,
    pub play_pause_icon: Option<IconRole>,
    pub identity: String,
    pub title: String,
    pub artist: String,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusViews {
    pub network: NetworkView,
    pub audio: AudioView,
    pub media: MediaView,
}

impl StatusViews {
    #[must_use]
    pub fn from_snapshot(system: &SystemSnapshot) -> Self {
        Self::from_snapshot_gated(system)
    }
}

/// Audio popup: 459x460 logical px (matches ui/shell/audio.html root).
pub const AUDIO_POPOVER_SIZE: Size = Size::new(459, 460);
/// Media popup: 276x112 logical px. The 32 px shared popup header sits above the 80 px body.
pub const MEDIA_POPOVER_SIZE: Size = Size::new(276, 112);
/// Network popup: 461x470 logical px (matches ui/shell/network.html root).
pub const NETWORK_POPOVER_SIZE: Size = Size::new(461, 470);
/// Bluetooth shares the Wi-Fi popup surface dimensions.
pub const BLUETOOTH_POPOVER_SIZE: Size = NETWORK_POPOVER_SIZE;
/// Battery popup: 300x230 logical px (matches the ui/shell/battery.html root): the 32 px shared
/// popup header above the 184 px card.
///
/// The runtime sizes the battery surface from the decoded document, so this
/// value is an oracle only; it still tracks the CSS declaration.
pub const BATTERY_POPOVER_SIZE: Size = Size::new(300, 230);
/// Weather popup: 244x300 logical px (matches `ui/shell/weather.html` root).
pub const WEATHER_POPOVER_SIZE: Size = Size::new(244, 300);
/// AI usage card: two provider rows with a percent bar, reset text and last-updated line.
pub const USAGE_POPOVER_SIZE: Size = Size::new(300, 280);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPopoverModel {
    pub size: Size,
    pub volume_percent: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPopoverModel {
    pub size: Size,
    pub details: String,
    pub play_pause_icon: Option<IconRole>,
    pub can_play_pause: bool,
    pub can_previous: bool,
    pub can_next: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkAccessPointRow {
    pub path: String,
    pub label: String,
    pub strength_percent: u8,
    pub secured: bool,
    pub known: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPopoverModel {
    pub size: Size,
    pub details: String,
    pub wifi_enabled: bool,
    pub can_disconnect: bool,
    pub can_scan: bool,
    pub access_points: Vec<NetworkAccessPointRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPopovers {
    pub audio: Option<AudioPopoverModel>,
    pub media: Option<MediaPopoverModel>,
    pub network: Option<NetworkPopoverModel>,
}

impl AudioPopoverModel {
    /// The audio popup alone. Opening only this popup used to allocate the media
    /// details string and the network access-point rows as well.
    #[must_use]
    pub fn from_snapshot(system: &SystemSnapshot) -> Option<Self> {
        (system.audio.availability != ServiceAvailability::Unavailable).then(|| Self {
            size: AUDIO_POPOVER_SIZE,
            volume_percent: system.audio.volume_percent.min(100),
            muted: system.audio.muted,
        })
    }
}

impl MediaPopoverModel {
    /// The media popup alone, without the audio or network models.
    #[must_use]
    pub fn from_snapshot(system: &SystemSnapshot) -> Option<Self> {
        if system.media.availability == ServiceAvailability::Unavailable {
            return None;
        }
        let details = [
            system.media.identity.as_str(),
            system.media.title.as_str(),
            system.media.artist.as_str(),
        ]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" - ");
        Some(Self {
            size: MEDIA_POPOVER_SIZE,
            details: if details.is_empty() {
                "No media player".to_owned()
            } else {
                details
            },
            // Shows the action the control performs: Playing -> Pause glyph, Paused -> Play glyph.
            play_pause_icon: match system.media.playback {
                PlaybackState::Playing => Some(IconRole::MediaPause),
                PlaybackState::Paused => Some(IconRole::MediaPlay),
                PlaybackState::Stopped | PlaybackState::Unavailable => None,
            },
            can_play_pause: system.media.can_play || system.media.can_pause,
            can_previous: system.media.can_previous,
            can_next: system.media.can_next,
        })
    }
}

impl NetworkPopoverModel {
    /// The network popup alone, without the audio or media models.
    #[must_use]
    pub fn from_snapshot(system: &SystemSnapshot) -> Option<Self> {
        if system.network.availability == ServiceAvailability::Unavailable {
            return None;
        }
        let enabled = system.network.availability == ServiceAvailability::Available;
        Some(Self {
            size: NETWORK_POPOVER_SIZE,
            details: if system.network.label.is_empty() {
                "Network unavailable".to_owned()
            } else {
                system.network.label.clone()
            },
            wifi_enabled: system.network.wifi_enabled,
            can_disconnect: enabled && system.network.kind != NetworkKind::Disconnected,
            can_scan: enabled,
            access_points: system
                .network
                .access_points
                .iter()
                .map(network_access_point_row)
                .collect(),
        })
    }
}

impl StatusPopovers {
    #[must_use]
    pub fn from_snapshot(system: &SystemSnapshot) -> Self {
        Self {
            audio: AudioPopoverModel::from_snapshot(system),
            media: MediaPopoverModel::from_snapshot(system),
            network: NetworkPopoverModel::from_snapshot(system),
        }
    }
}

fn network_access_point_row(access_point: &NetworkAccessPointSnapshot) -> NetworkAccessPointRow {
    NetworkAccessPointRow {
        path: access_point.path.clone(),
        label: if access_point.ssid.is_empty() {
            "Hidden network".to_owned()
        } else {
            access_point.ssid.clone()
        },
        strength_percent: access_point.strength_percent.min(100),
        secured: access_point.secured,
        known: access_point.known,
    }
}

/// Strength tiers for a connected wireless link, named for the themed
/// symbolic signal icons they resolve to: `Wifi0` is
/// `network-wireless-signal-none`, `Wifi25` is `-signal-weak`, `Wifi50`
/// is `-signal-fair`, `Wifi75` is `-signal-good` and `Wifi100` is
/// `-signal-excellent` in Adwaita (`-symbolic` suffix) and Breeze
/// (percent-named `network-wireless-signal-{0,25,50,75,100}` aliases).
/// Zero alone is the none tier: a connected link at any positive
/// strength still shows the weak bar instead of reading as no signal.
///
/// Boundary audit (inclusive ranges, contiguous, monotonic):
/// `0` = `Wifi0` (none), `1..=35` = `Wifi25` (weak),
/// `36..=60` = `Wifi50` (fair), `61..=85` = `Wifi75` (good),
/// `86..=100` = `Wifi100` (excellent). No gaps or overlaps at
/// `35/36`, `60/61` or `85/86`; higher strength never maps to a
/// lower tier. Strength is clamped to `100` here (and by callers
/// building snapshots), so values above `100` cannot escape the
/// excellent tier.
#[must_use]
fn wifi_icon(strength: u8) -> IconRole {
    match strength.min(100) {
        0 => IconRole::Wifi0,
        1..=35 => IconRole::Wifi25,
        36..=60 => IconRole::Wifi50,
        61..=85 => IconRole::Wifi75,
        _ => IconRole::Wifi100,
    }
}

pub const STATUS_SLOT_WIDTH: i32 = 30;
pub const STATUS_SLOT_COUNT: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusSlot {
    Audio = 0,
    Media = 1,
    Network = 2,
}

#[must_use]
pub fn status_slot_rects(panel_cross: i32) -> [Rect; STATUS_SLOT_COUNT as usize] {
    [StatusSlot::Audio, StatusSlot::Media, StatusSlot::Network].map(|slot| {
        Rect::new(
            slot as i32 * STATUS_SLOT_WIDTH,
            0,
            STATUS_SLOT_WIDTH,
            panel_cross.max(0),
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockFormat {
    pub time: &'static str,
    pub date: &'static str,
}

impl Default for ClockFormat {
    fn default() -> Self {
        Self {
            time: "%H:%M",
            date: "%d/%m/%y",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockTimerPlan {
    pub interval_ms: u64,
    pub initial_delay_ms: u64,
}

#[must_use]
pub fn clock_timer_plan(format: &str, now_epoch_ms: u64) -> ClockTimerPlan {
    // One typed owner for deadline math: `clock` returns the full interval on an
    // exact boundary, so a tick never re-arms a zero delay and busy-loops at a
    // minute/second edge. The old inline `interval - remainder` diverged here.
    let has_seconds = clock::clock_shows_seconds(format);
    let interval_ms = if has_seconds { 1_000 } else { 60_000 };
    ClockTimerPlan {
        interval_ms,
        initial_delay_ms: clock::wall_clock_delay_ms(now_epoch_ms, has_seconds),
    }
}

/// Clock calendar popup: 580x476 logical px (Plasma reference layout).
#[must_use]
pub fn calendar_popover_size() -> Size {
    Size::new(580, 476)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelSlot {
    Start = 0,
    Tasks = 1,
    Spacer = 2,
    Workspaces = 3,
    Status = 4,
    Tray = 5,
    Clock = 6,
}
pub const PANEL_SLOT_COUNT: usize = 7;

#[must_use]
pub fn default_panel_slot_footprints(
    metrics: ShellMetrics,
) -> ([i32; PANEL_SLOT_COUNT], [i32; PANEL_SLOT_COUNT]) {
    let preferred = [
        i32::from(metrics.start_button_width),
        0,
        12,
        i32::from(metrics.workspace_button_width) * 2,
        i32::from(metrics.tray_button_width) * STATUS_SLOT_COUNT,
        i32::from(metrics.tray_button_width),
        i32::from(metrics.clock_min_width),
    ];
    let minimum = [
        i32::from(metrics.start_button_width),
        i32::from(metrics.task_button_width),
        0,
        i32::from(metrics.workspace_button_width),
        i32::from(metrics.tray_button_width),
        i32::from(metrics.tray_button_width),
        i32::from(metrics.clock_min_width),
    ];
    (preferred, minimum)
}

/// Removes `excess` units from `sizes`, never below `floors`, in closed form. Equivalent to
/// taking one unit per slot per round in index order: whole rounds first, then the remainder
/// to the lowest indices that still have capacity. Returns the excess that could not be removed.
fn shed_round_robin(
    sizes: &mut [i32; PANEL_SLOT_COUNT],
    floors: [i64; PANEL_SLOT_COUNT],
    excess: i64,
) -> i64 {
    let caps = std::array::from_fn::<i64, PANEL_SLOT_COUNT, _>(|index| {
        (i64::from(sizes[index]) - floors[index]).max(0)
    });
    let amount = excess.min(caps.iter().sum());
    if amount <= 0 {
        return excess;
    }
    // Largest whole-round count whose removal stays within `amount`. The binary search is
    // bounded by log2(max cap), not by the excess.
    let removed_in_rounds = |rounds: i64| -> i64 { caps.iter().map(|&cap| cap.min(rounds)).sum() };
    let (mut low, mut high) = (0_i64, caps.iter().copied().max().unwrap_or(0));
    while low < high {
        let mid = low + (high - low + 1) / 2;
        if removed_in_rounds(mid) <= amount {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let mut remainder = amount - removed_in_rounds(low);
    for (size, &cap) in sizes.iter_mut().zip(caps.iter()) {
        let mut take = cap.min(low);
        if remainder > 0 && cap > low {
            take += 1;
            remainder -= 1;
        }
        *size -= i32::try_from(take).unwrap_or(0);
    }
    excess - amount
}

/// Source-equivalent adaptive panel solver. It preserves disjoint slots even when
/// preferred/minimum footprints exceed a narrow portrait output. Extra space is
/// distributed only to Tasks and Spacer, matching the current native shell.
#[must_use]
pub fn solve_panel_slot_sizes(
    axis: i32,
    preferred: [i32; PANEL_SLOT_COUNT],
    minimum: [i32; PANEL_SLOT_COUNT],
) -> [i32; PANEL_SLOT_COUNT] {
    // Sums run in i64: preferred footprints may each be near i32::MAX, so an i32 sum can overflow.
    // Every slot only moves toward [0, axis] and the total stays within axis, so the i32 slots
    // cannot leave their range; the result is narrowed by construction, not by wrapping.
    let axis = i64::from(axis.max(0));
    let mut sizes = preferred.map(|value| value.max(0));
    let total = |sizes: &[i32; PANEL_SLOT_COUNT]| -> i64 {
        sizes.iter().map(|&size| i64::from(size)).sum()
    };
    match total(&sizes).cmp(&axis) {
        Ordering::Greater => {
            // Shrink toward the minimums first, then toward zero for whatever could not fit.
            let excess = total(&sizes) - axis;
            let floors = minimum.map(|value| i64::from(value.max(0)));
            let rest = shed_round_robin(&mut sizes, floors, excess);
            shed_round_robin(&mut sizes, [0; PANEL_SLOT_COUNT], rest);
        }
        Ordering::Less => {
            // Same split as handing out one unit at a time, alternating Tasks then Spacer, in O(1).
            let extra = axis - total(&sizes);
            let tasks = PanelSlot::Tasks as usize;
            let spacer = PanelSlot::Spacer as usize;
            let spacer_share = extra / 2;
            let grown = i64::from(sizes[tasks]) + (extra - spacer_share);
            sizes[tasks] = i32::try_from(grown).unwrap_or(i32::MAX);
            let spacer_grown = i64::from(sizes[spacer]) + spacer_share;
            sizes[spacer] = i32::try_from(spacer_grown).unwrap_or(i32::MAX);
        }
        Ordering::Equal => {}
    }
    debug_assert!(total(&sizes) <= axis || axis == 0);
    sizes
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimaryPresentationRouter {
    primary: Option<OutputId>,
}
impl PrimaryPresentationRouter {
    #[must_use]
    pub fn from_displays(displays: &DisplaySnapshot) -> Self {
        let primary = displays
            .outputs
            .iter()
            .find(|o| o.connected && o.primary)
            .or_else(|| displays.outputs.iter().find(|o| o.connected))
            .map(|o| o.id.clone());
        Self { primary }
    }
    #[must_use]
    pub fn primary(&self) -> Option<&OutputId> {
        self.primary.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_services_collapse_their_status_buttons() {
        let mut system = SystemSnapshot::default();
        system.network.availability = ServiceAvailability::Unavailable;
        system.audio.availability = ServiceAvailability::Unavailable;
        system.media.availability = ServiceAvailability::Unavailable;
        let views = StatusViews::from_snapshot(&system);
        assert!(!views.network.visible && !views.media.visible);
        // The volume tray slot never collapses: a failed backend shows its muted state.
        assert!(views.audio.visible);
    }

    #[test]
    fn absent_backend_audio_view_never_reports_muted() {
        let mut system = SystemSnapshot::default();
        system.audio.availability = ServiceAvailability::Unavailable;
        system.audio.muted = true;
        system.audio.volume_percent = 0;
        let audio = StatusViews::from_snapshot(&system).audio;
        // Regression: a dead audio backend (helper crash, PulseAudio not ready) must keep the
        // tray icon on screen in its unavailable state instead of hiding it.
        assert!(audio.visible);
        assert!(!audio.enabled);
        assert!(!audio.muted);
        assert!(!audio.input_muted);
        assert_eq!(audio.icon, IconRole::AudioMuted);
        assert_eq!(audio.label, "");
    }

    #[test]
    fn audio_icon_follows_volume_thresholds() {
        let mut system = SystemSnapshot::default();
        system.audio.availability = ServiceAvailability::Available;
        for (percent, muted, expected) in [
            (0, false, IconRole::AudioLow),
            (32, false, IconRole::AudioLow),
            (33, false, IconRole::AudioMedium),
            (66, false, IconRole::AudioMedium),
            (67, false, IconRole::AudioHigh),
            (100, false, IconRole::AudioHigh),
            (0, true, IconRole::AudioMuted),
            (100, true, IconRole::AudioMuted),
        ] {
            system.audio.volume_percent = percent;
            system.audio.muted = muted;
            let audio = StatusViews::from_snapshot_gated(&system).audio;
            assert_eq!(audio.icon, expected, "{percent}% muted={muted}");
        }
    }

    #[test]
    fn input_mute_follows_the_default_source_only() {
        use flamewm_api::system::{AudioEndpointKind, AudioEndpointSnapshot};
        let endpoint = |id, kind, muted, is_default| AudioEndpointSnapshot {
            id,
            kind,
            name: format!("node{id}"),
            description: String::new(),
            volume_percent: 50,
            muted,
            is_default,
        };
        let mut system = SystemSnapshot::default();
        system.audio.availability = ServiceAvailability::Available;
        // A muted non-default source and an unmuted default sink do not count.
        system.audio.endpoints = vec![
            endpoint(1, AudioEndpointKind::Source, true, false),
            endpoint(2, AudioEndpointKind::Sink, false, true),
        ];
        assert!(!StatusViews::from_snapshot_gated(&system).audio.input_muted);
        system.audio.endpoints[0].is_default = true;
        assert!(StatusViews::from_snapshot_gated(&system).audio.input_muted);
        system.audio.availability = ServiceAvailability::Unavailable;
        assert!(!StatusViews::from_snapshot_gated(&system).audio.input_muted);
    }

    #[test]
    fn panel_solver_keeps_slots_disjoint_on_narrow_axis() {
        let preferred = [43, 300, 12, 80, 90, 30, 70];
        let minimum = [43, 42, 0, 22, 30, 30, 70];
        let sizes = solve_panel_slot_sizes(220, preferred, minimum);
        assert_eq!(sizes.iter().sum::<i32>(), 220);
        assert!(sizes.iter().all(|size| *size >= 0));
    }

    #[test]
    fn panel_solver_sums_past_i32_without_overflow() {
        // The preferred sum is 2^31 + 1, which overflows i32 but not the i64 accumulator.
        let preferred = [1 << 30, 1 << 30, 1, 0, 0, 0, 0];
        let minimum = [0; PANEL_SLOT_COUNT];
        let sizes = solve_panel_slot_sizes(i32::MAX, preferred, minimum);
        let total: i64 = sizes.iter().map(|&size| i64::from(size)).sum();
        assert_eq!(total, i64::from(i32::MAX));
        assert!(sizes.iter().all(|size| *size >= 0));
    }

    #[test]
    fn panel_solver_shrink_matches_round_robin_order() {
        // 70 preferred over 40: excess 30 = 4 whole rounds of 7, then 2 more to slots 0 and 1.
        let sizes = solve_panel_slot_sizes(40, [10; PANEL_SLOT_COUNT], [0; PANEL_SLOT_COUNT]);
        assert_eq!(sizes, [5, 5, 6, 6, 6, 6, 6]);
        // Slot 0 can shed only 2 above its minimum 3; slot 1 sheds the other 13 of excess 15.
        let sizes = solve_panel_slot_sizes(10, [5, 20, 0, 0, 0, 0, 0], [3, 0, 0, 0, 0, 0, 0]);
        assert_eq!(sizes, [3, 7, 0, 0, 0, 0, 0]);
        // Minimums exceed everything, so phase two shrinks to zero: excess 5 over caps [4, 4].
        let sizes = solve_panel_slot_sizes(3, [4, 4, 0, 0, 0, 0, 0], [10, 10, 0, 0, 0, 0, 0]);
        assert_eq!(sizes, [1, 2, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn default_panel_footprints_match_current_native_fallbacks() {
        let (preferred, minimum) = default_panel_slot_footprints(ShellMetrics::default());
        assert_eq!(preferred, [43, 0, 12, 44, 90, 30, 70]);
        assert_eq!(minimum, [43, 42, 0, 22, 30, 30, 70]);
    }

    #[test]
    fn primary_presentation_uses_display_primary_not_sorted_output_name() {
        use flamewm_api::display::{DisplaySnapshot, OutputSnapshot};
        use flamewm_api::{ModeId, Rect};
        let output = |name: &str, primary: bool| OutputSnapshot {
            id: OutputId::new(name),
            connector: name.to_owned(),
            edid_identity: String::new(),
            connected: true,
            primary,
            geometry: Rect::new(0, 0, 100, 100),
            current_mode: ModeId(1),
            modes: Vec::new(),
            shell_scale_percent: 100,

            rotation: flamewm_api::display::Rotation::Normal,
        };
        let displays = DisplaySnapshot {
            generation: 1,
            outputs: vec![output("AAA", false), output("ZZZ", true)],
            pending: None,
        };
        assert_eq!(
            PrimaryPresentationRouter::from_displays(&displays)
                .primary()
                .map(OutputId::as_str),
            Some("ZZZ")
        );
    }

    #[test]
    fn bottom_start_surface_anchors_to_real_button() {
        let layout = start_surface_layout(
            OutputId::new("eDP-1"),
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 1036, 1920, 44),
            flamewm_api::PanelEdge::Bottom,
            ShellMetrics::default(),
        );
        assert_eq!(layout.anchor, Rect::new(0, 1036, 43, 44));
        assert!(layout.popover.bottom() <= layout.anchor.y);
    }

    #[test]
    fn start_popover_clamps_to_its_own_output_above_its_taskbar() {
        let metrics = ShellMetrics::default();
        // Second output: taller and offset; its floating taskbar sits 16px above its bottom edge.
        let second = start_surface_layout(
            OutputId::new("DP-2"),
            Rect::new(1920, 0, 2560, 1440),
            Rect::new(1920, 1380, 2560, 44),
            flamewm_api::PanelEdge::Bottom,
            metrics,
        );
        assert_eq!(second.anchor, Rect::new(1920, 1380, 43, 44));
        assert!(second.popover.bottom() <= 1380);
        assert!(second.popover.x >= 1920 && second.popover.right() <= 4480);
        // First output with a bottom bar: popover stays above that output's bar, not the other.
        let first = start_surface_layout(
            OutputId::new("eDP-1"),
            Rect::new(0, 0, 1920, 1080),
            Rect::new(0, 1036, 1920, 44),
            flamewm_api::PanelEdge::Bottom,
            metrics,
        );
        assert!(first.popover.bottom() <= 1036);
    }

    #[test]
    fn workspace_buttons_ignore_names_and_remain_numeric() {
        assert_eq!(workspace_labels(3), vec!["1", "2", "3"]);
    }

    #[test]
    fn native_clock_date_format_is_day_month_short_year() {
        assert_eq!(ClockFormat::default().date, "%d/%m/%y");
    }

    #[test]
    fn status_slots_keep_native_audio_media_network_order() {
        assert_eq!(
            status_slot_rects(44),
            [
                Rect::new(0, 0, 30, 44),
                Rect::new(30, 0, 30, 44),
                Rect::new(60, 0, 30, 44)
            ]
        );
    }

    #[test]
    fn status_popovers_match_current_native_geometry() {
        let mut system = SystemSnapshot::default();
        system.audio.availability = ServiceAvailability::Available;
        system.media.availability = ServiceAvailability::Available;
        system.media.playback = PlaybackState::Paused;
        system.network.availability = ServiceAvailability::Available;
        let popovers = StatusPopovers::from_snapshot(&system);
        assert_eq!(
            popovers.network.expect("network").size,
            NETWORK_POPOVER_SIZE
        );
    }

    #[test]
    fn playing_media_shows_pause_action_glyph() {
        let mut system = SystemSnapshot::default();
        system.media.availability = ServiceAvailability::Available;
        system.media.playback = PlaybackState::Playing;
        assert_eq!(
            StatusViews::from_snapshot(&system).media.play_pause_icon,
            Some(IconRole::MediaPause)
        );
    }

    #[test]
    fn paused_media_shows_play_action_glyph() {
        let mut system = SystemSnapshot::default();
        system.media.availability = ServiceAvailability::Available;
        system.media.playback = PlaybackState::Paused;
        assert_eq!(
            StatusViews::from_snapshot(&system).media.play_pause_icon,
            Some(IconRole::MediaPlay)
        );
    }

    #[test]
    fn clock_timer_aligns_minute_format_to_next_boundary() {
        assert_eq!(
            clock_timer_plan("%H:%M", 61_234),
            ClockTimerPlan {
                interval_ms: 60_000,
                initial_delay_ms: 58_766
            }
        );
    }

    #[test]
    fn clock_timer_uses_one_second_for_second_formats() {
        assert_eq!(clock_timer_plan("%H:%M:%S", 1_250).interval_ms, 1_000);
    }

    #[test]
    fn clock_timer_never_arms_zero_delay_on_a_boundary() {
        // At an exact boundary the old `interval - remainder` returned 0, which
        // re-armed the timer immediately and burned wakeups until the next tick.
        for now in [0, 60_000, 120_000, 3_600_000] {
            let plan = clock_timer_plan("%H:%M", now);
            assert_eq!(plan.interval_ms, 60_000);
            assert_eq!(plan.initial_delay_ms, 60_000, "minute edge at {now}");
        }
        for now in [0, 1_000, 60_000] {
            let plan = clock_timer_plan("%H:%M:%S", now);
            assert_eq!(plan.interval_ms, 1_000);
            assert_eq!(plan.initial_delay_ms, 1_000, "second edge at {now}");
        }
    }

    #[test]
    fn clock_timer_matches_the_typed_facade_at_minute_edges() {
        for now in [0, 1, 59_999, 60_000, 60_001, 61_234, 119_999, 120_000] {
            let plan = clock_timer_plan("%H:%M", now);
            assert_eq!(plan.interval_ms, 60_000);
            assert_eq!(
                plan.initial_delay_ms,
                clock::wall_clock_delay_ms(now, false)
            );
            assert!(plan.initial_delay_ms > 0 && plan.initial_delay_ms <= 60_000);
        }
    }

    #[test]
    fn clock_timer_realigns_across_dst_and_minute_edges() {
        // Epoch millis are timezone-independent: current DST offset changes are
        // whole minutes (1 h, 30 min), so the next epoch-minute boundary is the
        // next local-minute boundary. The display reads `Local::now()` on the
        // tick, so the "%H:%M" text stays pixel-identical across the jump.
        let base = 14_400_000u64; // 04:00:00, an exact minute boundary.
        let now = base + 234;
        let steady = clock_timer_plan("%H:%M", now);
        // +1 h spring forward, -1 h autumn back, and a +30 min half-hour zone.
        let spring = clock_timer_plan("%H:%M", now + 3_600_000);
        let autumn = clock_timer_plan("%H:%M", now - 3_600_000);
        let half_hour = clock_timer_plan("%H:%M", now + 1_800_000);
        assert_eq!(steady.initial_delay_ms, 59_766);
        assert_eq!(spring.initial_delay_ms, steady.initial_delay_ms);
        assert_eq!(autumn.initial_delay_ms, steady.initial_delay_ms);
        assert_eq!(half_hour.initial_delay_ms, steady.initial_delay_ms);
        // A jump that lands exactly on a boundary still never arms zero.
        assert_eq!(
            clock_timer_plan("%H:%M", base + 3_600_000).initial_delay_ms,
            60_000
        );
        // Seconds mode follows the same rule at its finer cadence.
        assert_eq!(
            clock_timer_plan("%H:%M:%S", now + 3_600_000).initial_delay_ms,
            766
        );
    }

    #[test]
    fn audio_and_network_popovers_match_html_roots() {
        assert_eq!(AUDIO_POPOVER_SIZE, Size::new(459, 460));
        assert_eq!(NETWORK_POPOVER_SIZE, Size::new(461, 470));
        assert_eq!(BLUETOOTH_POPOVER_SIZE, NETWORK_POPOVER_SIZE);
    }

    #[test]
    fn battery_popover_matches_html_root() {
        // Matches ui/shell/battery.html:10 (width:300px height:230px).
        assert_eq!(BATTERY_POPOVER_SIZE, Size::new(300, 230));
    }

    #[test]
    fn calendar_popover_is_580_by_476() {
        assert_eq!(calendar_popover_size(), Size::new(580, 476));
    }
}

#[cfg(test)]
mod bench_panel;
