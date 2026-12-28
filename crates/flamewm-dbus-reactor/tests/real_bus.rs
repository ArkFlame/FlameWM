//! Real-IPC tests for the reactor against an isolated `dbus-daemon --session`.
//!
//! Nothing here is mocked: the daemon, the sockets, `poll(2)` on the fd the reactor hands out, and
//! the message exchange are the production paths. `dbus-daemon` must be installed; a missing daemon
//! fails the test instead of skipping it, so a green run always means the bus was exercised.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use dbus::strings::ErrorName;
use flamewm_api::ports::FdEvents;
use flamewm_dbus_reactor::{BusPump, Message, MessageDisposition, MessageType};
use flamewm_integrations_core::dispatcher::MAX_DISPATCH_PER_TURN;
use flamewm_reactor::BorrowedRawFd;
use rustix::event::{PollFd, PollFlags};
use rustix::time::Timespec;

/// Bound on poll rounds per exchange. Every round blocks in `poll(2)`, so a healthy exchange
/// finishes in one or two rounds; the bound only stops a broken bus from hanging the suite.
const ROUNDS: usize = 4000;
const POLL_TIMEOUT: Duration = Duration::from_secs(2);
const ECHO_NAME: &str = "org.flamewm.test.Echo";
const ECHO_PATH: &str = "/org/flamewm/test/Echo";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
/// `RequestName` flags and reply codes from the D-Bus specification.
const ALLOW_REPLACEMENT: u32 = 0x1;
const REPLACE_EXISTING: u32 = 0x2;
const DO_NOT_QUEUE: u32 = 0x4;
const PRIMARY_OWNER: u32 = 1;

struct Daemon {
    child: Child,
    _stdout: BufReader<ChildStdout>,
    address: String,
}

/// The default-context policy of `/usr/share/dbus-1/system.conf`, copied for a private daemon. The
/// session default allows method calls to every destination, this connection included, so only this
/// policy shows a method-call wake being refused. Signals stay allowed under it.
fn system_policy_config(tmpdir: &str) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>system</type>
  <auth>EXTERNAL</auth>
  <listen>unix:tmpdir={tmpdir}</listen>
  <policy context="default">
    <allow user="*"/>
    <deny own="*"/>
    <deny send_type="method_call"/>
    <allow send_type="signal"/>
    <allow send_requested_reply="true" send_type="method_return"/>
    <allow send_requested_reply="true" send_type="error"/>
    <allow receive_type="method_call"/>
    <allow receive_type="method_return"/>
    <allow receive_type="error"/>
    <allow receive_type="signal"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Introspectable"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Properties"/>
    <allow send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus.Containers1"/>
  </policy>
</busconfig>
"#
    )
}

impl Daemon {
    fn start() -> Self {
        Self::spawn(&["--session"])
    }

