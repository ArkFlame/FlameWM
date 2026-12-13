pub mod audio;
pub mod battery;
pub mod bluetooth;
pub mod media;
pub mod network;

use flamewm_api::system::{NetworkKind, ServiceAvailability, SystemSnapshot};
use flamewm_shell_core::{AudioView, NetworkView, StatusPopovers, StatusViews};
use flamewm_ui_core::IconRole;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusView {
    pub views: StatusViews,
    pub popovers: StatusPopovers,
}

#[must_use]
pub fn project(snapshot: &SystemSnapshot) -> StatusView {
    StatusView {
        views: views(snapshot),
        popovers: StatusPopovers {
            audio: audio::popover(snapshot),
            media: media::popover(snapshot),
            network: network::popover(snapshot),
        },
    }
}

/// Status icons and visibility only, without the popup models. The taskbar tray
/// projection reads nothing but `views`, so a system snapshot change no longer
/// allocates the network access-point rows and joined media detail string for
/// popovers that may not even be open.
#[must_use]
pub fn views(snapshot: &SystemSnapshot) -> StatusViews {
    StatusViews {
        audio: audio_view(snapshot),
        media: media::project(snapshot),
        network: network_view(snapshot),
    }
}

/// Builds the audio view directly, mirroring `StatusViews::from_snapshot` plus
/// `audio::apply`: the label is cloned only while visible, since no consumer
/// reads it from a hidden view (tray reads icon/muted, popover reads the
/// snapshot), matching the media-hidden rule in `media::project`.
fn audio_view(snapshot: &SystemSnapshot) -> AudioView {
    let audio = &snapshot.audio;
    let muted = audio.availability != ServiceAvailability::Unavailable && audio.muted;
    AudioView {
        visible: audio.availability != ServiceAvailability::Unavailable,
        enabled: audio.availability == ServiceAvailability::Available,
        icon: if muted {
            IconRole::AudioMuted
        } else {
            match audio.volume_percent {
                0..=32 => IconRole::AudioLow,
                33..=66 => IconRole::AudioMedium,
                _ => IconRole::AudioHigh,
            }
        },
        label: if audio.availability != ServiceAvailability::Unavailable {
            audio.sink_name.clone()
        } else {
            String::new()
        },
        volume_percent: audio.volume_percent.min(100),
        muted,
    }
}

/// Builds the network view directly, mirroring `StatusViews::from_snapshot`
/// plus `network::apply`: the label is cloned only while visible (see
/// `audio_view`).
fn network_view(snapshot: &SystemSnapshot) -> NetworkView {
    let network = &snapshot.network;
    let visible = network.availability != ServiceAvailability::Unavailable;
    NetworkView {
        visible,
        enabled: network.availability == ServiceAvailability::Available,
        icon: match network.kind {
            NetworkKind::Wired => IconRole::NetworkWired,
            NetworkKind::Wireless => match network.strength_percent.min(100) {
                0..=10 => IconRole::Wifi0,
                11..=35 => IconRole::Wifi25,
                36..=60 => IconRole::Wifi50,
                61..=85 => IconRole::Wifi75,
                _ => IconRole::Wifi100,
            },
            NetworkKind::Disconnected | NetworkKind::Connecting | NetworkKind::Unavailable => {
                IconRole::NetworkOffline
            }
        },
        label: if visible {
            network.label.clone()
        } else {
            String::new()
        },
        strength_percent: network.strength_percent.min(100),
        wifi_enabled: network.wifi_enabled,
        networking_enabled: network.networking_enabled,
    }
}
