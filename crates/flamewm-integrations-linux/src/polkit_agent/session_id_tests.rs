
use std::cell::Cell;

use super::*;

struct FakeLogind {
    reply: Option<&'static str>,
    calls: Cell<u32>,
}

impl FakeLogind {
    fn new(reply: Option<&'static str>) -> Self {
        Self {
            reply,
            calls: Cell::new(0),
        }
    }
}

impl SessionLookup for FakeLogind {
    fn session_id_for_pid(&self, pid: u32) -> FlameResult<String> {
        self.calls.set(self.calls.get() + 1);
        assert_eq!(pid, 4242, "lookup must be asked for the agent's pid");
        self.reply
            .map(str::to_owned)
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "fake: no session for pid"))
    }
}

#[test]
fn env_session_id_wins_and_skips_logind() {
    let fake = FakeLogind::new(Some("99"));
    assert_eq!(
        resolve_session_id(Some("7"), 4242, &fake).expect("env"),
        "7"
    );
    assert_eq!(fake.calls.get(), 0);
}

#[test]
fn env_is_trimmed_before_use() {
    let fake = FakeLogind::new(None);
    assert_eq!(
        resolve_session_id(Some("  3\n"), 4242, &fake).expect("env"),
        "3"
    );
    assert_eq!(fake.calls.get(), 0);
}

#[test]
fn missing_env_falls_back_to_logind() {
    let fake = FakeLogind::new(Some("12"));
    assert_eq!(resolve_session_id(None, 4242, &fake).expect("logind"), "12");
    assert_eq!(fake.calls.get(), 1);
}

#[test]
fn blank_env_falls_back_to_logind() {
    let fake = FakeLogind::new(Some("5"));
    assert_eq!(
        resolve_session_id(Some("   "), 4242, &fake).expect("logind"),
        "5"
    );
    assert_eq!(fake.calls.get(), 1);
}

#[test]
fn logind_failure_is_reported_when_env_absent() {
    let fake = FakeLogind::new(None);
    let err = resolve_session_id(None, 4242, &fake).expect_err("no session");
    assert!(matches!(err.code, ErrorCode::NotFound));
}

#[test]
fn blank_logind_answer_is_rejected() {
    let fake = FakeLogind::new(Some(" "));
    let err = resolve_session_id(Some(""), 4242, &fake).expect_err("blank");
    assert!(matches!(err.code, ErrorCode::InvalidArgument));
}
