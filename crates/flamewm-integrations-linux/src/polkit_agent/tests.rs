
use super::*;

#[derive(Default)]
struct MockPrompt {
    shown: Vec<String>,
    dismissed: Vec<String>,
}

impl AuthPrompt for MockPrompt {
    fn show(&mut self, request: &BeginRequest) -> FlameResult<()> {
        self.shown.push(request.cookie.clone());
        Ok(())
    }
    fn dismiss(&mut self, cookie: &str) {
        self.dismissed.push(cookie.to_owned());
    }
}

fn identity(uid: u32) -> MessageItem {
    let props = MessageItem::new_dict(vec![(
        MessageItem::Str("uid".to_owned()),
        MessageItem::Variant(Box::new(MessageItem::UInt32(uid))),
    )])
    .expect("dict");
    MessageItem::Struct(vec![MessageItem::Str("unix-user".to_owned()), props])
}

fn begin_items(cookie: &str) -> Vec<MessageItem> {
    let details = MessageItem::new_dict(vec![(
        MessageItem::Str("polkit.message".to_owned()),
        MessageItem::Str("Authentication is required".to_owned()),
    )])
    .expect("dict");
    let identities = MessageItem::new_array(vec![identity(1000)]).expect("array");
    vec![
        MessageItem::Str("org.freedesktop.udisks2.filesystem-mount".to_owned()),
        MessageItem::Str("Authenticate to mount".to_owned()),
        MessageItem::Str("drive-removable-media".to_owned()),
        details,
        MessageItem::Str(cookie.to_owned()),
        identities,
    ]
}

fn call(method: &str, items: &[MessageItem]) -> Message {
    let mut msg = Message::new_method_call(":1.42", AGENT_PATH, AGENT_IFACE, method).expect("call");
    msg.append_items(items);
    // Incoming calls always carry a serial; libdbus aborts building a reply without one.
    msg.set_serial(7);
    msg
}

#[test]
fn register_message_carries_session_subject_and_path() {
    let msg = register_message("c1", "en_US.UTF-8").expect("register");
    assert_eq!(msg.member().expect("member").to_string(), REGISTER);
    let items = msg.get_items();
    assert_eq!(items.len(), 3);
    assert_eq!(items[1], MessageItem::Str("en_US.UTF-8".to_owned()));
    // polkitd declares object_path as `s`, so the third argument is a string, never `o`.
    assert_eq!(items[2], MessageItem::Str(AGENT_PATH.to_owned()));
}

#[test]
fn unregister_message_uses_string_object_path() {
    let msg = unregister_message("c1").expect("unregister");
    assert_eq!(msg.member().expect("member").to_string(), UNREGISTER);
    let items = msg.get_items();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1], MessageItem::Str(AGENT_PATH.to_owned()));
}

#[test]
fn begin_parses_identity_uid_and_details() {
    let req = parse_begin(&begin_items("cookie-a")).expect("begin");
    assert_eq!(req.cookie, "cookie-a");
    assert_eq!(
        req.identities,
        vec![Identity {
            kind: "unix-user".into(),
            uid: Some(1000)
        }]
    );
    assert_eq!(req.details[0].0, "polkit.message");
}

#[test]
fn begin_rejects_bad_arity_and_empty_cookie() {
    assert!(parse_begin(&begin_items("")).is_err());
    assert!(parse_begin(&begin_items("x")[..5]).is_err());
}

fn replies(cookie: &str) -> Replies {
    Replies::for_call(&call(BEGIN, &begin_items(cookie)))
}

#[test]
fn begin_then_cancel_dismisses_prompt_once() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    let r = handle_agent_call(&mut sessions, &mut prompt, &call(BEGIN, &begin_items("c2")));
    assert!(matches!(r, MessageDisposition::Handled));
    assert!(
        sessions.take_outbox().is_empty(),
        "begin must not reply before the outcome"
    );
    assert_eq!(prompt.shown, vec!["c2".to_owned()]);
    assert_eq!(sessions.len(), 1);

    let cancel = call(CANCEL, &[MessageItem::Str("c2".to_owned())]);
    assert!(matches!(
        handle_agent_call(&mut sessions, &mut prompt, &cancel),
        MessageDisposition::Reply(_)
    ));
    assert_eq!(prompt.dismissed, vec!["c2".to_owned()]);
    assert_eq!(sessions.len(), 0);
    let outbox = sessions.take_outbox();
    assert_eq!(outbox.len(), 1, "cancel must complete the pending begin");
    assert_eq!(outbox[0].msg_type(), MessageType::Error);

    // Second cancel for the same cookie is a harmless no-op.
    assert!(!sessions.cancel(&mut prompt, "c2"));
    assert_eq!(prompt.dismissed.len(), 1);
    assert_eq!(sessions.take_outbox().len(), 0);
}

