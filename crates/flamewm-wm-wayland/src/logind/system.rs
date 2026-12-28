use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::time::Duration;

use dbus::arg::OwnedFd as DbusFd;
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::channel::{BusType, Channel};
use dbus::message::MatchRule;

use super::{
    Bus, Event, EventQueue, LogindError, PauseKind, SessionLockEvent, SessionLockQueue, SleepEvent,
    SleepQueue,
};

pub(super) const LOGIN: &str = "org.freedesktop.login1";
pub(super) const MANAGER_PATH: &str = "/org/freedesktop/login1";
pub(super) const MANAGER_IF: &str = "org.freedesktop.login1.Manager";
pub(super) const SESSION_IF: &str = "org.freedesktop.login1.Session";
pub(super) const SEAT_IF: &str = "org.freedesktop.login1.Seat";
/// Budget for method calls that logind may legitimately take a while to answer (`TakeDevice`,
/// `TakeControl`, and the manager calls).
pub(super) const TIMEOUT: Duration = Duration::from_secs(5);
/// Budget for a property read. `Get` answers from logind's memory, so a longer wait only stalls
/// the main thread.
pub(super) const PROPERTY_TIMEOUT: Duration = Duration::from_millis(1500);

/// The two kinds of bus call this module makes, each with its own budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CallKind {
    Property,
    Method,
}

/// The reply budget for one call. Pure, so the selection is tested without a bus.
pub(super) fn timeout_for(kind: CallKind) -> Duration {
    match kind {
        CallKind::Property => PROPERTY_TIMEOUT,
        CallKind::Method => TIMEOUT,
    }
}

/// The system-bus implementation of [`Bus`].
pub(super) struct SystemBus {
    pub(super) conn: Connection,
}

pub(super) fn object_path(path: &str) -> Result<dbus::Path<'static>, LogindError> {
    dbus::Path::new(path)
        .map(dbus::Path::into_static)
        .map_err(|error| LogindError::plain(format!("invalid object path {path}: {error}")))
}

/// A `Session` method call marked `NO_REPLY_EXPECTED`, ready to queue without a round trip.
fn notify_message<A: dbus::arg::AppendAll>(
    session_path: &str,
    method: &str,
    args: A,
) -> Result<dbus::Message, LogindError> {
    let path = object_path(session_path)?;
    let mut msg = dbus::Message::new_method_call(LOGIN, path, SESSION_IF, method)
        .map_err(|error| LogindError::plain(format!("logind {method}: {error}")))?;
    msg.set_no_reply(true);
    msg.append_all(args);
    Ok(msg)
}

/// The match rule for one `Session` signal on `path`, sent by logind.
#[cfg_attr(not(test), allow(dead_code))]
fn session_signal_rule(path: dbus::Path<'static>, member: &'static str) -> MatchRule<'static> {
    MatchRule::new_signal(SESSION_IF, member)
        .with_sender(LOGIN)
        .with_path(path)
}

#[cfg_attr(not(test), allow(dead_code))]
impl SystemBus {
    /// Subscribes to `Session.Lock` and `Session.Unlock` on `session_path` and enqueues them. The
    /// callbacks only enqueue; the lock decision stays with the compositor.
    pub(super) fn subscribe_session_lock(
        &self,
        session_path: &str,
        queue: super::Queue<SessionLockEvent>,
    ) -> Result<(), LogindError> {
        let path = object_path(session_path)?;
        let lock_queue = queue.clone();
        self.conn.add_match(
            session_signal_rule(path.clone(), "Lock"),
            move |(), _, _| {
                lock_queue.push(SessionLockEvent::Lock);
                true
            },
        )?;
        self.conn
            .add_match(session_signal_rule(path, "Unlock"), move |(), _, _| {
                queue.push(SessionLockEvent::Unlock);
                true
            })?;
        Ok(())
    }
}

impl SystemBus {
    /// Opens the private system-bus connection with watch tracking enabled.
    ///
    /// `Channel::watch` (used by `watch_fd`) unwraps state that exists only after
    /// `set_watch_enabled(true)`; `Connection::new_system` never enables it, so the first `watch_fd`
    /// call aborted the compositor (exit 134) on a real login. The descriptor is verified here, so a
    /// connection without one is a startup error, never a later panic.
    pub(super) fn connect() -> Result<Self, LogindError> {
        Self::from_channel(Channel::get_private(BusType::System)?)
    }

