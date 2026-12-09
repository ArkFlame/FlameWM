use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::time::Duration;

use dbus::arg::OwnedFd as DbusFd;
use dbus::blocking::Connection;
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::channel::{BusType, Channel};
use dbus::message::MatchRule;

use super::{Bus, Event, EventQueue, LogindError, PauseKind, SleepEvent, SleepQueue};

pub(super) const LOGIN: &str = "org.freedesktop.login1";
pub(super) const MANAGER_PATH: &str = "/org/freedesktop/login1";
pub(super) const MANAGER_IF: &str = "org.freedesktop.login1.Manager";
pub(super) const SESSION_IF: &str = "org.freedesktop.login1.Session";
pub(super) const SEAT_IF: &str = "org.freedesktop.login1.Seat";
pub(super) const TIMEOUT: Duration = Duration::from_secs(5);

/// The system-bus implementation of [`Bus`].
pub(super) struct SystemBus {
    pub(super) conn: Connection,
}

pub(super) fn object_path(path: &str) -> Result<dbus::Path<'static>, LogindError> {
    dbus::Path::new(path)
        .map(dbus::Path::into_static)
        .map_err(|error| LogindError::plain(format!("invalid object path {path}: {error}")))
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
    ) -> Result<R, LogindError> {
        let session = self
            .conn
            .with_proxy(LOGIN, object_path(session_path)?, TIMEOUT);
        Ok(session.get(SESSION_IF, property)?)
    }

    pub(super) fn session_call<A: dbus::arg::AppendAll>(
        &self,
        session_path: &str,
        method: &str,
        args: A,
    ) -> Result<(), LogindError> {
        let session = self
            .conn
            .with_proxy(LOGIN, object_path(session_path)?, TIMEOUT);
        session.method_call::<(), _, _, _>(SESSION_IF, method, args)?;
        Ok(())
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
            self.session_property(session_path, "Seat")?;
        Ok((name, path.to_string()))
    }

    fn session_uid(&self, session_path: &str) -> Result<u32, LogindError> {
        let (uid, _path): (u32, dbus::Path<'static>) =
            self.session_property(session_path, "User")?;
        Ok(uid)
    }

    fn session_class(&self, session_path: &str) -> Result<String, LogindError> {
        self.session_property(session_path, "Class")
    }

    fn session_active(&self, session_path: &str) -> Result<bool, LogindError> {
        self.session_property(session_path, "Active")
    }

    fn take_control(&self, session_path: &str) -> Result<(), LogindError> {
        self.session_call(session_path, "TakeControl", (false,))
    }

    fn release_control(&self, session_path: &str) -> Result<(), LogindError> {
        self.session_call(session_path, "ReleaseControl", ())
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
        self.session_call(session_path, "PauseDeviceComplete", (major, minor))
    }

    fn take_device(
        &self,
        session_path: &str,
        major: u32,
        minor: u32,
    ) -> Result<(OwnedFd, bool), LogindError> {
        let session = self
            .conn
            .with_proxy(LOGIN, object_path(session_path)?, TIMEOUT);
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
        self.session_call(session_path, "ReleaseDevice", (major, minor))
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
                    None => eprintln!("flamewm-wayland: unknown PauseDevice kind {kind}"),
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
                eprintln!("flamewm-wayland: logind PrepareForSleep detail={event:?}");
                queue.push(event);
                true
            })?;
        Ok(())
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
        // Flush anything queued for sending; blocking calls flush themselves, this covers the rest.
        self.conn.channel().flush();
        Ok(())
    }

    fn wants_write(&self) -> bool {
        self.conn.channel().has_messages_to_send()
    }

    fn watch_fd(&self) -> Option<std::os::fd::RawFd> {
        Some(self.conn.channel().watch().fd)
    }
}
