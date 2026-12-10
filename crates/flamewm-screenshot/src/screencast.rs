//! `org.freedesktop.impl.portal.ScreenCast` surface of the `FlameWM` portal backend.
//!
//! Precedent: `.vendor/cosmic-epoch/xdg-desktop-portal-cosmic/src/screencast.rs` serves the same
//! calls (`CreateSession`, `SelectSources`, `Start`) and streams frames through `PipeWire`. `FlameWM` has no
//! `PipeWire` stream owner yet (`docs/backlog/remaining-audit.md`, decision D-portal), so `Start` is
//! always refused with response 2 (other failure) and empty results. `CreateSession` and
//! `SelectSources` drive the real session table (`session`, S0), so the frontend gets honest
//! session handles and phase errors. No stream is ever created.
//!
//! `session` (S0, S1) holds the state machine and the fail-closed gate, `frame_sink` (S2) holds the
//! frame seam. `docs/VENDOR_FUSION_PORTAL_PLAN.md` has the slice order; the interface is not
//! advertised by `flamewm.portal` until a routed run proves frames (S5).
#![cfg_attr(not(test), allow(dead_code))]

mod frame_sink;
mod session;

use flamewm_dbus_reactor::{Message, MessageItem, MessageItemDict};

use session::{FailClosed, Refusal, SelectOpts, SessionTable};

pub const INTERFACE: &str = "org.freedesktop.impl.portal.ScreenCast";
pub const MEMBERS: [&str; 3] = ["CreateSession", "SelectSources", "Start"];
pub const REFUSAL: &str = "ScreenCast is not supported: no PipeWire stream owner in FlameWM";
/// `org.freedesktop.impl.portal.Session`: the backend side of `Close` on a session handle.
pub const SESSION_INTERFACE: &str = "org.freedesktop.impl.portal.Session";

/// True when `(interface, member)` is one of the `ScreenCast` calls this backend answers.
pub fn is_call(interface: &str, member: &str) -> bool {
    interface == INTERFACE && MEMBERS.contains(&member)
}

/// What the portal sends back for one ScreenCast or Session call.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// Response 0 with `session_handle` (type `s`) in results.
    Created(String),
    /// Response 0 with empty results.
    Ok,
    /// Response 2 with empty results.
    Refused,
    /// `Session.Close` acknowledged: a method return with no body.
    Closed,
}

/// The ScreenCast surface: one session table, keyed by handle and bound to the caller's bus name.
#[derive(Default)]
pub struct Backend {
    table: SessionTable,
}

