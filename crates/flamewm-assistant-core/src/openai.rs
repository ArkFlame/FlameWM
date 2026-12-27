//! OpenAI-compatible client shared by ARK AI and the Hermes proxy: model listing and streamed chat.
//!
//! HTTP runs through a `curl` subprocess, as model downloads do, so no TLS code lives here.
//! The request (URL, `Authorization` header and JSON body) goes to curl on stdin as a config
//! block, so the bearer token never appears in argv, in a file, or in an error message.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::sse::SseParser;
use crate::{AssistantError, CancelToken};

/// Keeps replies short. Sent before every chat.
pub const SYSTEM_PROMPT: &str =
    "Answer briefly: one to three short sentences unless the user asks for detail.";
/// Most recent chat turns sent with each request.
pub const HISTORY_TURNS: usize = 12;
/// Most turn text (bytes) sent with each request. Stored replies can run to megabytes, so the turn
/// count alone would put a huge request body on curl's stdin and in memory.
pub const HISTORY_BYTES: usize = 256 * 1024;
/// Whole-request ceiling for a request that sets no `max_time`. The stall guard only catches a
/// transfer that stops moving; this also ends one that trickles on for longer than any reply should.
const DEFAULT_MAX_TIME: Duration = Duration::from_secs(900);

const MAX_ERROR_BODY: usize = 64 * 1024;
const MAX_JSON_BODY: usize = 8 * 1024 * 1024;
/// Bytes of a streamed reply accepted in total; a server that never ends the stream is cut off.
const MAX_SSE_TOTAL: usize = 16 * 1024 * 1024;
/// Bytes buffered while waiting for the response head.
const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_MESSAGE_CHARS: usize = 160;

/// Where to reach one OpenAI-compatible server. `label` names it in user-facing messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub label: &'static str,
    /// Includes the `/v1` prefix. Paths such as `/models` are appended to it.
    pub base_url: String,
    pub bearer: String,
    /// Whole-request limit. Quick probes set it; `None` falls back to `DEFAULT_MAX_TIME`, a ceiling
    /// far above any real reply.
    pub max_time: Option<Duration>,
}

/// One earlier message in the chat window. `role` is `user` or `assistant`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub role: &'static str,
    pub content: String,
}

/// Client for one endpoint. Only `https`, or `http` on 127.0.0.1 or localhost, is accepted.
pub struct OpenAiClient {
    endpoint: Endpoint,
    proto: &'static str,
}

/// What `exchange` hands the caller: one SSE `data:` payload, or a whole JSON body.
enum Event {
    Data(String),
    Json(Vec<u8>),
}

impl OpenAiClient {
    pub fn new(endpoint: Endpoint) -> Result<Self, AssistantError> {
        let proto = scheme_proto(&endpoint.base_url)?;
        Ok(Self { endpoint, proto })
    }

