use super::*;
use flamewm_api::clipboard::ClipboardRequest;
use flamewm_api::resource_status::StatusPublisher;
use flamewm_control_dbus::PendingSession;

/// Shared session-bus control link. `None` while the bus is unreachable or after it dropped.
pub(super) type ControlSlot = Rc<RefCell<Option<Rc<ControlServer>>>>;

pub(super) const BUS_RETRY_MIN: std::time::Duration = std::time::Duration::from_secs(1);
pub(super) const BUS_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(30);
/// A connect attempt that takes this long points at a hung bus, not a refused one.
pub(super) const SLOW_CONNECT_ATTEMPT: std::time::Duration = std::time::Duration::from_millis(250);

/// Capped exponential backoff for reconnecting an optional session-bus link.
pub(super) struct BusRetry {
    pub(super) next_at: Instant,
    pub(super) delay: std::time::Duration,
    /// When the live link was built. A link lost within `BUS_RETRY_MIN` of this is flapping.
    pub(super) connected_at: Option<Instant>,
}

impl BusRetry {
    pub(super) fn new() -> Self {
        Self {
            next_at: Instant::now(),
            delay: BUS_RETRY_MIN,
            connected_at: None,
        }
    }

    pub(super) fn due(&self, now: Instant) -> bool {
        now >= self.next_at
    }

    pub(super) fn reset(&mut self, now: Instant) {
        self.next_at = now;
        self.delay = BUS_RETRY_MIN;
    }

    pub(super) fn failed(&mut self, now: Instant) {
        self.next_at = now + self.delay;
        self.delay = (self.delay * 2).min(BUS_RETRY_MAX);
    }

    /// A live link was lost. One lost within `BUS_RETRY_MIN` of connecting is flapping and keeps
    /// backing off, so the delay grows across connect/drop cycles. A link that stayed up is
    /// rebuilt at once with the minimum delay.
    pub(super) fn lost(&mut self, now: Instant) {
        if let Some(at) = self.connected_at.take() {
            if now.saturating_duration_since(at) < BUS_RETRY_MIN {
                self.failed(now);
            } else {
                self.reset(now);
            }
        }
    }

    /// [`Self::failed`] for an attempt that started at `started` and blocked the reactor for
    /// `elapsed`. A slow attempt means the daemon is alive but unresponsive, and every retry stalls
    /// the WM again, so it waits the full cap instead of doubling toward it. The wait runs from the
    /// end of the attempt.
    pub(super) fn failed_after(&mut self, started: Instant, elapsed: std::time::Duration) {
        if elapsed >= SLOW_CONNECT_ATTEMPT {
            self.delay = BUS_RETRY_MAX;
        }
        self.failed(started + elapsed);
    }
}

pub(super) struct ControlLink {
    pub(super) slot: ControlSlot,
    pub(super) registration: Option<ControlRegistration>,
    pub(super) retry: BusRetry,
    /// The attempt in flight on a worker thread, while the link is down.
    pub(super) pending: Option<PendingControl>,
    /// Resource status source attached to every (re)connected server; `None` when the scheduler is off.
    pub(super) status: Option<StatusPublisher>,
}

/// One reconnect attempt. Its socket opens off the reactor thread; `started` marks when it began, so
/// the retry wait and the flap check measure the whole attempt.
pub(super) struct PendingControl {
    session: PendingSession,
    started: Instant,
}

pub(super) struct ControlRegistration {
    pub(super) fd: i32,
    pub(super) events: FdEvents,
    pub(super) token: RegistrationToken,
}

