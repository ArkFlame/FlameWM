use super::*;

#[test]
fn failed_connects_back_off_and_cap() {
    let start = Instant::now();
    let mut retry = BusRetry::new();
    retry.failed(start);
    assert!(!retry.due(start));
    assert!(retry.due(start + BUS_RETRY_MIN));
    let mut now = start;
    for _ in 0..10 {
        retry.failed(now);
        now += BUS_RETRY_MAX;
    }
    assert_eq!(retry.delay, BUS_RETRY_MAX);
}

#[test]
fn slow_failed_connect_waits_the_full_cap_from_its_end() {
    let start = Instant::now();
    let slow = std::time::Duration::from_secs(25);
    let end = start + slow;
    let mut retry = BusRetry::new();
    retry.failed_after(start, slow);
    assert_eq!(retry.delay, BUS_RETRY_MAX);
    assert!(!retry.due(end + BUS_RETRY_MIN));
    assert!(
        !retry.due(
            (end + BUS_RETRY_MAX)
                .checked_sub(std::time::Duration::from_millis(1))
                .unwrap()
        )
    );
    assert!(retry.due(end + BUS_RETRY_MAX));
}

#[test]
fn fast_failed_connect_keeps_doubling() {
    let start = Instant::now();
    let fast = std::time::Duration::from_millis(1);
    let mut retry = BusRetry::new();
    retry.failed_after(start, fast);
    assert_eq!(retry.delay, BUS_RETRY_MIN * 2);
    assert!(retry.due(start + fast + BUS_RETRY_MIN));
}

#[test]
fn flapping_link_keeps_doubling_across_connects() {
    let start = Instant::now();
    let mut retry = BusRetry::new();
    // Connect, then lose the link inside BUS_RETRY_MIN: the delay doubles to 2 s.
    retry.connected_at = Some(start);
    retry.lost(start);
    assert_eq!(retry.delay, BUS_RETRY_MIN * 2);
    assert!(!retry.due(start));
    // Reconnect when due, then lose it again inside the window: the doubling persists to 4 s.
    let up = start + BUS_RETRY_MIN * 2;
    assert!(retry.due(up));
    retry.connected_at = Some(up);
    retry.lost(up + std::time::Duration::from_millis(100));
    assert_eq!(retry.delay, BUS_RETRY_MIN * 4);
}

#[test]
fn stable_link_loss_resets_to_immediate_reconnect() {
    let start = Instant::now();
    let mut retry = BusRetry::new();
    retry.failed(start);
    retry.failed(start);
    retry.connected_at = Some(start);
    let lost_at = start + BUS_RETRY_MIN * 5;
    retry.lost(lost_at);
    assert_eq!(retry.delay, BUS_RETRY_MIN);
    assert!(retry.due(lost_at));
    assert!(retry.connected_at.is_none());
}

#[test]
fn reset_after_connect_is_immediately_due_at_minimum_delay() {
    let start = Instant::now();
    let mut retry = BusRetry::new();
    retry.failed(start);
    retry.failed(start);
    retry.reset(start);
    assert_eq!(retry.delay, BUS_RETRY_MIN);
    assert!(retry.due(start));
}

#[test]
fn control_link_wakes_at_its_backoff_only_while_down() {
    let start = Instant::now();
    let mut link = ControlLink {
        slot: Rc::new(RefCell::new(None)),
        registration: None,
        retry: BusRetry::new(),
        pending: None,
        status: None,
    };
    // Down with the backoff running: the reactor must wake at the deadline, with no polling.
    link.retry.failed(start);
    assert_eq!(control_retry_wait(&link, start), Some(BUS_RETRY_MIN));
    // Due: `refresh_control` starts the attempt on this turn, so no timer is armed.
    assert_eq!(control_retry_wait(&link, start + BUS_RETRY_MIN), None);
}
