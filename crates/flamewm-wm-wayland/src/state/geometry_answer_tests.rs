use super::{
    GeometryKey, GeometryTransaction, geometry_configure_skipped, needs_flush_after_deadline,
};

#[test]
fn deadline_flushes_only_a_queued_size_whose_transaction_settled() {
    assert!(needs_flush_after_deadline(true, true));
    assert!(
        !needs_flush_after_deadline(true, false),
        "ack still owed: keep holding"
    );
    assert!(!needs_flush_after_deadline(false, true), "nothing queued");
    assert!(!needs_flush_after_deadline(false, false));
}
use crate::model::WindowId;

fn key(w: i32) -> GeometryKey {
    GeometryKey::new((w, 1080), true, false, true, false)
}

#[test]
fn a_plain_reapply_of_the_sent_geometry_is_skipped() {
    assert!(geometry_configure_skipped(false, false, true));
}

#[test]
fn a_forced_answer_is_never_skipped() {
    // A no-op or refused fullscreen request must still get its configure, even when identical.
    assert!(!geometry_configure_skipped(true, false, true));
    assert!(!geometry_configure_skipped(true, false, false));
    assert!(!geometry_configure_skipped(true, true, true));
}

#[test]
fn a_changed_or_pending_geometry_is_never_skipped() {
    assert!(!geometry_configure_skipped(false, true, true));
    assert!(!geometry_configure_skipped(false, false, false));
}

#[test]
fn a_refused_request_keeps_the_last_sent_key_for_the_answer() {
    // The refused fullscreen answer re-sends the last valid key; the txn records that key as sent.
    let mut txn = GeometryTransaction::default();
    let id: WindowId = WindowId::default();
    txn.note_current(id, key(1920));
    assert!(txn.is_duplicate(id, key(1920)));
    assert!(!geometry_configure_skipped(
        true,
        false,
        txn.is_duplicate(id, key(1920))
    ));
}