/// Bound on the name claim made on the reactor thread. A healthy daemon answers in milliseconds; a
/// slow one only delays the next backoff attempt instead of freezing the WM for the default 5 s.
const CONTROL_NAME_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// Starts one reconnect attempt on a worker thread. The worker wakes the reactor when it finishes, so
/// the result is adopted without polling. A failure to start is returned for the caller to schedule,
/// never a reason to stop the WM.
fn start_control_connect(reactor: &Rc<RefCell<Reactor>>) -> Result<PendingControl, String> {
    let started = Instant::now();
    let (reader, writer) = UnixStream::pair().map_err(|error| error.to_string())?;
    reader
        .set_nonblocking(true)
        .and_then(|()| writer.set_nonblocking(true))
        .map_err(|error| error.to_string())?;
    let session = PendingSession::start(CONTROL_NAME_TIMEOUT, move || {
        // A full pipe already holds a pending wake, so WouldBlock is the outcome that is wanted.
        let _ = (&writer).write(&[1]);
    })
    .map_err(|error| error.to_string())?;
    // One wake per attempt: the source reads it and leaves the reactor.
    let _wake = reactor
        .borrow_mut()
        .register_fd_with_source_action(reader, Interest::READ, |_, source, _| {
            let mut wake_buffer = [0_u8; 1];
            let _ = source.read(&mut wake_buffer);
            FdAction::Remove
        })
        .map_err(|error| error.to_string())?;
    Ok(PendingControl { session, started })
}

/// Finishes one reconnect attempt on the reactor thread. `started` is when the attempt began; a slow
/// attempt waits the full retry cap before the next one (see `failed_after`).
fn finish_control_session(
    retry: &mut BusRetry,
    started: Instant,
    result: flamewm_api::FlameResult<ControlServer>,
    status: Option<&StatusPublisher>,
) -> Option<Rc<ControlServer>> {
    match result {
        Ok(server) => {
            // The delay is not reset here: a link that drops again inside BUS_RETRY_MIN must keep
            // backing off. `BusRetry::lost` resets it once a link has stayed up. The stamp is the
            // moment the link was built. A connect that blocked for a second must not make a
            // prompt drop look stable.
            retry.connected_at = Some(Instant::now());
            let server = match status {
                Some(publisher) => {
                    // A fresh bus connection has published nothing, so the current verdict is due.
                    publisher.mark_changed();
                    server.with_resource_status(publisher.clone())
                }
                None => server,
            };
            let server = Rc::new(server);
            if let Err(error) = server.sync_resource_status() {
                eprintln!("flamewm: control D-Bus status publish failed: {error}");
            }
            Some(server)
        }
        Err(error) => {
            retry.failed_after(started, started.elapsed());
            eprintln!(
                "flamewm: control D-Bus unavailable, windows and keys stay active, retrying: {error}"
            );
            None
        }
    }
}

/// One non-blocking step of the reconnect: adopts a finished attempt, or starts the next one once its
/// backoff is due. Returns the live server when an attempt just succeeded.
fn advance_control_connect(
    reactor: &Rc<RefCell<Reactor>>,
    link: &mut ControlLink,
) -> Option<Rc<ControlServer>> {
    let now = Instant::now();
    // A link lost within BUS_RETRY_MIN of connecting is flapping and backs off (see `lost`).
    link.retry.lost(now);
    if let Some(pending) = link.pending.take() {
        return match pending.session.take() {
            None => {
                link.pending = Some(pending);
                None
            }
            Some(result) => finish_control_session(
                &mut link.retry,
                pending.started,
                result,
                link.status.as_ref(),
            ),
        };
    }
    if !link.retry.due(now) {
        return None;
    }
    match start_control_connect(reactor) {
        Ok(pending) => link.pending = Some(pending),
        Err(error) => {
            link.retry.failed(now);
            eprintln!("flamewm: control D-Bus connect did not start, retrying: {error}");
        }
    }
    None
}

/// How long until the reactor must run `refresh_control` again without a bus event: the backoff
/// deadline of a link that is down with no attempt in flight. `None` when the link is up, or an
/// attempt is running (its wake arrives on its own).
pub(super) fn control_retry_wait(link: &ControlLink, now: Instant) -> Option<std::time::Duration> {
    if link.pending.is_some() || link.slot.borrow().is_some() || link.retry.due(now) {
        return None;
    }
    Some(link.retry.next_at.saturating_duration_since(now))
}

