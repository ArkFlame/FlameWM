//! Minimal greetd IPC client for the FlameDM greeter.
//!
//! Own implementation of the documented greetd wire protocol (u32 native-endian
//! length prefix + JSON body). It deliberately does NOT depend on the `greetd_ipc`
//! crate, which is GPL-3.0-only; linking it would force GPL-3.0 on the greeter.
//! Field and variant names were checked against greetd's `greetd_ipc/src/lib.rs`.

use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Upper bound on one frame. greetd messages are tiny; anything larger is hostile or broken.
pub const MAX_FRAME: usize = 64 * 1024;
/// Environment variable greetd sets for the greeter.
pub const SOCKET_ENV: &str = "GREETD_SOCK";
/// Most prompt replies one login may send. A broken greetd cannot keep the greeter looping.
pub const MAX_AUTH_ROUNDS: usize = 8;
/// Longest greetd error text shown to the user, in characters.
const MAX_ERROR_CHARS: usize = 200;
/// Read and write timeout for each greetd exchange of a login. It covers the longest wait for a PAM
/// stack's next prompt or its verdict, so a legitimately slow stack is not cut short. The greeter
/// stops waiting for the login at the same length.
pub const AUTH_ROUND_TIMEOUT: Duration = Duration::from_secs(60);
/// Read and write timeout for cleanup: the cancel after a failed login and the release on a fresh
/// connection. A healthy greetd answers in milliseconds, and a hung one gains nothing from waiting.
pub const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest wait for greetd to take a new connection. A connect only waits when greetd's listen
/// backlog is full, which a healthy greetd never leaves for long.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// First and longest pause between connect attempts while the backlog is full.
const CONNECT_BACKOFF_MIN: Duration = Duration::from_millis(1);
const CONNECT_BACKOFF_MAX: Duration = Duration::from_millis(50);

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request<'a> {
    CreateSession {
        username: &'a str,
    },
    PostAuthMessageResponse {
        response: Option<&'a str>,
    },
    StartSession {
        cmd: &'a [String],
        env: &'a [String],
    },
    CancelSession,
}

#[derive(Deserialize, Debug, PartialEq, Eq, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Success,
    Error {
        error_type: ErrorType,
        description: String,
    },
    AuthMessage {
        auth_message_type: AuthMessageType,
        auth_message: String,
    },
}

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum ErrorType {
    Error,
    AuthError,
}

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum AuthMessageType {
    Visible,
    Secret,
    Info,
    Error,
}

/// Writes one request. The serialized body can contain a password, so it is wiped
/// before returning. The caller owns the password buffer and must wipe it too.
pub fn write_request<W: Write>(w: &mut W, req: &Request<'_>) -> io::Result<()> {
    let mut body = serde_json::to_vec(req).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME {
        body.fill(0);
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "greetd frame too large",
        ));
    }
    let len = (body.len() as u32).to_ne_bytes();
    let result = w.write_all(&len).and_then(|()| w.write_all(&body));
    body.fill(0);
    result
}

/// Reads one response frame.
pub fn read_response<R: Read>(r: &mut R) -> io::Result<Response> {
    let mut len_bytes = [0u8; 4];
    r.read_exact(&mut len_bytes)?;
    let len = u32::from_ne_bytes(len_bytes) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "greetd frame too large",
        ));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let parsed =
        serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
    body.fill(0);
    parsed
}

/// Supplies the answers to greetd's prompts. `answer` is asked for `Visible` and `Secret` prompts
/// only; `None` cancels the login. Info and error messages never get a reply.
pub trait AuthResponder {
    fn answer(&mut self, kind: AuthMessageType, prompt: &str) -> Option<&str>;
}

/// Why a login did not start a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginError {
    /// greetd refused. `AuthError` means a wrong answer; the caller may retry from the start.
    Greetd {
        error_type: ErrorType,
        description: String,
    },
    /// The responder declined to answer a prompt.
    Cancelled,
    /// greetd kept asking past [`MAX_AUTH_ROUNDS`].
    TooManyPrompts,
    /// Socket failure, an oversized frame, or a reply the protocol does not allow here.
    Protocol(String),
}