    /// Full URL for a path under the base, such as `/models`.
    #[must_use]
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.endpoint.base_url.trim_end_matches('/'))
    }

    /// `GET` of a full URL that must answer with a JSON object. HTML or plain text is an error.
    pub fn get_json(&self, url: &str, cancel: &CancelToken) -> Result<Value, AssistantError> {
        let mut body = None;
        self.exchange(url, None, cancel, &mut |event| {
            if let Event::Json(bytes) = event {
                body = Some(bytes);
            }
            Ok(false)
        })?;
        let bytes = body.ok_or_else(|| self.protocol("reply is not JSON"))?;
        serde_json::from_slice(&bytes).map_err(|_| self.protocol("reply is not JSON"))
    }

    /// `GET /models`: the model ids in the order the server lists them.
    pub fn list_models(&self, cancel: &CancelToken) -> Result<Vec<String>, AssistantError> {
        let value = self.get_json(&self.url("/models"), cancel)?;
        self.parse_models(&value)
    }

    /// `POST /chat/completions` with streaming. `on_delta` gets each text piece as it arrives.
    /// A server that answers with one JSON body instead of a stream is read as one delta.
    /// Returns the full reply text. Only the last `HISTORY_TURNS` turns are sent.
    pub fn chat(
        &self,
        model: &str,
        history: &[Turn],
        cancel: &CancelToken,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, AssistantError> {
        let body = request_body(model, history);
        let mut text = String::new();
        self.exchange(
            &self.url("/chat/completions"),
            Some(&body),
            cancel,
            &mut |event| {
                let piece = match event {
                    Event::Data(data) => stream_delta(&data)?,
                    Event::Json(bytes) => Some(json_reply(&bytes)?),
                };
                if let Some(piece) = piece {
                    text.push_str(&piece);
                    on_delta(&piece);
                }
                Ok(false)
            },
        )?;
        if text.is_empty() {
            return Err(self.protocol("sent no text"));
        }
        Ok(text)
    }

    fn protocol(&self, what: &str) -> AssistantError {
        AssistantError::Protocol(format!("{} {what}", self.endpoint.label))
    }

    fn parse_models(&self, value: &Value) -> Result<Vec<String>, AssistantError> {
        let ids: Vec<String> = value
            .get("data")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.get("id").and_then(Value::as_str))
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return Err(self.protocol("models list is empty"));
        }
        Ok(ids)
    }

    /// Runs one curl request and feeds the caller. A 200 body is an SSE stream unless it is a
    /// JSON object. Any other status becomes an error whose text is only the JSON `error.message`.
    /// The sink returns `Ok(true)` to stop early. Cancel kills curl and returns `Cancelled`.
    fn exchange(
        &self,
        url: &str,
        body: Option<&str>,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(Event) -> Result<bool, AssistantError>,
    ) -> Result<(), AssistantError> {
        if cancel.is_cancelled() {
            return Err(AssistantError::Cancelled);
        }
        let connect = self
            .endpoint
            .max_time
            .map_or(15.0, |limit| limit.as_secs_f64().min(15.0));
        let connect = format!("{connect:.3}");
        let max_time = format!(
            "{:.3}",
            self.endpoint
                .max_time
                .unwrap_or(DEFAULT_MAX_TIME)
                .as_secs_f64()
        );
        let mut args = vec!["--silent", "--show-error", "--include", "--no-buffer"];
        args.extend([
            "--connect-timeout",
            connect.as_str(),
            "--speed-time",
            "60",
            "--speed-limit",
            "1",
        ]);
        args.extend(["--max-time", max_time.as_str()]);
        args.extend([
            "--proto",
            self.proto,
            "--proto-redir",
            self.proto,
            "-K",
            "-",
        ]);
        let mut child = Command::new("curl")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(spawn_error)?;
        // `None` is an explicit EOF from the reader: the cancellation hook keeps a
        // sender clone alive, so channel disconnect alone cannot end the blocking recv.
        let (tx, rx) = mpsc::channel::<Option<Vec<u8>>>();
        // Cancellation sends an empty chunk into the same channel, so the stream loop
        // can block on `recv` instead of waking every 100 ms to poll the token.
        let _cancel_hook = cancel.on_cancel({
            let tx = tx.clone();
            move || {
                let _ = tx.send(Some(Vec::new()));
            }
        });
        let reader = match read_stdout(&mut child, tx) {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(curl_config(url, &self.endpoint.bearer, body).as_bytes());
        }

        let state = match consume_stream(&rx, cancel, on_event) {
            Ok(state) => state,
            Err(error) => {
                // A sink error (for example a streamed provider error) still owns teardown.
                let _ = child.kill();
                let _ = reader.join();
                let _ = child.wait();
                return Err(error);
            }
        };
        let StreamState {
            cancelled,
            halted,
            head,
            json_mode,
            json_body,
            error_body,
            mut sse,
            mut frames,
        } = state;

        if cancelled || halted {
            let _ = child.kill();
        }
        let _ = reader.join();
        let exit = child.wait().ok().and_then(|status| status.code());
        if cancelled {
            return Err(AssistantError::Cancelled);
        }
        if halted {
            return Ok(());
        }
        let Some(current) = head else {
            return Err(match exit {
                Some(0) | None => self.protocol("sent no reply"),
                code => curl_error(self.endpoint.label, code),
            });
        };
        // `None` means a signal stopped curl, so the body may be cut short: never a complete reply.
        if exit != Some(0) {
            return Err(curl_error(self.endpoint.label, exit));
        }
        if current.status != 200 {
            return Err(http_error(current.status, &error_body));
        }
        if json_mode == Some(true) {
            on_event(Event::Json(json_body))?;
            return Ok(());
        }
        sse.finish(&mut frames);
        drain(&mut frames, on_event)?;
        Ok(())
    }
}

