use std::time::{Duration, Instant};

use super::*;
use crate::control::DRAG_FLUSH_TIMEOUT;
use crate::settings_jobs::JobFollow;
use flamewm_settings_core::SettingsJob;

fn set_setting(key: &str, value: SettingValue) -> SettingsJob {
    SettingsJob::SetSetting {
        key: key.to_owned(),
        value,
    }
}

/// A controller whose writer never replies, with one drag write unacknowledged. The responses
/// cover: the queued settings snapshot (loaded by the helper), the fallback's re-read, and one
/// apply per write that reaches the transport.
fn session_with_silent_writer() -> (
    SettingsApplication<RecordingTransport>,
    Rc<RefCell<Vec<ControlRequest>>>,
    (
        std::sync::mpsc::Sender<crate::control::DragWriteReply>,
        std::sync::mpsc::Receiver<(String, SettingValue)>,
    ),
) {
    let (requests, mut transport) = recording_transport();
    let snapshot = SettingsSnapshot::new(7);
    for _ in 0..4 {
        transport
            .responses
            .push_back(Ok(ControlResponse::Settings(snapshot.clone())));
    }
    let mut application = settings_application(transport);
    let (writer, reply_tx, command_rx) = crate::control::DragWriter::silent_for_test();
    application.drag_writer = Some(writer);
    application
        .drag_pending
        .push(("animationSpeed".to_owned(), SettingValue::Integer(5)));
    (application, requests, (reply_tx, command_rx))
}

#[test]
fn flush_does_not_wait_on_a_silent_writer() {
    let (mut application, requests, _keep) = session_with_silent_writer();
    let started = Instant::now();
    application.flush_drag_writes().expect("flush");
    assert!(
        started.elapsed() < DRAG_FLUSH_TIMEOUT,
        "the UI thread must not wait out the writer's flush window"
    );
    assert!(
        applied_writes(&requests).is_empty(),
        "nothing is sent while the drag write is unacknowledged"
    );
}

#[test]
fn a_discrete_write_waits_behind_a_silent_drag_write() {
    let (mut application, requests, _keep) = session_with_silent_writer();
    application
        .submit_job(
            set_setting("x", SettingValue::Integer(1)),
            JobFollow::None,
        )
        .expect("submit");
    assert_eq!(application.deferred_writes.len(), 1, "deferred, not sent");
    assert!(
        applied_writes(&requests).is_empty(),
        "the discrete write must not overtake the drag write"
    );
}

#[test]
fn a_silent_writer_is_dropped_and_writes_land_in_order() {
    let (mut application, requests, _keep) = session_with_silent_writer();
    application
        .submit_job(
            set_setting("x", SettingValue::Integer(1)),
            JobFollow::None,
        )
        .expect("submit");
    // Age the flush window past its deadline, as a quiet writer would after the timeout.
    application.drag_flush_started = Some(
        Instant::now()
            .checked_sub(DRAG_FLUSH_TIMEOUT + Duration::from_secs(1))
            .expect("monotonic clock is older than the flush window"),
    );
    let (_, errors) = application.poll_drag_writes();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(application.drag_writer.is_none(), "silent writer dropped");
    assert!(application.deferred_writes.is_empty());
    let keys: Vec<String> = applied_writes(&requests)
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    assert_eq!(keys, ["animationSpeed", "x"], "pending drag write first");
}

#[test]
fn a_writer_inside_its_window_keeps_the_discrete_write_deferred() {
    let (mut application, requests, _keep) = session_with_silent_writer();
    application
        .submit_job(
            set_setting("x", SettingValue::Integer(1)),
            JobFollow::None,
        )
        .expect("submit");
    let (_, errors) = application.poll_drag_writes();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(application.drag_writer.is_some(), "not yet silent long enough");
    assert_eq!(application.deferred_writes.len(), 1);
    assert!(applied_writes(&requests).is_empty());
}