impl std::fmt::Display for LoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Greetd { description, .. } => f.write_str(description),
            Self::Cancelled => f.write_str("login cancelled"),
            Self::TooManyPrompts => f.write_str("greetd asked too many questions"),
            Self::Protocol(message) => write!(f, "greetd protocol: {message}"),
        }
    }
}

impl std::error::Error for LoginError {}

/// The greetd socket named by `GREETD_SOCK`, or `None` when greetd did not start this process.
pub fn socket_path_from_env() -> Option<PathBuf> {
    std::env::var_os(SOCKET_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Connects to greetd, waiting at most [`CONNECT_TIMEOUT`], then bounds every read and write by
/// [`AUTH_ROUND_TIMEOUT`]. A stalled greetd becomes an error the caller can show, so the greeter never
/// waits without limit.
pub fn connect(path: &Path) -> io::Result<UnixStream> {
    let mut stream = open(path, CONNECT_TIMEOUT)?;
    stream.set_deadline(AUTH_ROUND_TIMEOUT)?;
    Ok(stream)
}

/// Opens a blocking stream to a Unix socket without blocking inside `connect`.
///
/// The socket is non-blocking while connecting. A full listen backlog returns `EAGAIN` at once, so
/// this retries with a short, growing pause until `timeout` has passed, then returns `TimedOut`.
/// The returned stream is blocking and has no deadlines set; the caller chooses them.
fn open(path: &Path, timeout: Duration) -> io::Result<UnixStream> {
    let address = SocketAddrUnix::new(path)?;
    let fd = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    let started = Instant::now();
    let mut pause = CONNECT_BACKOFF_MIN;
    loop {
        match rustix::net::connect(&fd, &address) {
            Ok(()) => break,
            Err(err) if is_transient_connect_error(err) => {
                let elapsed = started.elapsed();
                if elapsed >= timeout {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "greetd did not accept the connection in time",
                    ));
                }
                std::thread::sleep(pause.min(timeout - elapsed));
                pause = (pause * 2).min(CONNECT_BACKOFF_MAX);
            }
            Err(err) => return Err(err.into()),
        }
    }
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

/// Errors that mean "try again": the listen backlog is full, the connect is still in progress, or a
/// signal interrupted it.
fn is_transient_connect_error(err: Errno) -> bool {
    err == Errno::AGAIN || err == Errno::INTR || err == Errno::INPROGRESS
}

/// A greetd stream whose read and write deadlines can be changed, so cleanup runs on a shorter one.
pub trait Deadlines {
    fn set_deadline(&mut self, timeout: Duration) -> io::Result<()>;
}

impl Deadlines for UnixStream {
    fn set_deadline(&mut self, timeout: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(timeout))?;
        self.set_write_timeout(Some(timeout))
    }
}

/// Runs greetd's login flow: `create_session`, prompt replies, then `start_session`.
///
/// `Ok(())` means greetd accepted `start_session`; the greeter should then exit 0. Every failure
/// after the `create_session` request is sent, whatever its cause, ends with one best-effort
/// `cancel_session` on the same stream, sent under [`CLEANUP_TIMEOUT`]. After a `Protocol` error
/// that stream may be out of step, so the caller may send one more cancel on a fresh connection with
/// [`release`]. No other cancel is needed for the same login.
pub fn login<S: Read + Write + Deadlines, R: AuthResponder>(
    stream: &mut S,
    username: &str,
    cmd: &[String],
    env: &[String],
    responder: &mut R,
) -> Result<(), LoginError> {
    let result = run_login(stream, username, cmd, env, responder);
    if result.is_err() {
        // A hung greetd must not hold a retry for a full read timeout.
        let _ = stream.set_deadline(CLEANUP_TIMEOUT);
        cancel(stream);
    }
    result
}