/// Result of one HTTP/SSE body: enough for `exchange` to finish the request and for
/// tests to drive the exact same parser with canned chunks over a channel.
struct StreamState {
    head: Option<Head>,
    json_mode: Option<bool>,
    json_body: Vec<u8>,
    error_body: Vec<u8>,
    cancelled: bool,
    halted: bool,
    sse: SseParser,
    frames: Vec<String>,
}

/// Consumes response chunks until EOF, cancellation, or a sink that stops early.
fn consume_stream(
    rx: &mpsc::Receiver<Option<Vec<u8>>>,
    cancel: &CancelToken,
    on_event: &mut dyn FnMut(Event) -> Result<bool, AssistantError>,
) -> Result<StreamState, AssistantError> {
    let mut state = StreamState {
        head: None,
        json_mode: None,
        json_body: Vec::new(),
        error_body: Vec::new(),
        cancelled: false,
        halted: false,
        sse: SseParser::default(),
        frames: Vec::new(),
    };
    let mut pending = Vec::new();
    let mut sse_total = 0usize;
    loop {
        if cancel.is_cancelled() {
            state.cancelled = true;
            break;
        }
        let Ok(Some(chunk)) = rx.recv() else { break };
        let part = if state.head.is_some() {
            chunk
        } else {
            if pending.len() + chunk.len() > MAX_HEAD_BYTES {
                return Err(AssistantError::Protocol("reply head too large".into()));
            }
            pending.extend_from_slice(&chunk);
            match split_head(&mut pending) {
                Some(parsed) => {
                    state.head = Some(parsed);
                    std::mem::take(&mut pending)
                }
                None => continue,
            }
        };
        let Some(current) = state.head else { continue };
        if current.status != 200 {
            // Keep at most `MAX_ERROR_BODY` bytes in total; a chunk past the cap is cut, not kept whole.
            let room = MAX_ERROR_BODY.saturating_sub(state.error_body.len());
            state
                .error_body
                .extend_from_slice(&part[..part.len().min(room)]);
            continue;
        }
        if state.json_mode.is_none()
            && let Some(&first) = part.iter().find(|b| !b.is_ascii_whitespace())
        {
            state.json_mode = Some(current.json || first == b'{');
        }
        if state.json_mode == Some(true) {
            if state.json_body.len() + part.len() > MAX_JSON_BODY {
                return Err(AssistantError::Protocol("reply too large".into()));
            }
            state.json_body.extend_from_slice(&part);
            continue;
        }
        sse_total += part.len();
        if sse_total > MAX_SSE_TOTAL {
            return Err(AssistantError::Protocol("reply too large".into()));
        }
        state.sse.feed(&part, &mut state.frames);
        if drain(&mut state.frames, on_event)? {
            state.halted = true;
            break;
        }
    }
    // The caller may finish the stream with `sse.finish`/`drain`; do it here too so
    // a canned EOF never loses an unterminated final event. Both are idempotent.
    if !state.cancelled
        && !state.halted
        && state.json_mode != Some(true)
        && state.head.is_some_and(|head| head.status == 200)
    {
        state.sse.finish(&mut state.frames);
        drain(&mut state.frames, on_event)?;
    }
    Ok(state)
}

/// `=https` for https URLs. `=http` only for loopback http URLs, which tests and the local proxy use.
fn scheme_proto(url: &str) -> Result<&'static str, AssistantError> {
    if url.starts_with("https://") {
        return Ok("=https");
    }
    if let Some(rest) = url.strip_prefix("http://") {
        // `@` in the authority means the real host follows it (`127.0.0.1:80@evil.example`).
        let authority = rest.split('/').next().unwrap_or("");
        let host = authority.split(':').next().unwrap_or("");
        if !authority.contains('@') && matches!(host, "127.0.0.1" | "localhost") {
            return Ok("=http");
        }
    }
    Err(AssistantError::Config(
        "The endpoint must use https, or http on 127.0.0.1.".into(),
    ))
}

/// Starts a reader thread for curl's stdout. The thread ends when stdout closes.
/// The caller owns `rx` and keeps one cloned sender for cancellation wakes.
fn read_stdout(
    child: &mut Child,
    tx: mpsc::Sender<Option<Vec<u8>>>,
) -> Result<thread::JoinHandle<()>, AssistantError> {
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AssistantError::Io("curl has no stdout".into()))?;
    let reader = thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(Some(buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
            }
        }
        // The cancellation hook still holds a sender clone, so signal EOF explicitly.
        let _ = tx.send(None);
    });
    Ok(reader)
}