impl Backend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers one call, or `None` when the message is not a ScreenCast or Session.Close call.
    /// A call without a sender is refused: no identity means no session.
    pub fn answer(&mut self, message: &Message) -> Option<Answer> {
        let interface = message.interface()?;
        let member = message.member()?;
        let interface: &str = &interface;
        let member: &str = &member;
        let owner = message.sender().map(|name| name.to_string());
        if interface == SESSION_INTERFACE && member == "Close" {
            let session = message.path().map(|path| (&*path).to_owned())?;
            if !session.starts_with(session::SESSION_PATH_PREFIX) {
                return None;
            }
            self.table.close(&session, owner.as_deref().unwrap_or(""));
            return Some(Answer::Closed);
        }
        if !is_call(interface, member) {
            return None;
        }
        let items = message.get_items();
        let Some(owner) = owner else {
            eprintln!("flamewm-screenshot portal: ScreenCast {member} refused: no caller identity");
            return Some(Answer::Refused);
        };
        Some(match member {
            "CreateSession" => self.create(&owner, &items),
            "SelectSources" => self.select(&owner, &items),
            _ => self.start(&owner, &items),
        })
    }

    /// `CreateSession(o handle, s app_id, a{sv} options)`.
    fn create(&mut self, owner: &str, items: &[MessageItem]) -> Answer {
        let [
            MessageItem::ObjectPath(_),
            MessageItem::Str(app_id),
            MessageItem::Dict(_),
        ] = items
        else {
            return refuse("CreateSession", "unexpected arguments");
        };
        match self.table.create(owner, app_id) {
            Ok(session) => Answer::Created(session),
            Err(refusal) => refuse("CreateSession", &refusal.to_string()),
        }
    }

    /// `SelectSources(o handle, o session_handle, s app_id, a{sv} options)`.
    fn select(&mut self, owner: &str, items: &[MessageItem]) -> Answer {
        let [
            MessageItem::ObjectPath(_),
            MessageItem::ObjectPath(session),
            MessageItem::Str(_),
            MessageItem::Dict(options),
        ] = items
        else {
            return refuse("SelectSources", "unexpected arguments");
        };
        let session = (&**session).to_owned();
        let parsed = select_opts(options);
        let result = parsed.and_then(|opts| self.table.select(&session, owner, opts));
        match result {
            Ok(()) => Answer::Ok,
            Err(refusal) => refuse("SelectSources", &refusal.to_string()),
        }
    }

    /// `Start(o handle, o session_handle, s app_id, s parent_window, a{sv} options)`. Every start
    /// is refused until a stream owner exists (S3/S4): the gate is `FailClosed`, so the session
    /// never reaches `Started` and no streams are ever returned.
    fn start(&mut self, owner: &str, items: &[MessageItem]) -> Answer {
        let [
            MessageItem::ObjectPath(_),
            MessageItem::ObjectPath(session),
            MessageItem::Str(_),
            MessageItem::Str(_),
            MessageItem::Dict(_),
        ] = items
        else {
            return refuse("Start", "unexpected arguments");
        };
        let session = (&**session).to_owned();
        match self.table.start(&session, owner, &FailClosed) {
            Ok(_) => {
                // Unreachable with FailClosed. Undo the transition so no started session exists
                // without a stream, then refuse.
                self.table.close(&session, owner);
                refuse("Start", "no stream owner")
            }
            Err(refusal) => refuse("Start", &format!("{refusal}; {REFUSAL}")),
        }
    }

    /// Ends every session, for a lock transition. Returns how many ended.
    pub fn lock_transition(&mut self) -> usize {
        self.table.close_all()
    }
}

fn refuse(member: &str, why: &str) -> Answer {
    eprintln!("flamewm-screenshot portal: ScreenCast {member} refused: {why}");
    Answer::Refused
}

/// Parses `SelectSources` options. Absent keys take the portal defaults; a key of the wrong type
/// is refused. `restore_token` and `persist_mode` are parsed for shape only: persisted consent is
/// never honoured, so a restore token has no effect.
fn select_opts(options: &MessageItemDict) -> Result<SelectOpts, Refusal> {
    SelectOpts::parse(
        option_u32(options, "types")?,
        option_u32(options, "cursor_mode")?,
        option_u32(options, "persist_mode")?,
    )
}

/// The `u` value under `key` in an `a{sv}` dictionary, or `None` when the key is absent.
fn option_u32(options: &MessageItemDict, key: &'static str) -> Result<Option<u32>, Refusal> {
    for (name, value) in options.clone().into_vec() {
        let MessageItem::Str(name) = name else {
            continue;
        };
        if name != key {
            continue;
        }
        let mut inner = value;
        while let MessageItem::Variant(next) = inner {
            inner = *next;
        }
        return match inner {
            MessageItem::UInt32(value) => Ok(Some(value)),
            _ => Err(Refusal::InvalidOption(key)),
        };
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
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
        let Answer::Created(session) = backend.create(owner, &create_items("org.example.App"))
        else {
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
        let Answer::Created(session) = backend.create(":1.32", &create_items("org.example.App"))
        else {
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

    fn create_items(app_id: &str) -> Vec<MessageItem> {
        vec![
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/x")),
            MessageItem::Str(app_id.into()),
            MessageItem::Dict(options(vec![])),
        ]
    }

    fn select_call_items(session: &str) -> Vec<MessageItem> {
        vec![
            MessageItem::ObjectPath(dbus_path("/org/freedesktop/portal/desktop/request/y")),
            MessageItem::ObjectPath(dbus_path(session)),
            MessageItem::Str("org.example.App".into()),
            MessageItem::Dict(options(vec![])),
        ]
    }

    fn start_call_items(session: &str) -> Vec<MessageItem> {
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
}