/// The login steps without the cancel: [`login`] sends it on any failure.
fn run_login<S: Read + Write, R: AuthResponder>(
    stream: &mut S,
    username: &str,
    cmd: &[String],
    env: &[String],
    responder: &mut R,
) -> Result<(), LoginError> {
    let mut reply = exchange(stream, &Request::CreateSession { username })?;
    // Prompt replies sent so far. The reply to the last allowed one is still read, so a login that
    // greetd finishes on that round starts; only a prompt past the limit is refused unanswered.
    let mut rounds = 0;
    loop {
        match reply {
            Response::Success => return start(stream, cmd, env),
            Response::Error {
                error_type,
                description,
            } => return Err(refused(error_type, &description)),
            Response::AuthMessage {
                auth_message_type,
                auth_message,
            } => {
                if rounds == MAX_AUTH_ROUNDS {
                    return Err(LoginError::TooManyPrompts);
                }
                rounds += 1;
                let answer = match auth_message_type {
                    AuthMessageType::Visible | AuthMessageType::Secret => {
                        match responder.answer(auth_message_type, &auth_message) {
                            Some(text) => Some(text),
                            None => return Err(LoginError::Cancelled),
                        }
                    }
                    AuthMessageType::Info | AuthMessageType::Error => None,
                };
                let request = Request::PostAuthMessageResponse { response: answer };
                reply = exchange(stream, &request)?;
            }
        }
    }
}

fn start<S: Read + Write>(
    stream: &mut S,
    cmd: &[String],
    env: &[String],
) -> Result<(), LoginError> {
    match exchange(stream, &Request::StartSession { cmd, env })? {
        Response::Success => Ok(()),
        Response::Error {
            error_type,
            description,
        } => Err(refused(error_type, &description)),
        Response::AuthMessage { .. } => Err(LoginError::Protocol(
            "auth message after start_session".into(),
        )),
    }
}

/// The greetd refusal for the caller to show. [`login`] sends the `cancel_session`.
fn refused(error_type: ErrorType, description: &str) -> LoginError {
    LoginError::Greetd {
        error_type,
        description: description
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_ERROR_CHARS)
            .collect(),
    }
}

/// Best effort. greetd answers success when nothing is configuring, so a cancel that finds nothing
/// to cancel is harmless; the reply is discarded.
fn cancel<S: Read + Write>(stream: &mut S) {
    let _ = exchange(stream, &Request::CancelSession);
}

/// Sends `cancel_session` on a fresh connection, under [`CLEANUP_TIMEOUT`]. greetd cancels a client's
/// pending session only when reading or writing that client's connection fails. A clean disconnect
/// between requests (EOF) cancels nothing. So a login that leaves its session configured keeps it
/// until someone cancels, and every later `create_session` is refused. The greeter calls this at
/// startup and after a login whose own stream failed. An error means greetd did not confirm the
/// cancel, so the caller may ignore it. The connect and the reply each wait at most
/// [`CLEANUP_TIMEOUT`].
pub fn release(path: &Path) -> io::Result<()> {
    release_within(path, CLEANUP_TIMEOUT)
}

fn release_within(path: &Path, timeout: Duration) -> io::Result<()> {
    let mut stream = open(path, timeout)?;
    stream.set_deadline(timeout)?;
    write_request(&mut stream, &Request::CancelSession)?;
    read_response(&mut stream).map(|_| ())
}

fn exchange<S: Read + Write>(
    stream: &mut S,
    request: &Request<'_>,
) -> Result<Response, LoginError> {
    write_request(stream, request).map_err(protocol_error)?;
    read_response(stream).map_err(protocol_error)
}