/// Sends every complete SSE payload to the sink. Returns `true` when the sink or `[DONE]` stops.
fn drain(
    frames: &mut Vec<String>,
    on_event: &mut dyn FnMut(Event) -> Result<bool, AssistantError>,
) -> Result<bool, AssistantError> {
    for data in frames.drain(..) {
        if data.trim() == "[DONE]" {
            return Ok(true);
        }
        if on_event(Event::Data(data))? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy)]
struct Head {
    status: u16,
    json: bool,
}

/// Removes the final response head from `buf` (skipping `100 Continue`) and leaves the body in `buf`.
fn split_head(buf: &mut Vec<u8>) -> Option<Head> {
    loop {
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
        let block: Vec<u8> = buf.drain(..end + 4).collect();
        let text = String::from_utf8_lossy(&block).to_ascii_lowercase();
        let status: u16 = text
            .lines()
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        if (100..200).contains(&status) {
            continue;
        }
        let json = text
            .lines()
            .any(|line| line.starts_with("content-type:") && line.contains("application/json"));
        return Some(Head { status, json });
    }
}

/// The curl config block sent on stdin. Values are quoted and escaped, so the token and body stay intact.
fn curl_config(url: &str, bearer: &str, body: Option<&str>) -> String {
    let mut out = format!(
        "url = \"{}\"\nheader = \"Accept: text/event-stream, application/json\"\nheader = \"Authorization: Bearer {}\"\n",
        quote(url),
        quote(bearer)
    );
    if let Some(body) = body {
        out.push_str(&format!(
            "header = \"Content-Type: application/json\"\ndata-raw = \"{}\"\n",
            quote(body)
        ));
    }
    out
}

fn quote(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// The turns one request carries: the newest `HISTORY_TURNS`, trimmed further from the oldest end
/// until their text fits `HISTORY_BYTES`. The newest turn is always sent, even when it alone is larger.
fn recent_turns(history: &[Turn]) -> &[Turn] {
    let window = &history[history.len().saturating_sub(HISTORY_TURNS)..];
    let mut bytes = 0usize;
    let mut start = window.len();
    for turn in window.iter().rev() {
        let next = bytes.saturating_add(turn.content.len());
        if next > HISTORY_BYTES && start < window.len() {
            break;
        }
        bytes = next;
        start -= 1;
    }
    &window[start..]
}

fn request_body(model: &str, history: &[Turn]) -> String {
    let recent = recent_turns(history);
    let mut messages = vec![json!({"role": "system", "content": SYSTEM_PROMPT})];
    messages.extend(
        recent
            .iter()
            .map(|t| json!({"role": t.role, "content": t.content})),
    );
    json!({"model": model, "messages": messages, "stream": true}).to_string()
}

fn stream_delta(data: &str) -> Result<Option<String>, AssistantError> {
    let value: Value = serde_json::from_str(data)
        .map_err(|_| AssistantError::Protocol("stream chunk is not JSON".into()))?;
    if let Some(message) = error_message(&value) {
        return Err(AssistantError::RunFailed(message));
    }
    // Walk the needed fields directly. A typed `#[derive(Deserialize)]` chunk would
    // avoid the Value tree entirely, but this crate has no serde-derive dependency;
    // `get` also keeps the default-on error body and every token byte intact.
    Ok(value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("delta"))
        .and_then(|delta| delta.get("content"))
        .and_then(Value::as_str)
        .filter(|content| !content.is_empty())
        .map(str::to_owned))
}

fn json_reply(bytes: &[u8]) -> Result<String, AssistantError> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| AssistantError::Protocol("reply is not JSON".into()))?;
    if let Some(message) = error_message(&value) {
        return Err(AssistantError::RunFailed(message));
    }
    value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| AssistantError::Protocol("reply has no text".into()))
}

