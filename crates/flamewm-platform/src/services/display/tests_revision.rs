use super::tests_mode::TwoModePort;
use super::*;

/// The displays revision follows the revision contract of `PanelService`: a snapshot change moves
/// it, an equal refresh or a no-op scale does not.
#[test]
fn refresh_bumps_revision_only_when_snapshot_changes() {
    let mut service = DisplayService::default();
    let mut port = TwoModePort::new();
    assert_eq!(service.revision(), 1);
    service.refresh(&mut port).expect("first refresh");
    let first = service.revision();
    assert!(first > 1, "first snapshot must publish a revision");
    service.refresh(&mut port).expect("equal refresh");
    assert_eq!(
        service.revision(),
        first,
        "equal refresh bumped the revision"
    );
    port.generation = 2;
    service.refresh(&mut port).expect("changed refresh");
    assert_ne!(
        service.revision(),
        first,
        "changed snapshot without a revision bump"
    );
}

#[test]
fn shell_scale_bumps_revision_only_on_real_change() {
    let mut service = DisplayService::default();
    let mut port = TwoModePort::new();
    service.refresh(&mut port).expect("refresh");
    let output = OutputId::new("fake");
    let generation = service.cached().expect("snapshot").generation;
    let before = service.revision();
    assert!(
        service
            .set_shell_scale(&output, 150, generation)
            .expect("scale")
    );
    let after = service.revision();
    assert_ne!(before, after, "scale change without a revision bump");
    let generation = service.cached().expect("snapshot").generation;
    assert!(
        !service
            .set_shell_scale(&output, 150, generation)
            .expect("same scale")
    );
    assert_eq!(service.revision(), after, "no-op scale bumped the revision");
}

#[test]
fn cached_pending_clear_bumps_revision_only_when_pending_existed() {
    let mut service = DisplayService::default();
    let mut port = TwoModePort::new();
    service.refresh(&mut port).expect("refresh");
    let before = service.revision();
    service.clear_cached_pending();
    assert_eq!(
        service.revision(),
        before,
        "clearing absent pending bumped the revision"
    );
}
