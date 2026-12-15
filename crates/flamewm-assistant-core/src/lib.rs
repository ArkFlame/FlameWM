//! `FlameWM` assistant core: the ARK AI and Hermes proxy chat providers, the durable chat
//! history store, and speech/model traits. Model and voice downloads use the same curl-based fetcher.
//!
//! No UI dependencies and no async runtime. HTTPS is delegated to `curl`.

mod ark;
mod download;
mod hermes;
mod openai;
mod process;
mod provider;
mod sha256;
mod speech;
mod sse;
mod store;

pub use ark::{
    ARK_BASE_URL, DEFAULT_API_KEY, DEFAULT_MODEL, FALLBACK_MODELS, key_or_default, masked_key,
    validate_key,
};
pub use download::{
    CurlFetcher, DiskModelStore, Fetcher, check_pinned, default_models_dir, extract_zstd_tar,
    verify, verify_file,
};
pub use hermes::PROXY_BASE_URL;
pub use openai::{Endpoint, HISTORY_TURNS, OpenAiClient, SYSTEM_PROMPT, Turn, human_error};
pub use process::{
    ProcessRunner, Recording, SpeechConfig, SystemRunner, default_config_path, expand,
    start_recording,
};
pub use provider::{Provider, Selection, endpoint, proxy_models, resolve};
pub use sha256::Sha256;
pub use speech::{
    CommandSpeech, CommandTranscriber, ModelFile, ModelManifest, ModelStore, Speech, Stopper,
    Transcriber, UNPINNED, UnconfiguredModelStore, UnconfiguredSpeech, UnconfiguredTranscriber,
    encode_wav, tts_manifest,
};
pub use store::{ChatStore, Message, MsgState, Role, SessionState, now_ms};

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Every failure the assistant core reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssistantError {
    /// Invalid or unsupported configuration (URL scheme, disabled API server).
    Config(String),
    /// The endpoint or binary could not be reached.
    Unreachable(String),
    /// No bytes arrived within the idle limit.
    Timeout,
    /// The server answered with a non-200 status.
    Http { status: u16, message: String },
    /// The peer sent something this client cannot decode.
    Protocol(String),
    /// Stopped by a `CancelToken`.
    Cancelled,
    /// Local filesystem failure.
    Io(String),
    /// ARK AI ended the reply with an error; the text is the server's one-line message.
    RunFailed(String),
    /// Chat history or session state is unreadable or inconsistent.
    Store(String),
    /// A speech or model capability has no implementation configured.
    NotConfigured(String),
    /// A model has no pinned SHA-256, so it cannot be verified and is not downloaded.
    ChecksumUnavailable(String),
    /// A downloaded or installed model does not match its manifest.
    ChecksumMismatch(String),
}

impl fmt::Display for AssistantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(m) => write!(f, "configuration error: {m}"),
            Self::Unreachable(m) => write!(f, "unreachable: {m}"),
            Self::Timeout => f.write_str("timed out waiting for data"),
            Self::Http { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::Protocol(m) => write!(f, "protocol error: {m}"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Io(m) => write!(f, "I/O error: {m}"),
            Self::RunFailed(m) => f.write_str(m),
            Self::Store(m) => write!(f, "history store error: {m}"),
            Self::NotConfigured(m) => f.write_str(m),
            Self::ChecksumUnavailable(m) | Self::ChecksumMismatch(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for AssistantError {}

impl From<std::io::Error> for AssistantError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Shared cancellation flag. Clones observe the same state.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<CancelState>);

type WakeHook = Box<dyn Fn() + Send + Sync>;
type HookList = Vec<(u64, WakeHook)>;

#[derive(Default)]
struct CancelState {
    cancelled: AtomicBool,
    /// One-shot wake closures, e.g. a channel send that ends a blocking stream read.
    hooks: Mutex<HookList>,
    next_hook: AtomicU64,
}

impl fmt::Debug for CancelState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CancelState")
            .field("cancelled", &self.cancelled.load(Ordering::SeqCst))
            .field("hooks", &self.hooks.lock().map_or(0, |hooks| hooks.len()))
            .field("next_hook", &self.next_hook.load(Ordering::Relaxed))
            .finish()
    }
}

/// Registration for a cancellation wake. Dropping it unregisters the closure, so a
/// finished operation never leaves a callback behind for later turns.
#[must_use = "dropping the registration immediately unregisters the wake"]
pub struct CancelHook {
    state: Arc<CancelState>,
    id: u64,
}

