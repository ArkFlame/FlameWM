//! J08 shell convergence: audio/network UX view helpers. Core snapshot
//! types (`StatusViews`, `StatusPopovers`, sizes) stay in the crate root;
//! this module only adds tab/settings/query/scroll helpers.

pub use flamewm_ui_core::range::RangeSpec;
pub use flamewm_ui_core::scroll::ScrollStore;
pub use flamewm_ui_core::virtual_list::VirtualListModel;

use flamewm_api::system::{
    AudioEndpointKind, NetworkKind, PlaybackState, ServiceAvailability, SystemSnapshot,
};
use flamewm_ui_core::IconRole;

use crate::{AudioView, MediaView, NetworkView, StatusViews};

impl StatusViews {
    /// Visibility-gated [`StatusViews::from_snapshot`]: identical formulas,
    /// but label/metadata strings are cloned only while their view is
    /// visible (the shell's per-widget builders already follow this rule;
    /// `from_snapshot` in the crate root still clones hidden text).
    /// Prefer this constructor on per-tick paths.
    #[must_use]
    pub fn from_snapshot_gated(system: &SystemSnapshot) -> Self {
        let network_visible = system.network.availability != ServiceAvailability::Unavailable;
        // A missing backend has no mute state: its fallback snapshot must not read as muted.
        // The tray slot itself is always shown; only its state follows the backend.
        let audio_backend = system.audio.availability != ServiceAvailability::Unavailable;
        let audio_muted = audio_backend && system.audio.muted;
        let input_muted = audio_backend
            && system
                .audio
                .default_endpoint(AudioEndpointKind::Source)
                .is_some_and(|endpoint| endpoint.muted);
        let media_visible = system.media.availability != ServiceAvailability::Unavailable;
        let text = |visible: bool, value: &String| {
            if visible {
                value.clone()
            } else {
                String::new()
            }
        };
        Self {
            network: NetworkView {
                visible: network_visible,
                enabled: system.network.availability == ServiceAvailability::Available,
                // Radio off (NM `WirelessEnabled=false`, airplane mode, or a
                // hardware/rfkill block) wins over strength tiers and the
                // offline glyph: a stale `Wireless` kind must not read as
                // connected. Wired stays wired when only Wi-Fi is off.
                icon: if system.network.kind != NetworkKind::Wired
                    && (!system.network.wifi_enabled || !system.network.wifi_hardware_enabled)
                {
                    IconRole::WifiDisabled
                } else {
                    match system.network.kind {
                        NetworkKind::Wired => IconRole::NetworkWired,
                        NetworkKind::Wireless => super::wifi_icon(system.network.strength_percent),
                        // Connecting: the radio is on and a link is being
                        // acquired, so show the empty signal tier
                        // (`network-wireless-signal-none`) instead of the
                        // offline glyph (`network-wireless-disconnected`),
                        // which reads as settled with no connection.
                        NetworkKind::Connecting => IconRole::Wifi0,
                        NetworkKind::Disconnected | NetworkKind::Unavailable => {
                            IconRole::NetworkOffline
                        }
                    }
                },
                label: text(network_visible, &system.network.label),
                strength_percent: system.network.strength_percent.min(100),
                wifi_enabled: system.network.wifi_enabled,
                networking_enabled: system.network.networking_enabled,
            },
            audio: AudioView {
                // Always shown: a failed or restarting audio backend must not make
                // the volume icon vanish. It shows the muted glyph until the backend reports.
                visible: true,
                enabled: system.audio.availability == ServiceAvailability::Available,
                icon: if !audio_backend || audio_muted {
                    IconRole::AudioMuted
                } else {
                    match system.audio.volume_percent {
                        0..=32 => IconRole::AudioLow,
                        33..=66 => IconRole::AudioMedium,
                        _ => IconRole::AudioHigh,
                    }
                },
                label: text(audio_backend, &system.audio.sink_name),
                volume_percent: system.audio.volume_percent.min(100),
                muted: audio_muted,
                input_muted,
            },
            media: MediaView {
                visible: media_visible,
                enabled: system.media.availability == ServiceAvailability::Available
                    && system.media.playback != PlaybackState::Unavailable,
                // Shows the action the control performs: Playing -> Pause glyph, Paused -> Play glyph.
                play_pause_icon: match system.media.playback {
                    PlaybackState::Playing => Some(IconRole::MediaPause),
                    PlaybackState::Paused => Some(IconRole::MediaPlay),
                    PlaybackState::Stopped | PlaybackState::Unavailable => None,
                },
                identity: text(media_visible, &system.media.identity),
                title: text(media_visible, &system.media.title),
                artist: text(media_visible, &system.media.artist),
                can_play: system.media.can_play,
                can_pause: system.media.can_pause,
                can_next: system.media.can_next,
                can_previous: system.media.can_previous,
            },
        }
    }
}