/// A short, one-line message from a JSON error object, if the body has one.
fn error_message(value: &Value) -> Option<String> {
    let error = value.get("error")?;
    let raw = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())?;
    let line = raw.lines().next().unwrap_or("").trim();
    // A server may echo the bearer key back. Words that look like a key never reach the screen.
    let shown = line
        .split_whitespace()
        .map(|word| {
            if looks_like_key(word) {
                "[key removed]"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some(shown.chars().take(MAX_MESSAGE_CHARS).collect())
}

/// True for a word that holds a token shaped like an API key (`ark_...` or `sk-...`), including one
/// after punctuation such as `key:ark_...` or `(sk-...)`.
fn looks_like_key(word: &str) -> bool {
    word.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .any(|token| token.starts_with("ark_") || token.starts_with("sk-"))
}

fn http_error(status: u16, body: &[u8]) -> AssistantError {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| error_message(&value))
        .unwrap_or_default();
    AssistantError::Http { status, message }
}

fn spawn_error(error: std::io::Error) -> AssistantError {
    match error.kind() {
        std::io::ErrorKind::NotFound => AssistantError::NotConfigured(
            "curl is required to reach ARK AI. Install curl and retry.".into(),
        ),
        _ => AssistantError::Io(format!("curl: {error}")),
    }
}

fn curl_error(label: &str, exit: Option<i32>) -> AssistantError {
    match exit {
        Some(28) => AssistantError::Timeout,
        Some(code) => AssistantError::Unreachable(format!("{label}: curl exit {code}")),
        None => AssistantError::Unreachable(format!("{label}: curl stopped")),
    }
}

impl AssistantError {
    /// True only for transient failures a chat turn may retry. A rejected key, a cancelled turn,
    /// local I/O, and the server's own error text are terminal: retrying them hides the cause.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Unreachable(_)
                | Self::Timeout
                | Self::Protocol(_)
                | Self::Http {
                    status: 429 | 500..=599,
                    ..
                }
        )
    }
}