#[test]
fn cookies_lists_only_unanswered_requests_in_order() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    assert_eq!(sessions.cookies(), [] as [std::string::String; 0]);
    let _ = handle_agent_call(&mut sessions, &mut prompt, &call(BEGIN, &begin_items("e2")));
    let _ = handle_agent_call(&mut sessions, &mut prompt, &call(BEGIN, &begin_items("e1")));
    assert_eq!(sessions.cookies(), vec!["e1".to_owned(), "e2".to_owned()]);
    sessions.finish("e1", AuthOutcome::Success);
    assert_eq!(sessions.cookies(), vec!["e2".to_owned()]);
}

#[test]
fn cancel_all_dismisses_every_pending_call_once() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    let _ = handle_agent_call(&mut sessions, &mut prompt, &call(BEGIN, &begin_items("d1")));
    let _ = handle_agent_call(&mut sessions, &mut prompt, &call(BEGIN, &begin_items("d2")));
    assert_eq!(sessions.len(), 2);

    sessions.cancel_all(&mut prompt);
    assert_eq!(sessions.len(), 0);
    assert_eq!(prompt.dismissed, vec!["d1".to_owned(), "d2".to_owned()]);
    let outbox = sessions.take_outbox();
    assert_eq!(outbox.len(), 2, "each pending begin gets its reply");
    assert!(
        outbox
            .iter()
            .all(|reply| reply.msg_type() == MessageType::Error)
    );

    // Nothing is pending any more, so a second sweep dismisses nothing.
    sessions.cancel_all(&mut prompt);
    assert_eq!(prompt.dismissed.len(), 2);
    assert!(sessions.take_outbox().is_empty());
}

#[test]
fn success_replies_only_on_finish() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    let begin = call(BEGIN, &begin_items("s"));
    assert!(matches!(
        handle_agent_call(&mut sessions, &mut prompt, &begin),
        MessageDisposition::Handled
    ));
    assert_eq!(sessions.take_outbox().len(), 0);
    assert!(sessions.finish("s", AuthOutcome::Success).is_some());
    let outbox = sessions.take_outbox();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].msg_type(), MessageType::MethodReturn);
    assert!(sessions.finish("s", AuthOutcome::Success).is_none());
}

#[test]
fn failed_finish_sends_error_reply() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    sessions
        .begin(
            &mut prompt,
            parse_begin(&begin_items("f")).expect("p"),
            replies("f"),
        )
        .expect("begin");
    sessions.finish("f", AuthOutcome::Failed);
    assert_eq!(sessions.take_outbox()[0].msg_type(), MessageType::Error);
}

#[test]
fn unanswered_prompt_expires_as_failed() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    sessions
        .begin(
            &mut prompt,
            parse_begin(&begin_items("t")).expect("p"),
            replies("t"),
        )
        .expect("begin");
    let later = Instant::now() + PROMPT_TIMEOUT + Duration::from_secs(1);
    assert_eq!(sessions.expire(&mut prompt, later, PROMPT_TIMEOUT), 1);
    assert_eq!(sessions.len(), 0);
    assert_eq!(prompt.dismissed, vec!["t".to_owned()]);
    assert_eq!(sessions.take_outbox()[0].msg_type(), MessageType::Error);
    assert_eq!(sessions.expire(&mut prompt, later, PROMPT_TIMEOUT), 0);
}

#[test]
fn prompt_expires_exactly_at_its_deadline_without_bus_traffic() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    assert_eq!(
        sessions.next_deadline(),
        None,
        "nothing pending, nothing to wake for"
    );
    sessions
        .begin(
            &mut prompt,
            parse_begin(&begin_items("k")).expect("p"),
            replies("k"),
        )
        .expect("begin");
    let deadline = sessions
        .next_deadline()
        .expect("pending prompt has a deadline");
    let just_before = deadline.checked_sub(Duration::from_nanos(1)).unwrap();
    assert_eq!(sessions.expire(&mut prompt, just_before, PROMPT_TIMEOUT), 0);
    assert_eq!(sessions.expire(&mut prompt, deadline, PROMPT_TIMEOUT), 1);
    assert_eq!(sessions.take_outbox()[0].msg_type(), MessageType::Error);
    assert_eq!(prompt.dismissed, vec!["k".to_owned()]);
    assert_eq!(sessions.next_deadline(), None);
}

#[test]
fn duplicate_cookie_is_rejected_without_second_prompt() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    sessions
        .begin(
            &mut prompt,
            parse_begin(&begin_items("d")).expect("p"),
            replies("d"),
        )
        .expect("first");
    assert!(
        sessions
            .begin(
                &mut prompt,
                parse_begin(&begin_items("d")).expect("p"),
                replies("d")
            )
            .is_err()
    );
    assert_eq!(prompt.shown.len(), 1);
}