/// Wakes the reactor when the runner stores a status change. One byte goes over a nonblocking
/// socket pair (the audio helper's wake shape); the callback re-emits the verdict on the current
/// link.
pub(super) fn register_status_wake(
    reactor: &Rc<RefCell<Reactor>>,
    slot: &ControlSlot,
    status: &StatusPublisher,
) -> Result<RegistrationToken, AnyError> {
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    writer.set_nonblocking(true)?;
    status.set_waker(move || {
        // A full pipe already holds a pending wake, so WouldBlock is the outcome that is wanted.
        let _ = (&writer).write(&[1]);
    });
    let slot = Rc::clone(slot);
    let token = reactor.borrow_mut().register_fd_with_source_action(
        reader,
        Interest::READ,
        move |_, source, _| {
            let mut wake_buffer = [0_u8; 128];
            loop {
                match source.read(&mut wake_buffer) {
                    Ok(0) => return FdAction::Remove,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => return FdAction::Remove,
                }
            }
            let server = slot.borrow().clone();
            if let Some(server) = server
                && let Err(error) = server.sync_resource_status()
            {
                eprintln!("flamewm: control D-Bus status emit failed, reconnecting: {error}");
                *slot.borrow_mut() = None;
            }
            FdAction::Continue
        },
    )?;
    Ok(token)
}

/// Drops the shared link after the bus closed it or a bus call failed. `refresh_control` rebuilds it
/// on the backoff schedule; a lost bus never stops the WM.
fn drop_control_link(slot: &ControlSlot, reason: impl std::fmt::Display) {
    eprintln!("flamewm: control D-Bus connection lost, reconnecting: {reason}");
    *slot.borrow_mut() = None;
}

/// Emits one control signal when the bus is connected. A failed write drops the link so the
/// backoff reconnects it; it never stops the WM.
pub(super) fn emit_control(control: &ControlSlot, signal: &ControlSignal) {
    with_control(control, |server| server.emit_signal(signal));
}

/// Owned counterpart of [`emit_control`]: the signal moves into the payload cache instead of being
/// deep-cloned there, for callers that already own their value.
pub(super) fn emit_control_owned(control: &ControlSlot, signal: ControlSignal) {
    with_control(control, |server| server.emit_signal_owned(signal));
}

fn with_control(
    control: &ControlSlot,
    emit: impl FnOnce(&ControlServer) -> flamewm_api::FlameResult<()>,
) {
    let server = control.borrow().clone();
    let Some(server) = server else {
        return;
    };
    if let Err(error) = emit(&server) {
        eprintln!("flamewm: control D-Bus emit failed, reconnecting: {error}");
        *control.borrow_mut() = None;
    }
}

/// Applies the clipboard-history requests the control bus queued during `on_ready`, through the keeper,
/// oldest first. A failed request is reported once; the shell lists the history again on its next request.
fn apply_clipboard_request(host: &mut PlatformHost<X11Desktop>) {
    while let Some(request) = host.take_clipboard_request() {
        let result = match request {
            ClipboardRequest::Select(id) => flamewm_clipboard::select_history(None, id),
            ClipboardRequest::Remove(id) => flamewm_clipboard::remove_history(None, id),
            ClipboardRequest::Clear => flamewm_clipboard::clear_history(None),
        };
        if let Err(error) = result {
            eprintln!("flamewm: clipboard history request failed: {error}");
        }
    }
}

