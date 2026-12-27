//! Buffered HTTP GET through the system `curl` binary, shared by the usage and weather fetchers
//! so that no HTTP crate is linked.
//!
//! The URL is a command argument and carries no secret. Request headers, which hold credentials,
//! are written to curl's stdin with `--config -`, so they never appear in argv. No shell runs,
//! stderr is discarded, and a failed request yields a fixed [`GetError`], never the body.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

/// curl's exit status for "maximum file size exceeded" (`CURLE_FILESIZE_EXCEEDED`).
const EXIT_FILESIZE_EXCEEDED: i32 = 63;

/// True for text that cannot sit inside a quoted curl config value: quotes, backslashes and every
/// control character (newlines included), so no value can end its config line early. Refused, not
/// escaped.
fn unsafe_config_text(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() || c == '"' || c == '\\')
}

/// One GET. Every limit applies to the whole request; the body cap is enforced here as well as
/// by curl's `--max-filesize`, which only sees a declared length.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// Must start with `https://`, or with `http://` for a loopback test base.
    pub url: &'a str,
    /// `(name, value)` pairs. A name or value with a quote, backslash or control character is
    /// refused.
    pub headers: &'a [(&'a str, &'a str)],
    /// Whole-transfer limit, in seconds.
    pub max_time_secs: u32,
    /// Connect-phase limit, in seconds, when a tighter one is wanted.
    pub connect_timeout_secs: Option<u32>,
    /// Largest accepted body, in bytes.
    pub max_bytes: u64,
}

/// Why a GET produced no body. Each message is fixed text: never the body, never a header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GetError {
    /// curl is missing or could not be started.
    Spawn,
    /// The URL is neither `https` nor loopback `http`, or a header would break the config syntax.
    Refused,
    /// A header value holds a character that cannot be written into the config.
    Credential,
    /// The body is larger than `max_bytes`.
    TooLarge,
    /// curl failed, timed out or answered with an HTTP error status (`--fail`).
    Transport,
    /// The body is not UTF-8.
    NotUtf8,
}

impl GetError {
    /// The fixed text for a user-facing message.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Spawn => "curl is not available",
            Self::Refused => "request refused",
            Self::Credential => "credential contains unsupported characters",
            Self::TooLarge => "response body was too large",
            Self::Transport => "request failed or timed out",
            Self::NotUtf8 => "response was not UTF-8",
        }
    }
}

/// Runs one GET and returns the body as UTF-8.
pub fn get(request: &Request<'_>) -> Result<String, GetError> {
    let proto = if request.url.starts_with("https://") {
        "=https"
    } else if is_loopback_http(request.url) {
        "=http"
    } else {
        return Err(GetError::Refused);
    };
    let config = config_block(request.headers)?;
    let max_time = request.max_time_secs.to_string();
    let max_bytes = request.max_bytes.to_string();
    let connect = request.connect_timeout_secs.map(|secs| secs.to_string());
    let mut command = Command::new("curl");
    command
        // `--disable` must be the first argument, or curl would still read the user's ~/.curlrc.
        .args([
            "--disable",
            "--silent",
            "--globoff",
            "--fail",
            "--max-time",
            max_time.as_str(),
            "--max-filesize",
            max_bytes.as_str(),
            "--proto",
            proto,
            "--proto-redir",
            proto,
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(secs) = connect.as_deref() {
        command.args(["--connect-timeout", secs]);
    }
    let mut child = command
        .arg(request.url)
        .spawn()
        .map_err(|_| GetError::Spawn)?;
    // Writing and then closing stdin gives curl its config and EOF. A curl that exited before
    // reading it (EPIPE) must still be reaped.
    let sent = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(config.as_bytes()).is_ok());
    if !sent {
        let _ = child.kill();
        let _ = child.wait();
        return Err(GetError::Transport);
    }
    let mut buffer = Vec::new();
    let cap = request.max_bytes.saturating_add(1);
    let read = child
        .stdout
        .take()
        .is_some_and(|out| out.take(cap).read_to_end(&mut buffer).is_ok());
    if !read || buffer.len() as u64 > request.max_bytes {
        let _ = child.kill();
        let _ = child.wait();
        return Err(if read {
            GetError::TooLarge
        } else {
            GetError::Transport
        });
    }
    let status = child.wait().map_err(|_| GetError::Transport)?;
    if status.code() == Some(EXIT_FILESIZE_EXCEEDED) {
        return Err(GetError::TooLarge);
    }
    if !status.success() {
        return Err(GetError::Transport);
    }
    String::from_utf8(buffer).map_err(|_| GetError::NotUtf8)
}

/// True for an `http://` URL whose host is loopback. Headers carry credentials, so plain HTTP is
/// never allowed to another host. Userinfo (`@`) is refused so `localhost:80@host` cannot pass.
fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host),
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// The curl config read from stdin: one `header` line per request header.
fn config_block(headers: &[(&str, &str)]) -> Result<String, GetError> {
    let mut config = String::new();
    for (name, value) in headers {
        if unsafe_config_text(name) || unsafe_config_text(value) {
            return Err(GetError::Credential);
        }
        config.push_str(&format!("header = \"{name}: {value}\"\n"));
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::{GetError, Request, get};

    #[test]
    fn plain_http_is_limited_to_loopback() {
        assert!(super::is_loopback_http("http://127.0.0.1:8080/x"));
        assert!(super::is_loopback_http("http://localhost/x"));
        assert!(super::is_loopback_http("http://[::1]:9/x"));
        assert!(!super::is_loopback_http("http://example.com/x"));
        assert!(!super::is_loopback_http(
            "http://localhost:80@example.com/x"
        ));
        assert!(!super::is_loopback_http("http://127.0.0.1.example.com/"));
        assert!(!super::is_loopback_http("ftp://127.0.0.1/"));
    }

    #[test]
    fn other_schemes_are_refused_before_spawning() {
        let request = Request {
            url: "file:///etc/passwd",
            headers: &[],
            max_time_secs: 1,
            connect_timeout_secs: None,
            max_bytes: 16,
        };
        assert_eq!(get(&request), Err(GetError::Refused));
    }

    #[test]
    fn header_text_that_could_break_the_config_is_refused_before_spawning() {
        for bad in ["a\"b", "a\\b", "a\nb", "a\rb", "a\tb", "a\0b"] {
            let headers = [("X-Test", bad)];
            let request = Request {
                url: "https://example.invalid/",
                headers: &headers,
                max_time_secs: 1,
                connect_timeout_secs: None,
                max_bytes: 16,
            };
            assert_eq!(get(&request), Err(GetError::Credential), "{bad:?}");
        }
    }
}
