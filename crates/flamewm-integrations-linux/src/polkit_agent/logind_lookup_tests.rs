
use super::*;

const SESSION: &str = "/org/freedesktop/login1/session/_32";

/// Mock logind: no bus. `by_pid` is the session path `GetSessionByPID` returns, if any.
struct FakeWire {
    by_pid: Option<&'static str>,
    id: &'static str,
}

impl LogindWire for FakeWire {
    fn session_path_for_pid(&self, pid: u32) -> FlameResult<String> {
        assert_eq!(pid, 4242, "lookup must be asked for the agent's pid");
        self.by_pid
            .map(str::to_owned)
            .ok_or_else(|| FlameError::new(ErrorCode::NotFound, "fake: no session"))
    }

    fn session_id_of(&self, session_path: &str) -> FlameResult<String> {
        assert_eq!(session_path, SESSION);
        Ok(self.id.to_owned())
    }
}

#[test]
fn get_session_by_pid_then_id_property() {
    let lookup = LogindLookup::new(FakeWire {
        by_pid: Some(SESSION),
        id: "2",
    });
    assert_eq!(lookup.session_id_for_pid(4242).expect("id"), "2");
}

#[test]
fn no_session_for_pid_is_typed_not_found() {
    let lookup = LogindLookup::new(FakeWire {
        by_pid: None,
        id: "2",
    });
    let err = resolve_session_id(None, 4242, &lookup).expect_err("no session");
    assert!(matches!(err.code, ErrorCode::NotFound));
}

#[test]
fn blank_id_property_is_rejected() {
    let lookup = LogindLookup::new(FakeWire {
        by_pid: Some(SESSION),
        id: "  ",
    });
    let err = lookup.session_id_for_pid(4242).expect_err("blank");
    assert!(matches!(err.code, ErrorCode::InvalidArgument));
}

#[test]
fn env_session_id_takes_precedence_over_logind() {
    let lookup = LogindLookup::new(FakeWire {
        by_pid: Some(SESSION),
        id: "9",
    });
    assert_eq!(
        resolve_session_id(Some("3"), 4242, &lookup).expect("env"),
        "3"
    );
    assert_eq!(
        resolve_session_id(None, 4242, &lookup).expect("logind"),
        "9"
    );
}

#[test]
fn no_session_error_name_maps_to_not_found_other_errors_unavailable() {
    let no_session = dbus::Error::new_custom(NO_SESSION_FOR_PID, "no session");
    assert!(matches!(logind_error(no_session).code, ErrorCode::NotFound));
    let other = dbus::Error::new_custom("org.freedesktop.DBus.Error.NoReply", "timeout");
    assert!(matches!(logind_error(other).code, ErrorCode::Unavailable));
}