/// Audio Devices/Applications tab selection. Pure view state owned by shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioTab {
    #[default]
    Devices,
    Applications,
}

/// Persisted audio UX settings. `raise_maximum` caps the slider at 100/150
/// and persists via the shared `flamewm_platform::system::AUDIO_RAISE_MAXIMUM_KEY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioSettings {
    pub raise_maximum: bool,
}

impl AudioSettings {
    pub const SETTINGS_KEY: &str = flamewm_platform::system::AUDIO_RAISE_MAXIMUM_KEY;

    #[must_use]
    pub fn max_percent(self) -> u8 {
        flamewm_platform::system::volume_cap_percent(self.raise_maximum)
    }

    /// Slider spec for a row volume under the current cap.
    #[must_use]
    pub fn slider_spec(self, volume_percent: u8) -> RangeSpec {
        RangeSpec::new(
            0.0,
            f32::from(self.max_percent()),
            1.0,
            f32::from(volume_percent),
        )
    }

    /// Clamp a requested percent to the current cap.
    #[must_use]
    pub fn clamp_percent(self, percent: u8) -> u8 {
        percent.min(self.max_percent())
    }
}

/// Scroll/virtualization window over a full row list. Backed by
/// `VirtualListModel`; no model truncation.
#[must_use]
pub fn visible_window(
    total_rows: usize,
    row_height: u32,
    viewport_height: u32,
    scroll_offset: u32,
) -> (usize, usize) {
    VirtualListModel {
        row_count: total_rows,
        row_height,
        viewport_height,
        scroll_offset,
    }
    .visible_range()
}

/// Network filter over the full AP snapshot plus Connected/Available
/// grouping. The filter matches SSID/label case-insensitively; grouping
/// never drops rows, it only partitions them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkQuery {
    pub filter: String,
}

impl NetworkQuery {
    /// Trimmed, lowercased filter. Compute once per list pass and feed
    /// [`NetworkQuery::matches_needle`] per row.
    #[must_use]
    pub fn needle(&self) -> String {
        fold_lowercase(self.filter.trim())
    }

    #[must_use]
    pub fn matches(&self, label: &str) -> bool {
        // ASCII filters match case-insensitively in `matches_needle`, so
        // the trimmed filter can be used directly without allocating a
        // folded needle per call. Non-ASCII keeps the folded form.
        let trimmed = self.filter.trim();
        if trimmed.is_ascii() && label.is_ascii() {
            Self::matches_needle(trimmed, label)
        } else {
            Self::matches_needle(&self.needle(), label)
        }
    }

    #[must_use]
    pub fn matches_needle(needle: &str, label: &str) -> bool {
        if needle.is_empty() {
            return true;
        }
        // ASCII fast path: case-insensitive byte compare, no allocation.
        // Non-ASCII uses the context-free per-character fold on both sides.
        if needle.is_ascii() && label.is_ascii() {
            if needle.len() > label.len() {
                return false;
            }
            return label
                .as_bytes()
                .windows(needle.len())
                .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()));
        }
        fold_lowercase(label).contains(&fold_lowercase(needle))
    }
}

/// Context-free per-character lowercase fold. Whole-string
/// `str::to_lowercase()` maps word-final `Σ` to `ς`, so a needle at string
/// end folds to `…ς` while a medial `Σ` in a label folds to `…σ`. Folding
/// each `char` independently maps `Σ` to `σ` everywhere and `ς` to `σ`, so
/// both sides share one canonical form; other mappings are unchanged.
fn fold_lowercase(value: &str) -> String {
    let mut folded = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch == 'ς' {
            folded.push('σ');
        } else {
            folded.extend(ch.to_lowercase());
        }
    }
    folded
}

#[cfg(test)]
mod network_query_tests {
    use super::NetworkQuery;

    #[test]
    fn filter_is_trimmed_lowercased_and_matches_case_insensitively() {
        let query = NetworkQuery {
            filter: "  HomE ".to_string(),
        };
        assert_eq!(query.needle(), "home");
        assert!(query.matches("Home-5G"));
        assert!(NetworkQuery::matches_needle(&query.needle(), "home"));
        assert!(!NetworkQuery::matches_needle(&query.needle(), "Office"));
        assert!(NetworkQuery::matches_needle("", "anything"));
    }
}