pub(super) fn register_control(
    reactor: &Rc<RefCell<Reactor>>,
    server: &Rc<ControlServer>,
    slot: &ControlSlot,
    host: &Rc<RefCell<Option<PlatformHost<X11Desktop>>>>,
    now_ms: &Rc<Cell<u64>>,
    settings_observer: &SharedSettingsObserver,
) -> Result<ControlRegistration, AnyError> {
    let watch = server.watch();
    let server = Rc::clone(server);
    let slot = Rc::clone(slot);
    let host = Rc::clone(host);
    let now_ms = Rc::clone(now_ms);
    let settings_observer = Rc::clone(settings_observer);
    // Generation of the settings this registration last pushed to the observer. A new registration
    // starts unset, so its first readiness turn publishes the current settings once.
    let settings_published = Cell::new(None::<u64>);
    let token = reactor.borrow_mut().register_raw_fd_with_action(
        watch.fd,
        interest_for(watch.events),
        move |_, readiness| {
            // libdbus can close the socket without an error, so liveness is read from the
            // connection itself. A hangup is not acted on before the read: it arrives with the
            // peer's last bytes still unread. `on_ready` consumes them, and the check after it
            // drops the link once libdbus has seen EOF.
            if !server.is_connected() {
                drop_control_link(&slot, "connection closed");
                return FdAction::Remove;
            }
            if !(readiness.readable || readiness.writable) {
                return FdAction::Continue;
            }
            let mut host = host.borrow_mut();
            let Some(host) = host.as_mut() else {
                // Nothing can read the bus without the host, so a hangup would repeat every turn.
                if readiness.hangup {
                    drop_control_link(&slot, "connection closed");
                    return FdAction::Remove;
                }
                return FdAction::Continue;
            };
            // Revisions detect a change without copying the snapshots; each one is cloned only when it moved.
            let panels_before = host.panels_revision();
            let displays_before = host.displays_revision();
            // The host checks a select request against the list it holds, so the list is current first.
            host.set_clipboard_history(flamewm_clipboard::history_snapshot());
            if let Err(error) = server.on_ready(host, now_ms.get()) {
                drop_control_link(&slot, error);
                return FdAction::Remove;
            }
            apply_clipboard_request(host);
            if flamewm_x11_desktop::session_logout_requested() {
                server.flush_before_logout();
            }
            if !server.is_connected() {
                drop_control_link(&slot, "connection closed");
                return FdAction::Remove;
            }
            // Settings are pushed only when their generation moved since this registration last published,
            // so an idle turn neither copies the snapshot nor re-applies the same values.
            let settings_generation = host.settings_generation();
            if settings_published.get() != Some(settings_generation) {
                publish_settings_snapshot(&settings_observer, &host.settings_snapshot());
                settings_published.set(Some(settings_generation));
            }
            // Displays first so the shell's display snapshot is current before panel geometry lands.
            let mut signals = Vec::new();
            if host.displays_revision() != displays_before
                && let Some(snapshot) = host.cached_display_snapshot()
            {
                signals.push(ControlSignal::DisplaysSnapshotChanged { snapshot });
            }
            if host.panels_revision() != panels_before {
                signals.push(ControlSignal::PanelsSnapshotChanged {
                    snapshot: host.panels_snapshot(),
                });
            }
            for signal in signals {
                emit_control_owned(&slot, signal);
            }
            FdAction::Continue
        },
    )?;
    Ok(ControlRegistration {
        fd: watch.fd,
        events: watch.events,
        token,
    })
}

/// Keeps the control link current each turn: drops a stale registration, reconnects a missing
/// link once its backoff is due, and re-registers when the bus fd changes.
pub(super) fn refresh_control(
    reactor: &Rc<RefCell<Reactor>>,
    link: &mut ControlLink,
    host: &Rc<RefCell<Option<PlatformHost<X11Desktop>>>>,
    now_ms: &Rc<Cell<u64>>,
    settings_observer: &SharedSettingsObserver,
) -> Result<(), AnyError> {
    let mut server = link.slot.borrow().clone();
    if server.as_ref().is_some_and(|live| !live.is_connected()) {
        // The bus closed without the reactor reporting it; drop the link so it is rebuilt below.
        drop_control_link(&link.slot, "connection closed");
        server = None;
    }
    if server.is_none() {
        if let Some(registration) = link.registration.take() {
            // The callback may already have removed it when the bus closed; a stale token is ignored.
            let _ = reactor.borrow_mut().remove(registration.token);
        }
        server = advance_control_connect(reactor, link);
        if server.is_some() {
            eprintln!("flamewm: control D-Bus connected");
        }
        (*link.slot.borrow_mut()).clone_from(&server);
    }
    let Some(server) = server else {
        return Ok(());
    };
    let watch = server.watch();
    if let Some(registration) = link.registration.take() {
        if watch.fd == registration.fd && watch.events == registration.events {
            link.registration = Some(registration);
            return Ok(());
        }
        reactor.borrow_mut().remove(registration.token)?;
    }
    link.registration = Some(register_control(
        reactor,
        &server,
        &link.slot,
        host,
        now_ms,
        settings_observer,
    )?);
    Ok(())
}