    /// Wraps an already registered channel. Split out so tests can drive a private `dbus-daemon`.
    pub(super) fn from_channel(mut channel: Channel) -> Result<Self, LogindError> {
        channel.set_watch_enabled(true);
        #[allow(deprecated)]
        let watches = channel
            .watch_fds()
            .map_err(|()| LogindError::plain("logind bus watch list unavailable".to_owned()))?;
        if watches.is_empty() {
            return Err(LogindError::plain(
                "logind bus connection has no file descriptor to watch".to_owned(),
            ));
        }
        Ok(Self {
            conn: Connection::from(channel),
        })
    }

    pub(super) fn session_property<R: for<'b> dbus::arg::Get<'b> + 'static>(
        &self,
        session_path: &str,
        property: &str,
        kind: CallKind,
    ) -> Result<R, LogindError> {
        let session = self
            .conn
            .with_proxy(LOGIN, object_path(session_path)?, timeout_for(kind));
        Ok(session.get(SESSION_IF, property)?)
    }

    pub(super) fn session_call<A: dbus::arg::AppendAll>(
        &self,
        session_path: &str,
        method: &str,
        args: A,
    ) -> Result<(), LogindError> {
        let session = self.conn.with_proxy(
            LOGIN,
            object_path(session_path)?,
            timeout_for(CallKind::Method),
        );
        session.method_call::<(), _, _, _>(SESSION_IF, method, args)?;
        Ok(())
    }

    /// Queues a session method call that needs no reply (`NO_REPLY_EXPECTED`) and returns at once.
    ///
    /// Used for the calls on the VT-switch and teardown paths (`PauseDeviceComplete`,
    /// `ReleaseDevice`, `ReleaseControl`): a blocking round trip there would stall the render and
    /// input loop for as long as logind takes to answer. The message is written by [`Bus::pump`],
    /// which never blocks; a failure to write is reported by the bus connection, not by a reply.
    fn session_notify<A: dbus::arg::AppendAll>(
        &self,
        session_path: &str,
        method: &str,
        args: A,
    ) -> Result<(), LogindError> {
        let msg = notify_message(session_path, method, args)?;
        self.conn
            .channel()
            .send(msg)
            .map(|_serial| ())
            .map_err(|()| LogindError::plain(format!("logind {method}: message not queued")))
    }
}