    /// A private daemon under [`system_policy_config`]. The config file lives in the test target
    /// directory, which cargo owns and cleans.
    fn start_system_policy() -> Self {
        static CONFIGS: AtomicUsize = AtomicUsize::new(0);
        let tmpdir = env!("CARGO_TARGET_TMPDIR");
        let config = Path::new(tmpdir).join(format!(
            "system-policy-{}-{}.conf",
            std::process::id(),
            CONFIGS.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&config, system_policy_config(tmpdir)).expect("write system-policy config");
        let flag = format!("--config-file={}", config.display());
        Self::spawn(&[flag.as_str()])
    }

    fn spawn(selection: &[&str]) -> Self {
        let mut child = Command::new("dbus-daemon")
            .args(selection)
            .args(["--nofork", "--print-address"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon must be installed for the real-bus tests");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut address = String::new();
        stdout
            .read_line(&mut address)
            .expect("dbus-daemon prints its address");
        Self {
            child,
            _stdout: stdout,
            address: address.trim().to_owned(),
        }
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Blocks in `poll(2)` on each pump's bus fd for up to `POLL_TIMEOUT` and returns per-pump readiness.
/// A timeout panics: every exchange here is expected to make progress, so silence is a failure.
/// `POLLNVAL` also panics: it means the fd the reactor handed out is not an open descriptor.
fn poll_pumps(pumps: &[&BusPump]) -> Vec<bool> {
    let watches: Vec<(BorrowedRawFd, PollFlags)> = pumps
        .iter()
        .map(|pump| {
            let watch = pump.watch().expect("a live pump has a watch");
            let mut events = PollFlags::empty();
            if watch.events.contains(FdEvents::READABLE) {
                events |= PollFlags::IN;
            }
            if watch.events.contains(FdEvents::WRITABLE) {
                events |= PollFlags::OUT;
            }
            (BorrowedRawFd(watch.fd), events)
        })
        .collect();
    let mut polls: Vec<PollFd<'_>> = watches
        .iter()
        .map(|(fd, events)| PollFd::new(fd, *events))
        .collect();
    let timeout = Timespec {
        tv_sec: POLL_TIMEOUT.as_secs().try_into().expect("timeout fits"),
        tv_nsec: 0,
    };
    let ready = rustix::event::poll(&mut polls, Some(&timeout)).expect("poll(2)");
    assert!(ready > 0, "no bus fd became ready within {POLL_TIMEOUT:?}");
    polls
        .iter()
        .zip(&watches)
        .map(|(poll, (fd, _))| {
            let revents = poll.revents();
            assert!(
                !revents.contains(PollFlags::NVAL),
                "bus fd {} is not open",
                fd.0
            );
            revents.intersects(PollFlags::IN | PollFlags::OUT | PollFlags::ERR | PollFlags::HUP)
        })
        .collect()
}

fn member_is(message: &Message, name: &str) -> bool {
    message.member().is_some_and(|member| &*member == name)
}

/// Echo service: returns the string argument, or an error reply when the argument has another type.
/// Any other member is `Unhandled`, so the pump's default reply path answers it.
fn echo(message: &Message) -> MessageDisposition {
    if message.msg_type() != MessageType::MethodCall || !member_is(message, "Echo") {
        return MessageDisposition::Unhandled;
    }
    if let Ok(text) = message.read1::<String>() {
        MessageDisposition::Reply(message.method_return().append1(text))
    } else {
        let name = ErrorName::new("org.flamewm.test.Malformed").expect("valid error name");
        MessageDisposition::Reply(message.error(&name, c"argument is not a string"))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Return(String),
    Error,
    Malformed,
}

/// Sends `call` from `client`, then drives both pumps until the reply with its serial arrives.
/// `serve` handles what the server receives; the client side only records the reply.
fn exchange(
    server: &BusPump,
    client: &BusPump,
    call: Message,
    serve: &mut dyn FnMut(&Message) -> MessageDisposition,
) -> Answer {
    let serial = client.send(call).expect("client queues the call");
    let mut answer = None;
    for _ in 0..ROUNDS {
        let ready = poll_pumps(&[server, client]);
        if ready[0] {
            server
                .on_ready(|message| serve(message))
                .expect("server dispatch");
        }
        if ready[1] {
            client
                .on_ready(|message| {
                    if message.get_reply_serial() == Some(serial) && answer.is_none() {
                        answer = Some(match message.msg_type() {
                            MessageType::MethodReturn => message
                                .read1::<String>()
                                .map_or(Answer::Malformed, Answer::Return),
                            MessageType::Error => Answer::Error,
                            _ => Answer::Malformed,
                        });
                    }
                    MessageDisposition::Handled
                })
                .expect("client dispatch");
        }
        if answer.is_some() {
            break;
        }
    }
    answer.expect("no reply within the round bound")
}

fn echo_pair(daemon: &Daemon) -> (BusPump, BusPump) {
    let server = BusPump::connect_address(&daemon.address).expect("server connects");
    server
        .own_name(ECHO_NAME)
        .expect("server owns the echo name");
    let client = BusPump::connect_address(&daemon.address).expect("client connects");
    (server, client)
}

fn echo_call(text: &str) -> Message {
    Message::new_method_call(ECHO_NAME, ECHO_PATH, ECHO_NAME, "Echo")
        .expect("valid call")
        .append1(text)
}

#[test]
fn queued_reply_reaches_client_before_server_disconnects() {
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    let serial = client.send(echo_call("logout")).expect("queue call");
    client
        .flush_outgoing(Duration::from_secs(1))
        .expect("flush call");

    let mut handled = false;
    for _ in 0..ROUNDS {
        if poll_pumps(&[&server])[0] {
            server
                .on_ready(|message| {
                    if member_is(message, "Echo") {
                        handled = true;
                    }
                    echo(message)
                })
                .expect("dispatch call");
        }
        if handled {
            break;
        }
    }
    assert!(handled, "server received the call");
    assert!(
        server
            .flush_outgoing(Duration::from_secs(1))
            .expect("flush reply")
    );
    drop(server);

    let mut reply = None;
    for _ in 0..ROUNDS {
        if poll_pumps(&[&client])[0] {
            client
                .on_ready(|message| {
                    if message.get_reply_serial() == Some(serial) {
                        reply = Some(message.read1::<String>().expect("reply payload"));
                    }
                    MessageDisposition::Handled
                })
                .expect("dispatch reply");
        }
        if reply.is_some() {
            break;
        }
    }
    assert_eq!(reply.as_deref(), Some("logout"));
}

#[test]
fn outgoing_flush_is_bounded_when_private_bus_is_stalled() {
    let daemon = Daemon::start();
    let pump = BusPump::connect_address(&daemon.address).expect("client connects");
    let pid = daemon.child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-STOP", &pid])
            .status()
            .expect("stop private daemon")
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("daemon status");
        if status
            .lines()
            .any(|line| line.starts_with("State:") && line.contains("T (stopped)"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "daemon did not stop");
        std::thread::yield_now();
    }
    // Larger than the Unix socket buffer, so the stopped daemon cannot accept it all.
    let call = Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "NoSuchMethod")
        .expect("valid call")
        .append1(vec![0_u8; 8 * 1024 * 1024]);
    pump.send(call).expect("queue large call");
    let started = Instant::now();
    assert!(
        !pump
            .flush_outgoing(Duration::from_millis(40))
            .expect("bus remains connected")
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "flush exceeded its bound"
    );
    // The read/write pass cannot push the stalled bytes out either, so the backpressure flag is set.
    pump.on_ready(|_| MessageDisposition::Unhandled)
        .expect("bus remains connected");
    assert!(
        pump.outbound_blocked(),
        "a stalled bus leaves outbound bytes queued, which publishers must see"
    );
    // Daemon::drop kills and reaps this private process, including while stopped.
}

/// A watch is an error once the bus has closed the connection, and the quiet fallback never reports
/// readiness: the descriptor libdbus released must not be polled again.
#[test]
fn watch_errors_and_goes_quiet_once_the_bus_closes_the_connection() {
    let mut daemon = Daemon::start();
    let pump = BusPump::connect_address(&daemon.address).expect("connects");
    let live = pump.watch().expect("a live connection has a watch");
    daemon.kill();
    for _ in 0..ROUNDS {
        if !pump.is_connected() {
            break;
        }
        // Blocks until the closed socket reports readiness, so each round observes the hangup.
        let _ = pump.wait_ready(POLL_TIMEOUT);
    }
    assert!(!pump.is_connected(), "libdbus reports the closed bus");
    assert!(pump.watch().is_err(), "a closed connection has no watch");
    let quiet = pump.watch_or_quiet();
    assert_eq!(quiet.events, FdEvents::READABLE);
    assert_ne!(
        quiet.fd, live.fd,
        "the closed descriptor is never handed out"
    );
    assert_eq!(quiet.generation, 0, "the quiet fd belongs to no pump");
}

fn request_name(pump: &BusPump, name: &str, flags: u32) -> u32 {
    let call = Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "RequestName")
        .expect("valid call")
        .append2(name, flags);
    pump.send_with_reply(call, Duration::from_secs(5))
        .expect("RequestName round trip")
        .read1::<u32>()
        .expect("RequestName reply code")
}

/// Opens a plain socket to the daemon, bypassing the reactor, to send bytes the bus did not expect.
fn raw_stream(address: &str) -> UnixStream {
    let spec = address.strip_prefix("unix:").expect("unix transport");
    let field = |key: &str| {
        spec.split(',')
            .find_map(|pair| pair.strip_prefix(key))
            .map(str::to_owned)
    };
    if let Some(path) = field("path=") {
        return UnixStream::connect(path).expect("raw connect");
    }
    let name = field("abstract=").expect("path or abstract address");
    let addr = SocketAddr::from_abstract_name(name).expect("abstract name");
    UnixStream::connect_addr(&addr).expect("raw connect")
}

#[test]
fn fd_is_pollable_and_carries_a_round_trip() {
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    assert!(client.unique_name().is_some(), "client has a unique name");
    let answer = exchange(&server, &client, echo_call("hello"), &mut echo);
    assert_eq!(answer, Answer::Return("hello".to_owned()));
}

#[test]
fn large_legal_message_round_trips_intact() {
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    let payload = "x".repeat(1 << 20);
    let answer = exchange(&server, &client, echo_call(&payload), &mut echo);
    assert_eq!(answer, Answer::Return(payload));
}

#[test]
fn unknown_member_gets_a_bus_error_reply_not_a_panic() {
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    let call = Message::new_method_call(ECHO_NAME, ECHO_PATH, ECHO_NAME, "NoSuchMember")
        .expect("valid call");
    assert_eq!(exchange(&server, &client, call, &mut echo), Answer::Error);
}

#[test]
fn wrong_argument_type_gets_an_error_reply_not_a_panic() {
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    let call = Message::new_method_call(ECHO_NAME, ECHO_PATH, ECHO_NAME, "Echo")
        .expect("valid call")
        .append1(42_u32);
    assert_eq!(exchange(&server, &client, call, &mut echo), Answer::Error);
}

#[test]
fn blocking_call_keeps_the_remote_error_name() {
    let daemon = Daemon::start();
    let pump = BusPump::connect_address(&daemon.address).expect("connects");
    let call = Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "NoSuchMethod")
        .expect("valid call");
    let error = pump
        .call(call, Duration::from_secs(5))
        .expect_err("the daemon refuses an unknown method");
    assert_eq!(
        error.name(),
        Some("org.freedesktop.DBus.Error.UnknownMethod"),
        "callers that map service errors need the name"
    );
}

#[test]
fn bounded_dispatch_drains_a_queue_in_slices() {
    const QUEUED: usize = 100;
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    for _ in 0..QUEUED {
        let mut bump =
            Message::new_method_call(ECHO_NAME, ECHO_PATH, ECHO_NAME, "Bump").expect("valid call");
        bump.set_no_reply(true);
        client.send(bump).expect("queue bump");
    }
    // `handled` counts handler calls only; `visited` also includes the reactor's own wake messages.
    let mut handled = 0;
    let mut turns = 0;
    let mut largest_turn = 0;
    for _ in 0..ROUNDS {
        if handled == QUEUED {
            break;
        }
        let ready = poll_pumps(&[&server, &client]);
        if ready[1] {
            client
                .on_ready(|_| MessageDisposition::Unhandled)
                .expect("client flushes its queue");
        }
        if ready[0] {
            let visited = server
                .on_ready(|message| {
                    if member_is(message, "Bump") {
                        handled += 1;
                        MessageDisposition::Handled
                    } else {
                        MessageDisposition::Unhandled
                    }
                })
                .expect("server dispatch");
            assert!(
                visited <= MAX_DISPATCH_PER_TURN,
                "one turn visited {visited} messages, bound is {MAX_DISPATCH_PER_TURN}"
            );
            largest_turn = largest_turn.max(visited);
            turns += 1;
        }
    }
    assert_eq!(
        handled, QUEUED,
        "every queued message is eventually dispatched, none stranded in libdbus"
    );
    // Arrival is chunked by the socket, so a turn may see fewer than the bound. What is
    // deterministic is that no turn handles more than the bound, so at least ceil(n / bound) turns run.
    assert!(
        largest_turn > 0 && largest_turn <= MAX_DISPATCH_PER_TURN,
        "largest turn {largest_turn}"
    );
    assert!(
        turns >= QUEUED.div_ceil(MAX_DISPATCH_PER_TURN),
        "{QUEUED} messages in {turns} turns is not sliced by the bound"
    );
}

/// The post-call wake must reach our own pump as a signal and be consumed there. Before the wake was
/// a signal, the bus denied it on a default-policy bus and the denial came back as an `AccessDenied`
/// error the handler saw. The bus handles one connection's messages in order, so the first wake is
/// queued ahead of the second call's reply: any denial is already in the queue when the second call
/// returns.
#[test]
fn post_call_wake_is_consumed_without_reaching_the_handler() {
    let daemon = Daemon::start_system_policy();
    let pump = BusPump::connect_address(&daemon.address).expect("connects");
    // `watch()` makes the pump fd-driven, which is what arms the post-call wake.
    let _ = pump.watch();
    let get_id =
        || Message::new_method_call(DBUS_NAME, DBUS_PATH, DBUS_NAME, "GetId").expect("valid call");
    pump.call(get_id(), Duration::from_secs(5))
        .expect("first call");
    pump.call(get_id(), Duration::from_secs(5))
        .expect("second call");
    let mut errors = 0;
    pump.on_ready(|message| {
        if message.msg_type() == MessageType::Error {
            errors += 1;
        }
        MessageDisposition::Handled
    })
    .expect("dispatch queued messages");
    assert_eq!(errors, 0, "the reactor's own wake produced a bus error");
}

#[test]
fn bus_name_is_exclusive_and_loss_reaches_the_previous_owner() {
    let daemon = Daemon::start();
    let owner = BusPump::connect_address(&daemon.address).expect("owner connects");
    let rival = BusPump::connect_address(&daemon.address).expect("rival connects");
    let name = "org.flamewm.test.Lease";

    assert_eq!(
        request_name(&owner, name, ALLOW_REPLACEMENT | DO_NOT_QUEUE),
        PRIMARY_OWNER
    );
    assert!(
        rival.own_name(name).is_err(),
        "a second owner is refused while the name is held"
    );
    assert_eq!(
        request_name(&rival, name, REPLACE_EXISTING),
        PRIMARY_OWNER,
        "the replacing request takes the name"
    );

    let mut lost = false;
    for _ in 0..ROUNDS {
        if lost {
            break;
        }
        if poll_pumps(&[&owner])[0] {
            owner
                .on_ready(|message| {
                    if message.msg_type() == MessageType::Signal
                        && member_is(message, "NameLost")
                        && message.read1::<String>().is_ok_and(|n| n == name)
                    {
                        lost = true;
                    }
                    MessageDisposition::Handled
                })
                .expect("owner dispatch");
        }
    }
    assert!(lost, "the previous owner receives NameLost");
    assert!(
        owner.is_connected(),
        "losing a name does not drop the connection"
    );
}

#[test]
fn daemon_death_is_a_reported_error_not_a_panic() {
    let mut daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    daemon.kill();

    let mut failure = None;
    for _ in 0..ROUNDS {
        match server.on_ready(|_| MessageDisposition::Handled) {
            Ok(_) => {}
            Err(error) => {
                failure = Some(error.to_string());
                break;
            }
        }
    }
    let failure = failure.expect("a dead bus surfaces as an error from on_ready");
    assert!(failure.contains("D-Bus"), "error names the bus: {failure}");
    assert!(!server.is_connected(), "libdbus reports the peer gone");
    // Accessors must stay panic-free after the bus is gone; the fd they return is stale by then.
    let _ = server.watch();
    let _ = client.watch();
    assert!(
        BusPump::connect_address(&daemon.address).is_err(),
        "connecting to a dead daemon is an error"
    );
}

#[test]
fn malformed_bytes_from_an_unauthenticated_peer_do_not_break_the_pump() {
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    let mut raw = raw_stream(&daemon.address);
    raw.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    raw.write_all(b"\x00\xffNOT-AUTH garbage\r\nBEGIN\r\n\x01\x02")
        .expect("write garbage");
    // The daemon answers or drops the raw peer; either way the read ends and nothing panics.
    let mut reply = Vec::new();
    let _ = raw.read_to_end(&mut reply);
    assert_eq!(
        exchange(&server, &client, echo_call("after-garbage"), &mut echo),
        Answer::Return("after-garbage".to_owned()),
        "the reactor's own connections are unaffected by a malformed peer"
    );
}

#[test]
fn oversized_message_is_refused_without_panic_and_never_delivered() {
    let daemon = Daemon::start();
    let (server, client) = echo_pair(&daemon);
    // Above the bus's message size limit (128 MiB in libdbus). The daemon must refuse it.
    let huge = "x".repeat(130 * 1024 * 1024);
    let mut delivered = false;
    let mut refused = client.send(echo_call(&huge)).is_err();
    let mut serve_and_track = |message: &Message| {
        if member_is(message, "Echo")
            && message
                .read1::<String>()
                .is_ok_and(|text| text.len() == huge.len())
        {
            delivered = true;
        }
        echo(message)
    };
    for _ in 0..ROUNDS {
        if refused {
            break;
        }
        // A disconnected client's fd is stale; the refusal is the outcome, so stop polling it.
        if !client.is_connected() {
            refused = true;
            break;
        }
        let ready = poll_pumps(&[&server, &client]);
        if ready[0] {
            let _ = server.on_ready(|message| serve_and_track(message));
        }
        if ready[1] && client.on_ready(|_| MessageDisposition::Handled).is_err() {
            refused = true;
        }
    }
    drop(serve_and_track);
    assert!(
        refused,
        "the oversized send ends in a refusal or a dropped connection"
    );
    assert!(
        !delivered,
        "the oversized message never reaches the service"
    );
}