#[test]
fn full_queue_rejects_second_prompt_without_pending_entry() {
    let mut sessions = AgentSessions::default();
    let mut queue = PolkitEventQueue::with_capacity(1);
    let first = parse_begin(&begin_items("q1")).expect("p");
    sessions
        .begin(&mut queue, first.clone(), replies("q1"))
        .expect("first");
    let second = call(BEGIN, &begin_items("q2"));
    assert!(matches!(
        handle_agent_call(&mut sessions, &mut queue, &second),
        MessageDisposition::Reply(_)
    ));
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        queue.drain().collect::<Vec<_>>(),
        vec![PolkitEvent::Show(first)]
    );
}

#[test]
fn pending_cap_refuses_begin_with_limits_exceeded_before_prompting() {
    let mut sessions = AgentSessions::default();
    let mut queue = PolkitEventQueue::with_capacity(MAX_PENDING_REQUESTS + 1);
    for n in 0..MAX_PENDING_REQUESTS {
        let cookie = format!("cap{n}");
        let request = parse_begin(&begin_items(&cookie)).expect("parse");
        sessions
            .begin(&mut queue, request, replies(&cookie))
            .expect("under cap");
    }
    queue.drain().for_each(drop);
    let extra = call(BEGIN, &begin_items("cap-extra"));
    match handle_agent_call(&mut sessions, &mut queue, &extra) {
        MessageDisposition::Reply(mut reply) => {
            let name = reply
                .as_result()
                .err()
                .and_then(|error| error.name().map(str::to_owned));
            assert_eq!(name.as_deref(), Some(LIMITS_EXCEEDED_ERR));
        }
        _ => panic!("expected an error reply"),
    }
    assert_eq!(sessions.len(), MAX_PENDING_REQUESTS);
    assert_eq!(queue.len(), 0);
}

#[test]
fn dismiss_before_drain_cancels_undelivered_show() {
    let mut sessions = AgentSessions::default();
    let mut queue = PolkitEventQueue::default();
    sessions
        .begin(
            &mut queue,
            parse_begin(&begin_items("c")).expect("p"),
            replies("c"),
        )
        .expect("begin");
    assert!(sessions.cancel(&mut queue, "c"));
    assert_eq!(queue.len(), 0);
}

#[test]
fn dismiss_after_drain_is_queued_for_shell() {
    let mut sessions = AgentSessions::default();
    let mut queue = PolkitEventQueue::default();
    sessions
        .begin(
            &mut queue,
            parse_begin(&begin_items("c")).expect("p"),
            replies("c"),
        )
        .expect("begin");
    assert_eq!(queue.drain().count(), 1);
    assert!(sessions.cancel(&mut queue, "c"));
    assert_eq!(
        queue.drain().collect::<Vec<_>>(),
        vec![PolkitEvent::Dismiss("c".to_owned())]
    );
}

#[test]
fn finish_removes_request_and_unknown_members_are_unhandled() {
    let mut sessions = AgentSessions::default();
    let mut prompt = MockPrompt::default();
    sessions
        .begin(
            &mut prompt,
            parse_begin(&begin_items("e")).expect("p"),
            replies("e"),
        )
        .expect("begin");
    assert!(sessions.finish("e", AuthOutcome::Success).is_some());
    assert!(sessions.finish("e", AuthOutcome::Success).is_none());
    let other = call("Bogus", &[]);
    assert!(matches!(
        handle_agent_call(&mut sessions, &mut prompt, &other),
        MessageDisposition::Unhandled
    ));
}

fn awaiting(serial: u32, since: Instant) -> Registration {
    Registration::Awaiting { serial, since }
}

#[test]
fn registration_reply_settles_only_the_awaited_serial() {
    let since = Instant::now();
    let mut state = awaiting(7, since);
    assert_eq!(
        state.answer(8, true),
        None,
        "another serial is not the reply"
    );
    assert_eq!(state, awaiting(7, since));

    assert_eq!(state.answer(7, true), Some(true));
    assert_eq!(state, Registration::Active);
    assert_eq!(state.deadline(), None);

    let mut state = awaiting(7, since);
    assert_eq!(state.answer(7, false), Some(false));
    assert_eq!(state, Registration::Failed);
}

#[test]
fn registration_fails_only_at_its_deadline_and_settles_once() {
    let since = Instant::now();
    let mut state = awaiting(3, since);
    assert_eq!(state.deadline(), Some(since + AUTHORITY_REPLY_TIMEOUT));
    let just_before = (since + AUTHORITY_REPLY_TIMEOUT)
        .checked_sub(Duration::from_millis(1))
        .unwrap();
    assert!(!state.expire(just_before));
    assert!(state.expire(since + AUTHORITY_REPLY_TIMEOUT));
    assert_eq!(state, Registration::Failed);
    assert_eq!(state.deadline(), None);
    assert!(
        !state.expire(since + AUTHORITY_REPLY_TIMEOUT * 2),
        "a failed registration is not settled twice"
    );
    assert_eq!(state.answer(3, true), None, "a late reply is ignored");
}