impl Bus for SystemBus {
    fn get_session(&self, id: &str) -> Result<String, LogindError> {
        let manager = self.conn.with_proxy(LOGIN, MANAGER_PATH, TIMEOUT);
        let (path,): (dbus::Path<'static>,) =
            manager.method_call(MANAGER_IF, "GetSession", (id,))?;
        Ok(path.to_string())
    }

    fn get_session_by_pid(&self, pid: u32) -> Result<String, LogindError> {
        let manager = self.conn.with_proxy(LOGIN, MANAGER_PATH, TIMEOUT);
        let (path,): (dbus::Path<'static>,) =
            manager.method_call(MANAGER_IF, "GetSessionByPID", (pid,))?;
        Ok(path.to_string())
    }

    fn session_seat(&self, session_path: &str) -> Result<(String, String), LogindError> {
        let (name, path): (String, dbus::Path<'static>) =
            self.session_property(session_path, "Seat", CallKind::Property)?;
        Ok((name, path.to_string()))
    }

    fn session_uid(&self, session_path: &str) -> Result<u32, LogindError> {
        let (uid, _path): (u32, dbus::Path<'static>) =
            self.session_property(session_path, "User", CallKind::Property)?;
        Ok(uid)
    }

    fn session_class(&self, session_path: &str) -> Result<String, LogindError> {
        self.session_property(session_path, "Class", CallKind::Property)
    }

    fn session_active(&self, session_path: &str) -> Result<bool, LogindError> {
        self.session_property(session_path, "Active", CallKind::Property)
    }

    fn take_control(&self, session_path: &str) -> Result<(), LogindError> {
        self.session_call(session_path, "TakeControl", (false,))
    }

    /// Fire-and-forget (no reply is awaited), but flushed before returning: this also runs from `Drop` on
    /// the way out of the compositor, and a message left in libdbus's outgoing queue is lost when the
    /// process exits, so logind would never learn that the seat was handed back. The flush only writes
    /// the queued bytes; it does not wait for logind to answer, so teardown is not stalled.
    fn release_control(&self, session_path: &str) -> Result<(), LogindError> {
        self.session_notify(session_path, "ReleaseControl", ())?;
        self.conn.channel().flush();
        Ok(())
    }

    /// `org.freedesktop.login1.Session.Activate()`, no arguments: makes this session the active
    /// one on its seat, which is what `TakeControl` deliberately does not do.
    fn activate_session(&self, session_path: &str) -> Result<(), LogindError> {
        self.session_call(session_path, "Activate", ())
    }

    fn pause_device_complete(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        // Logind only needs the message; waiting for its (empty) reply would hold the VT switch.
        self.session_notify(session_path, "PauseDeviceComplete", (major, minor))
    }

    fn take_device(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(OwnedFd, bool), LogindError> {
        // `TakeDevice` keeps the long budget: a slow answer must not fail a device that is valid.
        let session = self.conn.with_proxy(
            LOGIN,
            object_path(session_path)?,
            timeout_for(CallKind::Method),
        );
        let (fd, paused): (DbusFd, bool) =
            session.method_call(SESSION_IF, "TakeDevice", (major, minor))?;
        // SAFETY: `into_raw_fd` gives up dbus's ownership of the descriptor, so the `OwnedFd`
        // below is its only owner.
        #[allow(unsafe_code)]
        let fd = unsafe { OwnedFd::from_raw_fd(fd.into_raw_fd()) };
        Ok((fd, paused))
    }

    fn release_device(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(), LogindError> {
        self.session_notify(session_path, "ReleaseDevice", (major, minor))
    }

    fn switch_to(&self, seat_path: &str, vt: u32) -> Result<(), LogindError> {
        let seat = self
            .conn
            .with_proxy(LOGIN, object_path(seat_path)?, TIMEOUT);
        seat.method_call::<(), _, _, _>(SEAT_IF, "SwitchTo", (vt,))?;
        Ok(())
    }

    fn subscribe(&self, session_path: &str, queue: EventQueue) -> Result<(), LogindError> {
        let path = object_path(session_path)?;

        // Signal callbacks only enqueue: the pause reply is the compositor's decision.
        let rule = MatchRule::new_signal(SESSION_IF, "PauseDevice")
            .with_sender(LOGIN)
            .with_path(path.clone());
        let pause_queue = queue.clone();
        self.conn.add_match(
            rule,
            move |(major, minor, kind): (u32, u32, String), _, _| {
                match PauseKind::from_signal(&kind) {
                    Some(kind) => pause_queue.push(Event::Pause { major, minor, kind }),
                    None => flamewm_api::diag_eprintln!(
                        "flamewm-wayland: unknown PauseDevice kind {kind}"
                    ),
                }
                true
            },
        )?;

        let rule = MatchRule::new_signal(SESSION_IF, "ResumeDevice")
            .with_sender(LOGIN)
            .with_path(path.clone());
        let resume_queue = queue.clone();
        self.conn
            .add_match(rule, move |(major, minor, fd): (u32, u32, DbusFd), _, _| {
                // SAFETY: dbus hands the descriptor over; from here the event owns it and the
                // compositor closes it.
                #[allow(unsafe_code)]
                let fd = unsafe { OwnedFd::from_raw_fd(fd.into_raw_fd()) };
                resume_queue.push(Event::Resume { major, minor, fd });
                true
            })?;

        let rule = MatchRule::new_signal(SESSION_IF, "Activate")
            .with_sender(LOGIN)
            .with_path(path);
        let activate_queue = queue;
        self.conn.add_match(rule, move |(), _, _| {
            activate_queue.push(Event::ActivateSession);
            true
        })?;
        Ok(())
    }

    fn subscribe_sleep(&self, queue: SleepQueue) -> Result<(), LogindError> {
        // `PrepareForSleep` is a manager signal, not a session one, so it has its own path and rule.
        let rule = MatchRule::new_signal(MANAGER_IF, "PrepareForSleep")
            .with_sender(LOGIN)
            .with_path(object_path(MANAGER_PATH)?);
        self.conn
            .add_match(rule, move |(starting,): (bool,), _, _| {
                let event = SleepEvent::from_signal(starting);
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: logind PrepareForSleep detail={event:?}"
                );
                queue.push(event);
                true
            })?;
        Ok(())
    }

    fn subscribe_session_lock(
        &self,
        session_path: &str,
        queue: SessionLockQueue,
    ) -> Result<(), LogindError> {
        SystemBus::subscribe_session_lock(self, session_path, queue)
    }

    fn inhibit_sleep(&self, who: &str, reason: &str) -> Result<OwnedFd, LogindError> {
        let manager = self.conn.with_proxy(LOGIN, MANAGER_PATH, TIMEOUT);
        let (fd,): (DbusFd,) =
            manager.method_call(MANAGER_IF, "Inhibit", ("sleep", who, reason, "delay"))?;
        // SAFETY: `into_raw_fd` gives up dbus's ownership, so the returned `OwnedFd` is the only owner;
        // dropping it releases the inhibitor.
        #[allow(unsafe_code)]
        let fd = unsafe { OwnedFd::from_raw_fd(fd.into_raw_fd()) };
        Ok(fd)
    }

    fn pump(&self) -> Result<(), LogindError> {
        // Drain everything libdbus already buffered: the fd only reports data the kernel holds.
        while self.conn.process(Duration::ZERO)? {}
        // A closed socket reads as "nothing to dispatch" on some libdbus builds, so a dead
        // connection is also detected here and not left to spin on a readable descriptor.
        if !self.conn.channel().is_connected() {
            return Err(LogindError::plain(
                "logind system bus connection closed".to_owned(),
            ));
        }
        // Write whatever is queued, without blocking: `Channel::flush` is `dbus_connection_flush`, which
        // waits until the socket drains and would stall the loop on a congested bus. A zero-timeout
        // `read_write` writes what the socket accepts now and leaves the rest to `wants_write`.
        if self.conn.channel().has_messages_to_send()
            && self
                .conn
                .channel()
                .read_write(Some(Duration::ZERO))
                .is_err()
        {
            return Err(LogindError::plain(
                "logind system bus connection closed".to_owned(),
            ));
        }
        Ok(())
    }

    fn wants_write(&self) -> bool {
        self.conn.channel().has_messages_to_send()
    }

    fn watch_fd(&self) -> Option<std::os::fd::RawFd> {
        Some(self.conn.channel().watch().fd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_message_expects_no_reply_and_targets_the_session() {
        let session = "/org/freedesktop/login1/session/_31";
        let msg = notify_message(session, "PauseDeviceComplete", (226u32, 0u32))
            .expect("valid session path");
        assert!(msg.get_no_reply());
        assert_eq!(
            msg.member().map(|member| member.to_string()).as_deref(),
            Some("PauseDeviceComplete")
        );
        assert_eq!(
            msg.interface().map(|iface| iface.to_string()).as_deref(),
            Some(SESSION_IF)
        );
        assert_eq!(
            msg.path().map(|path| path.to_string()).as_deref(),
            Some(session)
        );
    }

    #[test]
    fn notify_message_rejects_an_invalid_session_path() {
        let error = notify_message("not a path", "ReleaseControl", ())
            .expect_err("an object path must start with /");
        assert!(error.to_string().starts_with("invalid object path"));
    }

    #[test]
    fn object_path_accepts_logind_session_paths() {
        assert!(object_path("/org/freedesktop/login1/session/_3").is_ok());
        assert!(object_path("no-leading-slash").is_err());
    }

    #[test]
    fn session_lock_rules_match_the_session_lock_and_unlock_signals() {
        let session = "/org/freedesktop/login1/session/_31";
        let path = object_path(session).expect("valid session path");
        for (member, text) in [("Lock", "Lock"), ("Unlock", "Unlock")] {
            let rule = session_signal_rule(path.clone(), member);
            let text_rule = rule.match_str();
            assert!(text_rule.contains(&format!("interface='{SESSION_IF}'")));
            assert!(text_rule.contains(&format!("member='{text}'")));
            assert!(text_rule.contains(&format!("path='{session}'")));
        }
    }

    #[test]
    fn property_reads_get_the_short_budget_and_method_calls_keep_the_long_one() {
        assert_eq!(timeout_for(CallKind::Property), Duration::from_millis(1500));
        assert_eq!(timeout_for(CallKind::Method), Duration::from_secs(5));
        assert!(timeout_for(CallKind::Property) < timeout_for(CallKind::Method));
    }

    #[test]
    fn session_lock_event_names_map_to_the_matching_variant() {
        assert_eq!(
            SessionLockEvent::from_member("Lock"),
            Some(SessionLockEvent::Lock)
        );
        assert_eq!(
            SessionLockEvent::from_member("Unlock"),
            Some(SessionLockEvent::Unlock)
        );
        assert_eq!(SessionLockEvent::from_member("PauseDevice"), None);
    }
}
