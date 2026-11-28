use super::*;
use crate::frame::model::ResizeEdges;
use crate::frame::session::{MoveAnchor, MoveSession};

fn test_icon_key(name: &str) -> flamewm_integrations_linux::icons::IconKey {
    use flamewm_integrations_linux::icons::{IconKey, IconLookupPurpose, IconRequest, IconSize};
    IconKey::new(
        IconLookupPurpose::Application,
        IconRequest::name(name),
        IconSize::new(24, 24),
        7,
        0,
    )
}

fn output(id: &str, geometry: Rect, work_area: Rect, primary: bool) -> OutputWorkArea {
    OutputWorkArea {
        output: flamewm_api::OutputId::new(id),
        geometry,
        work_area,
        primary,
    }
}

fn observed_release_action(
    session: InteractionSession,
    mode: PlacementMode,
    target: SnapTarget,
) -> ReleaseAction {
    let move_session = match session {
        InteractionSession::Move(session) => Some(session),
        _ => None,
    };
    release_action_for_move(move_session, Some(mode), target)
}

fn pending_move() -> InteractionSession {
    InteractionSession::Move(MoveSession {
        client: 7,
        start_pointer: RootPoint::new(520, 230),
        start_placement: PlacementSnapshot {
            mode: PlacementMode::Floating,
            rect: RootRect::new(500, 200, 400, 300),
        },
        anchor: MoveAnchor::new(20, 400, 30),
        grab_window: 99,
    })
}

/// Replays one event batch: events in order, then the batch-boundary commit.
/// Returns how many times Start toggled in that batch.
fn run_batch(tap: &mut SuperTap, events: &[(&str, u8, u32)]) -> usize {
    let mut toggles = 0;
    for &(kind, keycode, time) in events {
        let outcome = match kind {
            "super-press" => tap.press_super(keycode, time),
            "super-release" => {
                tap.release_super(keycode, time);
                SuperTapOutcome::Idle
            }
            "other-press" => tap.press_other(),
            other => panic!("unknown test event kind {other}"),
        };
        toggles += usize::from(outcome == SuperTapOutcome::Toggle);
    }
    toggles + usize::from(tap.commit() == SuperTapOutcome::Toggle)
}

const SUPER_KEY: u8 = 133;
const RIGHT_KEY: u8 = 114;

fn test_frame_resources() -> crate::frame::resources::FrameResources {
    crate::frame::resources::FrameResources::new(1, 2, 3, [4, 5, 6], [7, 8, 9, 10, 11, 12, 13, 14])
}

mod part01;

mod part02;

mod part03;

mod part04;
