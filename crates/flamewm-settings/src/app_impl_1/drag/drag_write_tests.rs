use super::*;

#[test]
fn first_sample_of_a_drag_is_always_due() {
    assert!(drag_write_is_due(None, "animationSpeed", 1_000));
}

#[test]
fn samples_inside_the_interval_coalesce_and_the_interval_edge_is_due() {
    let last = Some(("opacity", 1_000));
    let edge = 1_000 + SLIDER_WRITE_INTERVAL_MS;
    assert!(!drag_write_is_due(last, "opacity", 1_000));
    assert!(!drag_write_is_due(last, "opacity", edge - 1));
    assert!(drag_write_is_due(last, "opacity", edge));
}

#[test]
fn a_different_key_is_never_throttled_by_another_slider() {
    let last = Some(("opacity", 1_000));
    assert!(drag_write_is_due(last, "blur", 1_000));
}

#[test]
fn release_writes_when_the_snapshot_changed_or_a_drag_write_was_sent() {
    assert!(drag_release_writes(true, false));
    assert!(drag_release_writes(false, true));
    assert!(!drag_release_writes(false, false));
}

#[test]
fn release_after_throttled_samples_still_writes_the_final_value() {
    // A write of 60 went out at t=0 and the cached snapshot still says 40, so the Release
    // value 40 matches the cache (changed=false). A throttled sample at t=50 changed nothing.
    // Release must still write, because the authoritative setting holds 60.
    let sent = Some(("opacity", 0));
    assert!(!drag_write_is_due(sent, "opacity", 50));
    assert!(drag_release_writes(false, sent.is_some()));
}

/// Sequence A, B, A: the second A supersedes the first in the queue, and every
/// acknowledgement removes only its own entry, so the queue drains once all three land.
#[test]
fn settle_sequence_a_b_a_drains_the_queue() {
    let mut pending: Vec<(String, u8)> = Vec::new();
    queue_latest(&mut pending, "a", 1);
    queue_latest(&mut pending, "b", 2);
    queue_latest(&mut pending, "a", 1);
    assert_eq!(pending, vec![("b".to_owned(), 2), ("a".to_owned(), 1)]);
    // The first A is acknowledged while B and the second A are still queued.
    remove_acknowledged(&mut pending, "a", &1);
    assert_eq!(pending, vec![("b".to_owned(), 2)]);
    remove_acknowledged(&mut pending, "b", &2);
    assert_eq!(pending.len(), 0);
    // A stale acknowledgement for a value no longer queued changes nothing.
    remove_acknowledged(&mut pending, "a", &1);
    assert_eq!(pending.len(), 0);
}
