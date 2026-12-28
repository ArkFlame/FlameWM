use std::time::{Duration, Instant};

use super::{GEOMETRY_ACK_TIMEOUT, GeometryKey, GeometryTransaction};

#[test]
fn repeated_identical_geometry_is_suppressed_until_state_changes() {
    let start = Instant::now();
    let key = GeometryKey::new((800, 600), true, false, false, false);
    let mut txn = GeometryTransaction::default();

    assert!(!txn.is_duplicate(7, key));
    txn.begin(7, key, 41, start);
    assert!(txn.is_duplicate(7, key));
    assert!(txn.is_waiting());
    assert_eq!(txn.waiting_id(), Some(7));

    // A second caller applying the same model state must not send another configure.
    txn.note_current(7, key);
    assert!(txn.is_duplicate(7, key));

    let resized = GeometryKey::new((1024, 768), true, false, false, false);
    assert!(!txn.is_duplicate(7, resized));
    txn.begin(7, resized, 42, start);
    assert!(txn.is_duplicate(7, resized));
}

#[test]
fn unacknowledged_configure_recovers_at_the_deadline() {
    let start = Instant::now();
    let key = GeometryKey::new((800, 600), false, true, false, false);
    let mut txn = GeometryTransaction::default();
    txn.begin(9, key, 43, start);

    assert!(!txn.expired(start));
    assert!(
        !txn.expired(
            (start + GEOMETRY_ACK_TIMEOUT)
                .checked_sub(Duration::from_millis(1))
                .unwrap()
        )
    );
    assert!(txn.expired(start + GEOMETRY_ACK_TIMEOUT));

    txn.finish();
    assert!(!txn.is_waiting());
    assert_eq!(txn.waiting_id(), None);
    // A late ack cannot revive the finished transaction or send a duplicate configure.
    assert!(txn.is_duplicate(9, key));
}

#[test]
fn a_stale_timer_wake_leaves_the_newer_configure_its_full_deadline() {
    let start = Instant::now();
    let key = GeometryKey::new((800, 600), false, true, false, false);
    let mut txn = GeometryTransaction::default();
    txn.begin(9, key, 44, start);

    // A timer armed for an older configure fires 100 ms into this one's window.
    let wake = start + Duration::from_millis(100);
    assert!(!txn.expired(wake));
    assert_eq!(
        txn.remaining(wake),
        Some(
            GEOMETRY_ACK_TIMEOUT
                .checked_sub(Duration::from_millis(100))
                .unwrap()
        )
    );
    assert_eq!(txn.remaining(start + GEOMETRY_ACK_TIMEOUT), None);
}

#[test]
fn destroyed_window_drops_its_waiting_configure() {
    let key = GeometryKey::new((640, 480), true, false, true, false);
    let mut txn = GeometryTransaction::default();
    txn.begin(11, key, 44, Instant::now());
    assert!(txn.is_waiting());

    txn.forget(11);
    assert!(!txn.is_waiting());
    assert!(!txn.is_duplicate(11, key));
}

#[test]
fn hiding_one_window_does_not_cancel_another_windows_configure() {
    let key = GeometryKey::new((640, 480), true, false, false, false);
    let mut txn = GeometryTransaction::default();
    txn.begin(12, key, 45, Instant::now());

    // Refocus may already have issued a configure to the next visible window.
    txn.forget(11);
    assert_eq!(txn.waiting_id(), Some(12));
    txn.forget(12);
    assert!(!txn.is_waiting());
}