/// The message shown to the user. Never raw HTML or JSON bodies, and never the key.
#[must_use]
pub fn human_error(error: &AssistantError, label: &str) -> String {
    match error {
        AssistantError::Http {
            status: 401 | 403, ..
        } => "API key rejected. Check the key in Settings > ARK AI.".into(),
        AssistantError::Http { status: 429, .. } => {
            format!("{label} is busy (rate limited). Try again shortly.")
        }
        AssistantError::Http {
            status: 500..=599, ..
        } => format!("{label} had a server error. Try again."),
        AssistantError::Http { message, .. } if !message.is_empty() => message.clone(),
        AssistantError::Http { status, .. } => {
            format!("{label} rejected the request (HTTP {status}).")
        }
        AssistantError::Unreachable(_) => {
            format!("Can't reach {label}. Check your connection and try again.")
        }
        AssistantError::Timeout => format!("{label} stopped responding. Try again."),
        AssistantError::Protocol(_) => format!("{label} sent a reply this app cannot read."),
        AssistantError::RunFailed(message) => format!("{label} could not finish: {message}"),
        AssistantError::Config(message) | AssistantError::NotConfigured(message) => message.clone(),
        AssistantError::Cancelled => "Stopped.".into(),
        _ => format!("Something went wrong with {label}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{reply, serve, sse};

    fn client(base: &str) -> OpenAiClient {
        OpenAiClient::new(Endpoint {
            label: "ARK AI",
            base_url: format!("{base}/v1"),
            bearer: "ark_test".into(),
            max_time: None,
        })
        .unwrap()
    }

    #[test]
    fn https_or_loopback_http_only() {
        assert!(scheme_proto("https://ai.arkflame.com/v1").is_ok());
        assert!(scheme_proto("http://127.0.0.1:9/v1").is_ok());
        assert!(scheme_proto("http://localhost:9/v1").is_ok());
        assert!(scheme_proto("http://ai.arkflame.com/v1").is_err());
        assert!(scheme_proto("http://127.0.0.1.evil.test/v1").is_err());
        assert!(scheme_proto("http://127.0.0.1:80@evil.test/v1").is_err());
        assert!(scheme_proto("http://localhost@evil.test/v1").is_err());
    }

    #[test]
    fn curl_config_keeps_token_and_body_inside_quotes() {
        let config = curl_config(
            "https://x/v1/chat",
            "ark_a\"b",
            Some("{\"q\":\"a\\\"b\"}\n"),
        );
        assert!(config.contains("header = \"Authorization: Bearer ark_a\\\"b\"\n"));
        assert!(config.contains("data-raw = \"{\\\"q\\\":\\\"a\\\\\\\"b\\\"}\\n\"\n"));
        assert_eq!(config.lines().count(), 5);
        assert!(!curl_config("https://x", "ark_k", None).contains("data-raw"));
    }

    #[test]
    fn lists_models_with_bearer_header() {
        let (url, server) = serve(vec![reply(
            "200 OK",
            "application/json",
            r#"{"object":"list","data":[{"id":"lite"},{"id":"flash"},{"id":"pro"}]}"#,
        )]);
        let ids = client(&url).list_models(&CancelToken::new()).unwrap();
        assert_eq!(ids, vec!["lite", "flash", "pro"]);
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("GET /v1/models "));
        assert!(
            seen[0]
                .to_lowercase()
                .contains("authorization: bearer ark_test")
        );
    }

    #[test]
    fn html_body_is_never_read_as_json() {
        let (url, server) = serve(vec![reply(
            "200 OK",
            "text/html",
            "<!DOCTYPE HTML><html></html>",
        )]);
        let error = client(&url)
            .get_json(&format!("{url}/v1/models"), &CancelToken::new())
            .unwrap_err();
        assert!(matches!(error, AssistantError::Protocol(_)), "{error:?}");
        server.join().unwrap();
    }

    #[test]
    fn unauthorized_is_a_clean_message() {
        let (url, server) = serve(vec![reply(
            "401 Unauthorized",
            "application/json",
            r#"{"error":{"message":"bad key"}}"#,
        )]);
        let error = client(&url).list_models(&CancelToken::new()).unwrap_err();
        assert!(
            matches!(error, AssistantError::Http { status: 401, .. }),
            "{error:?}"
        );
        assert_eq!(
            human_error(&error, "ARK AI"),
            "API key rejected. Check the key in Settings > ARK AI."
        );
        server.join().unwrap();
    }

    #[test]
    fn html_501_never_reaches_the_user() {
        let html = "<!DOCTYPE HTML><html><body>Not Implemented</body></html>";
        let (url, server) = serve(vec![reply("501 Not Implemented", "text/html", html)]);
        let error = client(&url).list_models(&CancelToken::new()).unwrap_err();
        let text = human_error(&error, "ARK AI");
        assert_eq!(text, "ARK AI had a server error. Try again.");
        assert!(!text.contains('<'));
        server.join().unwrap();
    }

    #[test]
    fn rate_limit_is_explained() {
        let (url, server) = serve(vec![reply(
            "429 Too Many Requests",
            "application/json",
            "{}",
        )]);
        let error = client(&url).list_models(&CancelToken::new()).unwrap_err();
        assert!(human_error(&error, "ARK AI").contains("rate limited"));
        server.join().unwrap();
    }

    #[test]
    fn offline_is_reported_as_unreachable() {
        let error = client("http://127.0.0.1:1")
            .list_models(&CancelToken::new())
            .unwrap_err();
        assert!(matches!(error, AssistantError::Unreachable(_)), "{error:?}");
        assert_eq!(
            human_error(&error, "ARK AI"),
            "Can't reach ARK AI. Check your connection and try again."
        );
    }

    #[test]
    fn streams_deltas_with_prompt_history_model_and_bearer() {
        let (url, server) = serve(vec![sse(&[
            r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"{"choices":[{"delta":{"content":"lo"}}]}"#,
            "[DONE]",
        ])]);
        let history = vec![
            Turn {
                role: "user",
                content: "hi \"there\" \\ ok".into(),
            },
            Turn {
                role: "assistant",
                content: "hey".into(),
            },
        ];
        let mut deltas = Vec::new();
        let text = client(&url)
            .chat("flash", &history, &CancelToken::new(), &mut |d| {
                deltas.push(d.to_owned());
            })
            .unwrap();
        assert_eq!(text, "Hello");
        assert_eq!(deltas, vec!["Hel", "lo"]);
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("POST /v1/chat/completions "));
        assert!(seen[0].contains(r#""stream":true"#));
        assert!(seen[0].contains(r#""model":"flash""#));
        assert!(seen[0].contains(SYSTEM_PROMPT));
        assert!(seen[0].contains(r#"hi \"there\" \\ ok"#));
        assert!(
            seen[0]
                .to_lowercase()
                .contains("authorization: bearer ark_test")
        );
    }

    #[test]
    fn history_is_bounded_to_recent_turns() {
        let history: Vec<Turn> = (0..20)
            .map(|i| Turn {
                role: "user",
                content: format!("turn-{i}"),
            })
            .collect();
        let body = request_body("lite", &history);
        assert!(body.contains("turn-19\""));
        assert!(body.contains("turn-8\""));
        assert!(!body.contains("turn-7\""));
    }

    #[test]
    fn history_text_is_bounded_by_bytes_newest_first() {
        let turn = |role: &'static str, size: usize| Turn {
            role,
            content: "x".repeat(size),
        };
        // Two half-budget turns fit exactly; a third older one would exceed the budget.
        let half = HISTORY_BYTES / 2;
        let history = vec![
            turn("user", half),
            turn("assistant", half),
            turn("user", half),
        ];
        assert_eq!(recent_turns(&history).len(), 2);
        assert_eq!(recent_turns(&history)[1].content.len(), half);
        // The newest turn is sent even when it alone is over the budget.
        let huge = vec![turn("user", 1), turn("user", HISTORY_BYTES * 2)];
        assert_eq!(recent_turns(&huge), &huge[1..]);
        // The turn count still applies to short turns.
        let many: Vec<Turn> = (0..HISTORY_TURNS + 5).map(|_| turn("user", 1)).collect();
        assert_eq!(recent_turns(&many).len(), HISTORY_TURNS);
        assert_eq!(recent_turns(&[]), []);
    }

    #[test]
    fn stream_delta_accumulates_unicode_tokens() {
        let chunks = [
            r#"{"choices":[{"delta":{"content":"Héllo "}}]}"#,
            r#"{"choices":[{"delta":{"content":"🌍"}}]}"#,
        ];
        let mut text = String::new();
        for chunk in chunks {
            text.push_str(&stream_delta(chunk).unwrap().expect("token"));
        }
        assert_eq!(text, "Héllo 🌍");
    }

    #[test]
    fn stream_delta_keeps_malformed_and_empty_chunks_quiet() {
        assert_eq!(
            stream_delta("not json").unwrap_err(),
            AssistantError::Protocol("stream chunk is not JSON".into())
        );
        for chunk in [
            r#"{"choices":[{"delta":{"content":""}}]}"#,
            r#"{"choices":[{"delta":{"role":"assistant"}}]}"#,
            r#"{"choices":[]}"#,
            r"{}",
        ] {
            assert_eq!(stream_delta(chunk).unwrap(), None, "{chunk}");
        }
    }

    #[test]
    fn stream_delta_reports_the_short_error_body() {
        assert_eq!(
            stream_delta(r#"{"error":{"message":"quota exceeded\nlong detail"}}"#).unwrap_err(),
            AssistantError::RunFailed("quota exceeded".into())
        );
        assert_eq!(
            stream_delta(r#"{"error":"unauthorized"}"#).unwrap_err(),
            AssistantError::RunFailed("unauthorized".into())
        );
    }

    #[test]
    fn stream_delta_ignores_later_choices_and_truncates_error() {
        assert_eq!(
            stream_delta(r#"{"choices":[{"delta":{}},{"delta":{"content":"wrong"}}]}"#).unwrap(),
            None
        );
        let long = "x".repeat(MAX_MESSAGE_CHARS + 10);
        let body = format!(r#"{{"error":{{"message":"{long}"}}}}"#);
        assert_eq!(
            stream_delta(&body).unwrap_err(),
            AssistantError::RunFailed("x".repeat(MAX_MESSAGE_CHARS))
        );
    }

    #[test]
    fn non_streaming_json_reply_is_one_delta() {
        let (url, server) = serve(vec![reply(
            "200 OK",
            "application/json",
            r#"{"choices":[{"message":{"role":"assistant","content":"All set."}}]}"#,
        )]);
        let mut deltas = Vec::new();
        let text = client(&url)
            .chat("lite", &[], &CancelToken::new(), &mut |d| {
                deltas.push(d.to_owned());
            })
            .unwrap();
        assert_eq!(text, "All set.");
        assert_eq!(deltas, vec!["All set."]);
        server.join().unwrap();
    }

    #[test]
    fn stream_without_done_keeps_all_text() {
        let (url, server) = serve(vec![sse(&[r#"{"choices":[{"delta":{"content":"ok"}}]}"#])]);
        let text = client(&url)
            .chat("flash", &[], &CancelToken::new(), &mut |_| {})
            .unwrap();
        assert_eq!(text, "ok");
        server.join().unwrap();
    }

    #[test]
    fn stream_error_event_is_a_short_run_failure() {
        let (url, server) = serve(vec![sse(&[
            r#"{"error":{"message":"quota exceeded\nlong detail"}}"#,
        ])]);
        let error = client(&url)
            .chat("flash", &[], &CancelToken::new(), &mut |_| {})
            .unwrap_err();
        assert_eq!(error, AssistantError::RunFailed("quota exceeded".into()));
        assert_eq!(
            human_error(&error, "ARK AI"),
            "ARK AI could not finish: quota exceeded"
        );
        server.join().unwrap();
    }

    #[test]
    fn cancel_before_send_opens_no_connection() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let error = client("http://127.0.0.1:1")
            .chat("flash", &[], &cancel, &mut |_| {})
            .unwrap_err();
        assert_eq!(error, AssistantError::Cancelled);
    }

    #[test]
    fn cancel_mid_stream_stops_after_the_current_piece() {
        let (url, server) = serve(vec![sse(&[r#"{"choices":[{"delta":{"content":"one"}}]}"#])]);
        let cancel = CancelToken::new();
        let mut deltas = 0;
        let error = client(&url)
            .chat("flash", &[], &cancel, &mut |_| {
                deltas += 1;
                cancel.cancel();
            })
            .unwrap_err();
        assert_eq!(error, AssistantError::Cancelled);
        assert_eq!(deltas, 1);
        server.join().unwrap();
    }

    #[test]
    fn cancel_from_a_channel_signal_stops_after_one_piece() {
        // No sockets and no clock: a canned head+event is fed over the same channel the
        // production reader uses, and the sink signals the feeder to cancel after piece one.
        let (tx, rx) = mpsc::channel::<Option<Vec<u8>>>();
        let (signal_tx, signal_rx) = mpsc::channel::<()>();
        let cancel = CancelToken::new();
        let _hook = cancel.on_cancel({
            let tx = tx.clone();
            move || {
                let _ = tx.send(Some(Vec::new()));
            }
        });
        let feeder_cancel = cancel.clone();
        let feeder = thread::spawn(move || {
            tx.send(Some(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\n\n"
                    .to_vec(),
            ))
            .unwrap();
            signal_rx.recv().unwrap();
            feeder_cancel.cancel();
        });
        let mut pieces = 0usize;
        let state = consume_stream(&rx, &cancel, &mut |_| {
            pieces += 1;
            signal_tx.send(()).unwrap();
            Ok(false)
        })
        .unwrap();
        feeder.join().unwrap();
        assert!(state.cancelled);
        assert!(!state.halted);
        assert_eq!(pieces, 1);
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn retryable_only_covers_transient_provider_failures() {
        let cases = [
            (AssistantError::Unreachable("host".into()), true),
            (AssistantError::Timeout, true),
            (AssistantError::Protocol("bad json".into()), true),
            (
                AssistantError::Http {
                    status: 429,
                    message: String::new(),
                },
                true,
            ),
            (
                AssistantError::Http {
                    status: 503,
                    message: String::new(),
                },
                true,
            ),
            (
                AssistantError::Http {
                    status: 401,
                    message: String::new(),
                },
                false,
            ),
            (
                AssistantError::Http {
                    status: 404,
                    message: String::new(),
                },
                false,
            ),
            (AssistantError::Cancelled, false),
            (AssistantError::Config("x".into()), false),
            (AssistantError::NotConfigured("x".into()), false),
            (AssistantError::Io("x".into()), false),
            (AssistantError::RunFailed("x".into()), false),
            (AssistantError::Store("x".into()), false),
            (AssistantError::ChecksumUnavailable("x".into()), false),
            (AssistantError::ChecksumMismatch("x".into()), false),
        ];
        for (error, expected) in cases {
            assert_eq!(error.is_retryable(), expected, "{error:?}");
        }
    }

    #[test]
    fn server_error_text_never_shows_a_key() {
        let value = json!({"error": {"message": "bad key ark_23bR3ryT and sk-abc123"}});
        assert_eq!(
            error_message(&value).as_deref(),
            Some("bad key [key removed] and [key removed]")
        );
        let plain = json!({"error": {"message": "task-runner is busy"}});
        assert_eq!(
            error_message(&plain).as_deref(),
            Some("task-runner is busy")
        );
    }
}
