use flamewm_api::system::{PlaybackState, ServiceAvailability, SystemSnapshot};
use flamewm_shell_core::{MediaPopoverModel, MediaView};
use flamewm_ui_core::IconRole;

use super::super::intent::StatusIntent;

/// Single media visibility predicate for the view, popover and intent.
///
/// Intentional divergence from core `StatusViews::from_snapshot_gated`
/// (verified field-by-field in `flamewm-shell-core/src/status.rs`):
/// core marks media visible whenever availability is not `Unavailable`,
/// while this shell rule also requires `Available` and Playing or Paused,
/// so a stopped player and a non-available backend stay out of the tray
/// and popover together. Every other field matches core exactly:
/// `enabled` (`Available` and playback not `Unavailable`), the
/// play/pause icon (action glyph, none when stopped or unavailable),
/// and the `can_*` capabilities pass through unchanged. Only the
/// metadata clone gate differs, following this narrower visibility:
/// core clones identity/title/artist whenever its wider rule shows the
/// view, while `project`/`apply` clone or retain them only when this
/// rule shows the view, so hidden-when-stopped metadata never churns
/// the tray. Therefore `status::views` in `mod.rs` must keep replacing
/// the core media view with `project`; delegating to the gated
/// constructor would resurrect the stopped-player indicator.
fn is_visible(snapshot: &SystemSnapshot) -> bool {
    snapshot.media.availability == ServiceAvailability::Available
        && matches!(
            snapshot.media.playback,
            PlaybackState::Playing | PlaybackState::Paused
        )
}

/// Builds the media view directly instead of via `StatusViews::from_snapshot`,
/// which would also clone the network and audio labels for a media-only
/// caller. Metadata strings are cloned only while visible: no consumer reads
/// them from a hidden view (the popover reads the snapshot), so a stopped or
/// unavailable player allocates nothing per tick and its view stays stable
/// across metadata churn.
#[must_use]
pub fn project(snapshot: &SystemSnapshot) -> MediaView {
    let visible = is_visible(snapshot);
    let text = |value: &String| {
        if visible {
            value.clone()
        } else {
            String::new()
        }
    };
    MediaView {
        visible,
        enabled: snapshot.media.availability == ServiceAvailability::Available
            && snapshot.media.playback != PlaybackState::Unavailable,
        // Shows the action the control performs: Playing -> Pause glyph, Paused -> Play glyph.
        play_pause_icon: match snapshot.media.playback {
            PlaybackState::Playing => Some(IconRole::MediaPause),
            PlaybackState::Paused => Some(IconRole::MediaPlay),
            PlaybackState::Stopped | PlaybackState::Unavailable => None,
        },
        identity: text(&snapshot.media.identity),
        title: text(&snapshot.media.title),
        artist: text(&snapshot.media.artist),
        can_play: snapshot.media.can_play,
        can_pause: snapshot.media.can_pause,
        can_next: snapshot.media.can_next,
        can_previous: snapshot.media.can_previous,
    }
}

/// Applies the media visibility rule to a base view already derived from the
/// same snapshot (one `StatusViews` pass for a whole tray projection).
#[must_use]
pub fn apply(mut view: MediaView, snapshot: &SystemSnapshot) -> MediaView {
    view.visible = is_visible(snapshot);
    if !view.visible {
        std::mem::take(&mut view.identity);
        std::mem::take(&mut view.title);
        std::mem::take(&mut view.artist);
    }
    view
}

#[must_use]
pub fn popover(snapshot: &SystemSnapshot) -> Option<MediaPopoverModel> {
    if !is_visible(snapshot) {
        return None;
    }
    // Only the media model: the shared popover projection would also build the
    // audio model and every network access-point row.
    MediaPopoverModel::from_snapshot(snapshot)
}

#[must_use]
pub fn intent(snapshot: &SystemSnapshot) -> Option<StatusIntent> {
    is_visible(snapshot).then_some(StatusIntent::Media)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(availability: ServiceAvailability, playback: PlaybackState) -> SystemSnapshot {
        let mut system = SystemSnapshot::default();
        system.media.availability = availability;
        system.media.playback = playback;
        system
    }

    #[test]
    fn indicator_hidden_without_player_and_shown_when_player_plays() {
        let none = snapshot(ServiceAvailability::Unavailable, PlaybackState::Unavailable);
        assert!(!project(&none).visible);
        assert!(intent(&none).is_none());

        let playing = snapshot(ServiceAvailability::Available, PlaybackState::Playing);
        assert!(project(&playing).visible);
        assert_eq!(intent(&playing), Some(StatusIntent::Media));
    }

    #[test]
    fn indicator_hidden_when_player_stopped() {
        let stopped = snapshot(ServiceAvailability::Available, PlaybackState::Stopped);
        assert!(!project(&stopped).visible);
    }
}
