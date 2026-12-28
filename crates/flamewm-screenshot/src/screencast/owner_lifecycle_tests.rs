use super::*;

/// A stream owner that records every call instead of touching `PipeWire`.
#[derive(Default)]
struct Recording {
    opened: Vec<SelectOpts>,
    closed: Vec<u32>,
    next: u32,
    fail: bool,
}

impl StreamOwner for Recording {
    fn open(&mut self, opts: SelectOpts) -> Result<u32, Refusal> {
        if self.fail {
            return Err(Refusal::StreamUnavailable);
        }
        self.opened.push(opts);
        self.next += 1;
        Ok(self.next)
    }

    fn close(&mut self, node: u32) {
        self.closed.push(node);
    }
}

fn opts() -> SelectOpts {
    SelectOpts::parse(None, None, None).unwrap()
}

const CLOSE_EVENTS: [OwnerEvent; 4] = [
    OwnerEvent::SessionClose,
    OwnerEvent::CallerLoss,
    OwnerEvent::Lock,
    OwnerEvent::Expiry,
];

#[test]
fn start_opens_once_and_the_opened_node_is_owned() {
    let mut lifecycle = OwnerLifecycle::default();
    assert_eq!(lifecycle.apply(OwnerEvent::Start), OwnerAction::Open);
    assert_eq!(lifecycle.state(), OwnerState::Opening);
    // A second Start while opening must not open a second stream.
    assert_eq!(lifecycle.apply(OwnerEvent::Start), OwnerAction::Idle);
    assert_eq!(lifecycle.apply(OwnerEvent::Opened(7)), OwnerAction::Idle);
    assert_eq!(lifecycle.state(), OwnerState::Open(7));
    assert_eq!(lifecycle.apply(OwnerEvent::Start), OwnerAction::Idle);
    assert_eq!(lifecycle.state(), OwnerState::Open(7));
}

#[test]
fn every_close_event_tears_down_an_open_stream() {
    for event in CLOSE_EVENTS {
        let mut lifecycle = OwnerLifecycle::default();
        lifecycle.apply(OwnerEvent::Start);
        lifecycle.apply(OwnerEvent::Opened(9));
        assert_eq!(lifecycle.apply(event), OwnerAction::Close(9), "{event:?}");
        assert_eq!(lifecycle.state(), OwnerState::Closed, "{event:?}");
        // Once closed the same event changes nothing.
        assert_eq!(lifecycle.apply(event), OwnerAction::Idle, "{event:?}");
    }
}

#[test]
fn close_while_opening_abandons_the_late_node() {
    let mut lifecycle = OwnerLifecycle::default();
    lifecycle.apply(OwnerEvent::Start);
    assert_eq!(lifecycle.apply(OwnerEvent::Lock), OwnerAction::Idle);
    assert_eq!(lifecycle.state(), OwnerState::Abandoned);
    // The open completes after the close: its node is torn down, never leaked.
    assert_eq!(
        lifecycle.apply(OwnerEvent::Opened(4)),
        OwnerAction::Close(4)
    );
    assert_eq!(lifecycle.state(), OwnerState::Closed);
    // A failed open after abandonment leaves nothing pending.
    let mut lifecycle = OwnerLifecycle::default();
    lifecycle.apply(OwnerEvent::Start);
    lifecycle.apply(OwnerEvent::Expiry);
    assert_eq!(lifecycle.apply(OwnerEvent::Failure), OwnerAction::Idle);
    assert_eq!(lifecycle.state(), OwnerState::Closed);
}

#[test]
fn failure_while_open_tears_the_stream_down() {
    let mut lifecycle = OwnerLifecycle::default();
    lifecycle.apply(OwnerEvent::Start);
    lifecycle.apply(OwnerEvent::Opened(2));
    assert_eq!(lifecycle.apply(OwnerEvent::Failure), OwnerAction::Close(2));
    assert_eq!(lifecycle.state(), OwnerState::Closed);
}

#[test]
fn failure_while_opening_leaves_nothing_to_close() {
    let mut lifecycle = OwnerLifecycle::default();
    lifecycle.apply(OwnerEvent::Start);
    assert_eq!(lifecycle.apply(OwnerEvent::Failure), OwnerAction::Idle);
    assert_eq!(lifecycle.state(), OwnerState::Closed);
}

#[test]
fn events_on_a_closed_lifecycle_are_inert() {
    for event in [
        OwnerEvent::Opened(1),
        OwnerEvent::Failure,
        OwnerEvent::SessionClose,
        OwnerEvent::CallerLoss,
        OwnerEvent::Lock,
        OwnerEvent::Expiry,
    ] {
        let mut lifecycle = OwnerLifecycle::default();
        assert_eq!(lifecycle.apply(event), OwnerAction::Idle, "{event:?}");
        assert_eq!(lifecycle.state(), OwnerState::Closed, "{event:?}");
    }
}

#[test]
fn a_stray_second_node_is_closed_and_the_owned_one_kept() {
    let mut lifecycle = OwnerLifecycle::default();
    lifecycle.apply(OwnerEvent::Start);
    lifecycle.apply(OwnerEvent::Opened(3));
    assert_eq!(lifecycle.apply(OwnerEvent::Opened(3)), OwnerAction::Idle);
    assert_eq!(
        lifecycle.apply(OwnerEvent::Opened(4)),
        OwnerAction::Close(4)
    );
    assert_eq!(lifecycle.state(), OwnerState::Open(3));
}

#[test]
fn step_drives_the_owner_through_open_and_close() {
    let mut owner = Recording::default();
    let mut lifecycle = OwnerLifecycle::default();
    assert_eq!(
        lifecycle.step(OwnerEvent::Start, &mut owner, opts()),
        Ok(Some(1))
    );
    assert_eq!(owner.opened.as_slice(), [opts()]);
    assert_eq!(lifecycle.state(), OwnerState::Open(1));
    assert_eq!(
        lifecycle.step(OwnerEvent::Expiry, &mut owner, opts()),
        Ok(None)
    );
    assert_eq!(owner.closed.as_slice(), [1]);
    assert_eq!(lifecycle.state(), OwnerState::Closed);
}

#[test]
fn a_failed_open_returns_the_lifecycle_to_closed() {
    let mut owner = Recording {
        fail: true,
        ..Recording::default()
    };
    let mut lifecycle = OwnerLifecycle::default();
    assert_eq!(
        lifecycle.step(OwnerEvent::Start, &mut owner, opts()),
        Err(Refusal::StreamUnavailable)
    );
    assert_eq!(lifecycle.state(), OwnerState::Closed);
    assert_eq!(owner.opened.len(), 0);
}
