use super::*;
use crate::portal;
use flamewm_dbus_reactor::{MessageItemDict, Signature};

#[test]
fn every_screencast_call_is_recognised() {
    for member in MEMBERS {
        assert!(is_call(INTERFACE, member), "{member} must be served");
    }
}

#[test]
fn unknown_member_is_refused_without_touching_state() {
    let mut backend = Backend::new();
    assert_eq!(
        backend.dispatch("OpenPipeWireRemote", "caller", &[]),
        Answer::Refused
    );
    assert_eq!(backend.table.len(), 0);
    assert_eq!(backend.requests.len(), 0);
    assert_eq!(backend.streams.len(), 0);
}

#[test]
fn output_and_restore_token_are_parsed_but_grant_nothing() {
    let dict = options(vec![
        ("output", MessageItem::UInt32(7)),
        ("restore_token", MessageItem::Str("tok".into())),
    ]);
    let opts = select_opts(&dict).unwrap();
    assert_eq!(opts.output, Some(7));
    assert!(opts.restore_token_offered);
    let plain = SelectOpts::parse(None, None, None).unwrap();
    assert_eq!(opts.sources, plain.sources);
    assert_eq!(opts.persist, plain.persist);
    let bad = options(vec![("output", MessageItem::Str("x".into()))]);
    assert!(select_opts(&bad).is_err());
    assert!(!select_opts(&options(vec![])).unwrap().restore_token_offered);
}

#[test]
fn screenshot_and_unknown_calls_are_not_screencast() {
    assert!(!is_call(
        "org.freedesktop.impl.portal.Screenshot",
        "Screenshot"
    ));
    assert!(!is_call(INTERFACE, "OpenPipeWireRemote"));
    assert!(!is_call("org.freedesktop.impl.portal.ScreenCastX", "Start"));
}

#[test]
fn refusal_is_response_two_without_streams() {
    let items = portal::reply_items(portal::RESPONSE_OTHER, None).unwrap();
    assert_eq!(items[0], MessageItem::UInt32(2));
}

fn options(entries: Vec<(&str, MessageItem)>) -> MessageItemDict {
    let v = entries
        .into_iter()
        .map(|(k, value)| {
            (
                MessageItem::Str(k.into()),
                MessageItem::Variant(Box::new(value)),
            )
        })
        .collect();
    MessageItemDict::new(
        v,
        Signature::new("s").unwrap(),
        Signature::new("v").unwrap(),
    )
    .unwrap()
}

#[test]
fn absent_select_options_take_defaults() {
    let opts = select_opts(&options(vec![])).unwrap();
    assert_eq!(opts, SelectOpts::parse(None, None, None).unwrap());
}

#[test]
fn select_options_parse_typed_values() {
    let dict = options(vec![
        ("types", MessageItem::UInt32(2)),
        ("cursor_mode", MessageItem::UInt32(2)),
        ("persist_mode", MessageItem::UInt32(0)),
    ]);
    let opts = select_opts(&dict).unwrap();
    assert_eq!(opts.sources.bits(), 2);
}

#[test]
fn wrongly_typed_or_out_of_range_options_are_refused() {
    let wrong_type = options(vec![("types", MessageItem::Str("1".into()))]);
    assert_eq!(
        select_opts(&wrong_type),
        Err(Refusal::InvalidOption("types"))
    );
    let out_of_range = options(vec![("cursor_mode", MessageItem::UInt32(9))]);
    assert_eq!(
        select_opts(&out_of_range),
        Err(Refusal::InvalidOption("cursor_mode"))
    );
}

#[test]
fn start_without_a_stream_owner_is_refused() {
    let mut backend = Backend::new();
    let owner = ":1.30";
    let Answer::Created(session) = backend.create(owner, &create_items("org.example.App")) else {
        panic!("create must succeed for a named caller");
    };
    let select_items = select_call_items(&session);
    assert_eq!(backend.select(owner, &select_items), Answer::Ok);
    assert_eq!(
        backend.start(owner, &start_call_items(&session)),
        Answer::Refused
    );
    // Still selected, never started: a refused start must not leave a started session.
    assert!(backend.table.phase(&session, owner).is_some());
    assert_eq!(
        backend
            .table
            .delivery_allowed(&session, owner, &NeverLocked),
        Err(Refusal::WrongPhase)
    );
}

#[test]
fn create_refuses_a_second_session_for_the_same_app() {
    let mut backend = Backend::new();
    let owner = ":1.31";
    let items = create_items("org.example.App");
    assert!(matches!(backend.create(owner, &items), Answer::Created(_)));
    assert_eq!(backend.create(owner, &items), Answer::Refused);
}

#[test]
fn another_caller_cannot_select_or_start_a_session() {
    let mut backend = Backend::new();
    let Answer::Created(session) = backend.create(":1.32", &create_items("org.example.App")) else {
        panic!("create must succeed");
    };
    assert_eq!(
        backend.select(":1.33", &select_call_items(&session)),
        Answer::Refused
    );
    assert_eq!(
        backend.start(":1.33", &start_call_items(&session)),
        Answer::Refused
    );
}

#[test]
fn empty_app_id_callers_get_separate_sessions() {
    let mut backend = Backend::new();
    assert!(matches!(
        backend.create(":1.34", &create_items("")),
        Answer::Created(_)
    ));
    assert!(matches!(
        backend.create(":1.35", &create_items("")),
        Answer::Created(_)
    ));
}

#[test]
fn lock_transition_ends_every_session() {
    let mut backend = Backend::new();
    assert!(matches!(
        backend.create(":1.36", &create_items("a")),
        Answer::Created(_)
    ));
    assert_eq!(backend.lock_transition(), 1);
    assert_eq!(backend.lock_transition(), 0);
}

struct NeverLocked;
impl session::LockState for NeverLocked {
    fn locked(&self) -> bool {
        false
    }
}

pub(super) fn create_items(app_id: &str) -> Vec<MessageItem> {
    vec![
        MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/x")),
        MessageItem::Str(app_id.into()),
        MessageItem::Dict(options(vec![])),
    ]
}

pub(super) fn select_call_items(session: &str) -> Vec<MessageItem> {
    vec![
        MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/y")),
        MessageItem::ObjectPath(dbus_path(session)),
        MessageItem::Str("org.example.App".into()),
        MessageItem::Dict(options(vec![])),
    ]
}

pub(super) fn start_call_items(session: &str) -> Vec<MessageItem> {
    vec![
        MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/z")),
        MessageItem::ObjectPath(dbus_path(session)),
        MessageItem::Str("org.example.App".into()),
        MessageItem::Str(String::new()),
        MessageItem::Dict(options(vec![])),
    ]
}

fn dbus_path(p: &str) -> flamewm_dbus_reactor::Path<'static> {
    flamewm_dbus_reactor::Path::new(p.to_owned()).unwrap()
}