impl CancelHook {
    fn lock(state: &CancelState) -> MutexGuard<'_, HookList> {
        state
            .hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for CancelHook {
    fn drop(&mut self) {
        Self::lock(&self.state).retain(|(id, _)| *id != self.id);
    }
}

impl CancelToken {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `wake` to run once if this token is cancelled. Cancellation before
    /// registration calls `wake` immediately. The returned guard must be kept alive
    /// for as long as the wake is wanted.
    pub fn on_cancel(&self, wake: impl Fn() + Send + Sync + 'static) -> CancelHook {
        let id = self.0.next_hook.fetch_add(1, Ordering::Relaxed);
        if self.0.cancelled.load(Ordering::SeqCst) {
            // Cancellation won the race: call the wake directly, never store it.
            wake();
        } else {
            let mut hooks = CancelHook::lock(&self.0);
            // Re-check under the lock so a cancellation between the two loads cannot lose it.
            if self.0.cancelled.load(Ordering::SeqCst) {
                drop(hooks);
                wake();
            } else {
                hooks.push((id, Box::new(wake)));
            }
        }
        CancelHook {
            state: Arc::clone(&self.0),
            id,
        }
    }

    pub fn cancel(&self) {
        if self.0.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        let hooks = std::mem::take(&mut *CancelHook::lock(&self.0));
        for (_, wake) in hooks {
            wake();
        }
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    /// Serves one connection per entry of `responses`. Each response is written
    /// in pieces to exercise framing across reads. Returns the base URL and the
    /// raw request heads seen, in order.
    pub fn serve(responses: Vec<Vec<Vec<u8>>>) -> (String, JoinHandle<Vec<String>>) {
        serve_held(responses, Duration::from_millis(400))
    }

    /// Like `serve`, but answers each connection without the stall, for timing-bound probes.
    pub fn serve_prompt(responses: Vec<Vec<Vec<u8>>>) -> (String, JoinHandle<Vec<String>>) {
        serve_held(responses, Duration::ZERO)
    }

    fn serve_held(
        responses: Vec<Vec<Vec<u8>>>,
        hold: Duration,
    ) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let handle = thread::spawn(move || {
            let mut seen = Vec::new();
            for pieces in responses {
                let (mut conn, _) = listener.accept().expect("accept");
                seen.push(read_request(&mut conn));
                for piece in pieces {
                    conn.write_all(&piece).expect("write");
                    conn.flush().expect("flush");
                    thread::sleep(Duration::from_millis(5));
                }
                // Hold the connection open briefly so cancel tests see a stall.
                thread::sleep(hold);
            }
            seen
        });
        (url, handle)
    }

    /// A complete response with a correct Content-Length.
    pub fn reply(status: &str, content_type: &str, body: &str) -> Vec<Vec<u8>> {
        vec![format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()]
    }

    /// An SSE stream: a head, then one piece per event.
    pub fn sse(events: &[&str]) -> Vec<Vec<u8>> {
        let mut pieces =
            vec![b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_vec()];
        pieces.extend(events.iter().map(|e| format!("data: {e}\n\n").into_bytes()));
        pieces
    }

    pub fn read_request(conn: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = conn.read(&mut tmp).expect("read");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + len {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// Per-test scratch directory under the repository `target-bin` (git-ignored).
    pub fn test_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target-bin/assistant-core-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("test dir");
        dir
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::CancelToken;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn cancel_wakes_each_live_hook_once() {
        let token = CancelToken::new();
        let first = Arc::new(AtomicUsize::new(0));
        let second = Arc::new(AtomicUsize::new(0));
        let counts = [Arc::clone(&first), Arc::clone(&second)];
        let mut hooks = Vec::new();
        for count in counts {
            hooks.push(token.on_cancel(move || {
                count.fetch_add(1, Ordering::SeqCst);
            }));
        }
        token.cancel();
        token.cancel();
        assert_eq!(first.load(Ordering::SeqCst), 1);
        assert_eq!(second.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dropped_hook_is_not_woken() {
        let token = CancelToken::new();
        let woken = Arc::new(AtomicUsize::new(0));
        {
            let count = Arc::clone(&woken);
            let _hook = token.on_cancel(move || {
                count.fetch_add(1, Ordering::SeqCst);
            });
        }
        token.cancel();
        assert_eq!(woken.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn hook_registered_after_cancel_wakes_immediately() {
        let token = CancelToken::new();
        token.cancel();
        let woken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&woken);
        let _hook = token.on_cancel(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(woken.load(Ordering::SeqCst), 1);
    }
}