/// Turns a socket failure into a protocol error. A deadline that passed is named as such, so the
/// greeter can tell the user greetd stopped answering rather than showing a raw OS message.
fn protocol_error(err: io::Error) -> LoginError {
    match err.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            LoginError::Protocol("greetd did not answer in time".into())
        }
        _ => LoginError::Protocol(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_frame_has_native_length_prefix() {
        let mut out = Vec::new();
        write_request(&mut out, &Request::CreateSession { username: "alice" }).unwrap();
        let len = u32::from_ne_bytes(out[..4].try_into().unwrap()) as usize;
        assert_eq!(len, out.len() - 4);
        assert_eq!(
            &out[4..],
            br#"{"type":"create_session","username":"alice"}"#
        );
    }

    #[test]
    fn start_session_serializes_argv_and_env() {
        let cmd = vec!["/usr/bin/true".to_string()];
        let env = vec!["XDG_SESSION_TYPE=wayland".to_string()];
        let mut out = Vec::new();
        write_request(
            &mut out,
            &Request::StartSession {
                cmd: &cmd,
                env: &env,
            },
        )
        .unwrap();
        let body = String::from_utf8(out[4..].to_vec()).unwrap();
        assert!(body.contains(r#""type":"start_session""#));
        assert!(body.contains(r#""cmd":["/usr/bin/true"]"#));
    }

    #[test]
    fn reads_auth_message_and_rejects_unknown_type() {
        let body =
            br#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#;
        let mut frame = (body.len() as u32).to_ne_bytes().to_vec();
        frame.extend_from_slice(body);
        let got = read_response(&mut frame.as_slice()).unwrap();
        assert_eq!(
            got,
            Response::AuthMessage {
                auth_message_type: AuthMessageType::Secret,
                auth_message: "Password:".into()
            }
        );
        // Valid JSON but not a known response type: must be rejected, not guessed.
        let unknown = [7u8, 0, 0, 0, b'{', b'"', b'x', b'"', b':', b'1', b'}'];
        assert!(read_response(&mut &unknown[..]).is_err());
    }

    /// Serves prepared reply bytes, then fails every read like a stalled or closed socket. Records
    /// every byte the client writes.
    struct ScriptedStream {
        replies: io::Cursor<Vec<u8>>,
        written: Vec<u8>,
    }

    impl Read for ScriptedStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.replies.position() as usize >= self.replies.get_ref().len() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "no reply"));
            }
            self.replies.read(buf)
        }
    }

    impl Write for ScriptedStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Deadlines for ScriptedStream {
        fn set_deadline(&mut self, _timeout: Duration) -> io::Result<()> {
            Ok(())
        }
    }

    struct FixedAnswer;

    impl AuthResponder for FixedAnswer {
        fn answer(&mut self, _kind: AuthMessageType, _prompt: &str) -> Option<&str> {
            Some("pw")
        }
    }

    #[test]
    fn a_socket_failure_after_a_prompt_still_sends_cancel_session() {
        let body =
            br#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#;
        let mut replies = (body.len() as u32).to_ne_bytes().to_vec();
        replies.extend_from_slice(body);
        let mut stream = ScriptedStream {
            replies: io::Cursor::new(replies),
            written: Vec::new(),
        };
        let result = login(&mut stream, "alice", &[], &[], &mut FixedAnswer);
        assert!(
            matches!(result, Err(LoginError::Protocol(_))),
            "a failed exchange must surface as a protocol error"
        );
        let written = String::from_utf8_lossy(&stream.written);
        assert!(
            written.contains("post_auth_message_response"),
            "the prompt reply was sent"
        );
        assert_eq!(
            written.matches("cancel_session").count(),
            1,
            "a failed login cancels greetd's pending session once, even on a broken stream"
        );
    }

    #[test]
    fn a_refused_create_session_sends_cancel_session() {
        let body = br#"{"type":"error","error_type":"auth_error","description":"denied"}"#;
        let mut replies = (body.len() as u32).to_ne_bytes().to_vec();
        replies.extend_from_slice(body);
        let mut stream = ScriptedStream {
            replies: io::Cursor::new(replies),
            written: Vec::new(),
        };
        let result = login(&mut stream, "alice", &[], &[], &mut FixedAnswer);
        assert!(matches!(
            result,
            Err(LoginError::Greetd {
                error_type: ErrorType::AuthError,
                ..
            })
        ));
        assert_eq!(
            String::from_utf8_lossy(&stream.written)
                .matches("cancel_session")
                .count(),
            1,
            "a refused login cancels greetd's pending session exactly once"
        );
    }

    #[test]
    fn a_successful_login_sends_no_cancel_session() {
        let success = br#"{"type":"success"}"#;
        let mut replies = Vec::new();
        for _ in 0..2 {
            replies.extend_from_slice(&(success.len() as u32).to_ne_bytes());
            replies.extend_from_slice(success);
        }
        let mut stream = ScriptedStream {
            replies: io::Cursor::new(replies),
            written: Vec::new(),
        };
        assert_eq!(
            login(&mut stream, "alice", &[], &[], &mut FixedAnswer),
            Ok(())
        );
        assert!(
            !String::from_utf8_lossy(&stream.written).contains("cancel_session"),
            "an accepted session start must not be cancelled"
        );
    }

    #[test]
    fn a_cancelled_prompt_sends_cancel_session_once() {
        struct Decline;
        impl AuthResponder for Decline {
            fn answer(&mut self, _kind: AuthMessageType, _prompt: &str) -> Option<&str> {
                None
            }
        }
        let body =
            br#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#;
        let mut replies = (body.len() as u32).to_ne_bytes().to_vec();
        replies.extend_from_slice(body);
        let mut stream = ScriptedStream {
            replies: io::Cursor::new(replies),
            written: Vec::new(),
        };
        let result = login(&mut stream, "alice", &[], &[], &mut Decline);
        assert_eq!(result, Err(LoginError::Cancelled));
        assert_eq!(
            String::from_utf8_lossy(&stream.written)
                .matches("cancel_session")
                .count(),
            1
        );
    }

    #[test]
    fn a_failed_login_runs_its_cleanup_under_the_cleanup_deadline() {
        let (mut client, mut server) = UnixStream::pair().expect("socket pair");
        client
            .set_deadline(AUTH_ROUND_TIMEOUT)
            .expect("login deadline");
        // greetd refuses create_session, then answers the cancel. Both replies are queued before the
        // login runs, so the test finishes without waiting on a timeout.
        let refusal = br#"{"type":"error","error_type":"auth_error","description":"denied"}"#;
        let cancelled = br#"{"type":"success"}"#;
        for body in [&refusal[..], &cancelled[..]] {
            server
                .write_all(&(body.len() as u32).to_ne_bytes())
                .expect("queue reply length");
            server.write_all(body).expect("queue reply body");
        }
        let result = login(&mut client, "alice", &[], &[], &mut FixedAnswer);
        assert!(matches!(
            result,
            Err(LoginError::Greetd {
                error_type: ErrorType::AuthError,
                ..
            })
        ));
        assert_eq!(
            client.read_timeout().expect("read timeout"),
            Some(CLEANUP_TIMEOUT),
            "the cancel is read under the cleanup deadline, not the login deadline"
        );
        assert_eq!(
            client.write_timeout().expect("write timeout"),
            Some(CLEANUP_TIMEOUT)
        );
        // Dropping the client gives greetd's side EOF, so read_to_end returns every request it got.
        drop(client);
        let mut received = Vec::new();
        server.read_to_end(&mut received).expect("read requests");
        assert_eq!(
            String::from_utf8_lossy(&received)
                .matches("cancel_session")
                .count(),
            1,
            "the refused login sent its cancel on the same stream"
        );
    }

    fn push_frame(replies: &mut Vec<u8>, body: &[u8]) {
        replies.extend_from_slice(&(body.len() as u32).to_ne_bytes());
        replies.extend_from_slice(body);
    }

    #[test]
    fn a_login_finished_by_the_last_allowed_reply_starts() {
        let prompt =
            br#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#;
        let success = br#"{"type":"success"}"#;
        let mut replies = Vec::new();
        for _ in 0..MAX_AUTH_ROUNDS {
            push_frame(&mut replies, prompt);
        }
        // The reply to the last prompt reply is success, then the answer to start_session.
        push_frame(&mut replies, success);
        push_frame(&mut replies, success);
        let mut stream = ScriptedStream {
            replies: io::Cursor::new(replies),
            written: Vec::new(),
        };
        assert_eq!(
            login(&mut stream, "alice", &[], &[], &mut FixedAnswer),
            Ok(())
        );
        let written = String::from_utf8_lossy(&stream.written);
        assert_eq!(
            written.matches("post_auth_message_response").count(),
            MAX_AUTH_ROUNDS
        );
        assert!(!written.contains("cancel_session"));
    }

    #[test]
    fn a_prompt_past_the_limit_is_refused_without_another_reply() {
        let prompt =
            br#"{"type":"auth_message","auth_message_type":"secret","auth_message":"Password:"}"#;
        let mut replies = Vec::new();
        for _ in 0..=MAX_AUTH_ROUNDS {
            push_frame(&mut replies, prompt);
        }
        let mut stream = ScriptedStream {
            replies: io::Cursor::new(replies),
            written: Vec::new(),
        };
        assert_eq!(
            login(&mut stream, "alice", &[], &[], &mut FixedAnswer),
            Err(LoginError::TooManyPrompts)
        );
        let written = String::from_utf8_lossy(&stream.written);
        assert_eq!(
            written.matches("post_auth_message_response").count(),
            MAX_AUTH_ROUNDS
        );
        assert_eq!(written.matches("cancel_session").count(), 1);
    }

    /// A socket path in the temp directory, removed when the test ends.
    struct TempSocket(PathBuf);

    impl TempSocket {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("flamewm-dm-ipc-{}-{name}.sock", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Self(path)
        }
    }

    impl Drop for TempSocket {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// Reads one length-prefixed request frame from the server side of a connection.
    fn read_request_frame(stream: &mut UnixStream) -> Vec<u8> {
        let mut len = [0u8; 4];
        stream.read_exact(&mut len).expect("request length");
        let mut body = vec![0u8; u32::from_ne_bytes(len) as usize];
        stream.read_exact(&mut body).expect("request body");
        body
    }

    /// A listener whose queue holds no connection at all. Once one client is queued, the next
    /// non-blocking connect finds the queue full and fails with `EAGAIN`.
    fn listener_with_no_queue(path: &Path) -> std::os::fd::OwnedFd {
        let fd = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)
            .expect("listening socket");
        rustix::net::bind(&fd, &SocketAddrUnix::new(path).expect("address")).expect("bind");
        rustix::net::listen(&fd, 0).expect("listen");
        fd
    }

    #[test]
    fn connect_returns_a_blocking_stream_with_bounded_io() {
        let socket = TempSocket::new("blocking");
        let listener = std::os::unix::net::UnixListener::bind(&socket.0).expect("listener");
        let server = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            let _ = read_request_frame(&mut peer);
            // Reply after a pause. A non-blocking stream would fail the client's read with
            // WouldBlock instead of waiting for this reply.
            std::thread::sleep(Duration::from_millis(50));
            let success = br#"{"type":"success"}"#;
            peer.write_all(&(success.len() as u32).to_ne_bytes())
                .expect("reply length");
            peer.write_all(success).expect("reply body");
        });
        let mut stream = connect(&socket.0).expect("connect");
        write_request(&mut stream, &Request::CancelSession).expect("request");
        assert_eq!(
            read_response(&mut stream).expect("reply"),
            Response::Success
        );
        assert_eq!(
            stream.read_timeout().expect("read timeout"),
            Some(AUTH_ROUND_TIMEOUT)
        );
        assert_eq!(
            stream.write_timeout().expect("write timeout"),
            Some(AUTH_ROUND_TIMEOUT)
        );
        server.join().expect("server thread");
    }

    #[test]
    fn only_backlog_and_interrupt_errors_are_retried() {
        assert!(is_transient_connect_error(Errno::AGAIN));
        assert!(is_transient_connect_error(Errno::INTR));
        assert!(is_transient_connect_error(Errno::INPROGRESS));
        assert!(!is_transient_connect_error(Errno::NOENT));
        assert!(!is_transient_connect_error(Errno::CONNREFUSED));
    }

    #[test]
    fn connect_reports_a_missing_socket_at_once() {
        let socket = TempSocket::new("missing");
        let started = Instant::now();
        let err = connect(&socket.0).expect_err("no socket exists");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(started.elapsed() < CONNECT_TIMEOUT);
    }

    #[test]
    fn connect_gives_up_when_the_listen_queue_stays_full() {
        let socket = TempSocket::new("full-queue");
        let _listener = listener_with_no_queue(&socket.0);
        // Nothing accepts this connection, so it keeps the queue full.
        let _queued = open(&socket.0, CONNECT_TIMEOUT).expect("first connect is queued");
        let started = Instant::now();
        let err = open(&socket.0, Duration::from_millis(50)).expect_err("queue is full");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < CONNECT_TIMEOUT,
            "the wait stops at the connect timeout, not at the OS default"
        );
    }

    #[test]
    fn release_gives_up_when_the_listen_queue_stays_full() {
        let socket = TempSocket::new("release-full");
        let _listener = listener_with_no_queue(&socket.0);
        let _queued = open(&socket.0, CONNECT_TIMEOUT).expect("first connect is queued");
        let started = Instant::now();
        let err = release_within(&socket.0, Duration::from_millis(50)).expect_err("queue is full");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < CONNECT_TIMEOUT);
    }

    #[test]
    fn release_sends_one_cancel_and_reads_the_reply() {
        let socket = TempSocket::new("release-ok");
        let listener = std::os::unix::net::UnixListener::bind(&socket.0).expect("listener");
        let server = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().expect("accept");
            let body = read_request_frame(&mut peer);
            let success = br#"{"type":"success"}"#;
            peer.write_all(&(success.len() as u32).to_ne_bytes())
                .expect("reply length");
            peer.write_all(success).expect("reply body");
            body
        });
        release(&socket.0).expect("release");
        assert_eq!(
            server.join().expect("server thread"),
            br#"{"type":"cancel_session"}"#
        );
    }

    #[test]
    fn a_silent_greetd_is_abandoned_and_the_cleanup_cancel_is_still_sent() {
        let (mut client, mut server) = UnixStream::pair().expect("socket pair");
        client
            .set_deadline(Duration::from_millis(50))
            .expect("short deadline");
        let peer = std::thread::spawn(move || {
            // Reads the create_session request and never answers it. Answers only the cancel.
            let _create = read_request_frame(&mut server);
            let cancel = read_request_frame(&mut server);
            assert_eq!(cancel, br#"{"type":"cancel_session"}"#);
            let success = br#"{"type":"success"}"#;
            server
                .write_all(&(success.len() as u32).to_ne_bytes())
                .expect("reply length");
            server.write_all(success).expect("reply body");
        });
        let started = Instant::now();
        match login(&mut client, "alice", &[], &[], &mut FixedAnswer) {
            Err(LoginError::Protocol(message)) => {
                assert_eq!(message, "greetd did not answer in time");
            }
            other => panic!("a silent greetd must fail with a protocol error, got {other:?}"),
        }
        assert!(
            started.elapsed() < CLEANUP_TIMEOUT,
            "the abandon path does not wait out the cleanup deadline"
        );
        peer.join().expect("peer thread");
    }

    #[test]
    fn rejects_oversized_frame_before_allocating() {
        let frame = ((MAX_FRAME as u32) + 1).to_ne_bytes();
        let err = read_response(&mut &frame[..]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
