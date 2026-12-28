//! Blocking usage fetch through the system `curl` binary, via the shared `flamewm_api::curl_get`
//! helper (no HTTP crate is added). Hosts call it on a worker thread.
//!
//! Secrets never reach argv or logs: headers are written to curl's stdin via `--config -`.

use flamewm_api::curl_get;

use crate::{
    ProviderSnapshot, ProviderState, UsageParseError, UsageProvider, UsageWindow,
    parse_claude_usage, parse_codex_usage, parse_commandcode_usage,
};

/// Production endpoints. Tests pass a loopback base URL instead.
pub const CLAUDE_BASE: &str = "https://api.anthropic.com";
pub const CODEX_BASE: &str = "https://chatgpt.com/backend-api";
pub const COMMANDCODE_BASE: &str = "https://api.commandcode.ai";

/// Hard upper bound for one request, so a stalled provider never wedges its worker.
pub const TIMEOUT_SECS: u32 = 10;

/// Bound for the TCP/TLS connect phase alone, so an unreachable host fails fast inside the total
/// bound above. Matches the weather provider's connect bound.
const CONNECT_TIMEOUT_SECS: u32 = 4;

/// Largest usage payload accepted (bytes).
const MAX_BODY_BYTES: u32 = 1_048_576;

/// Fetches one provider's usage. `token` is `None` when the provider is not configured.
/// `account_id` is the Codex account sent as `ChatGPT-Account-Id` when present.
/// Errors are fixed strings: neither the token nor the raw body is ever stored or returned.
#[must_use]
pub fn fetch_snapshot(
    provider: UsageProvider,
    token: Option<&str>,
    account_id: Option<&str>,
    base: &str,
    now: i64,
) -> ProviderSnapshot {
    let state = match (provider, token) {
        (UsageProvider::Codex, Some(token)) => {
            let bearer = format!("Bearer {token}");
            let mut headers = vec![("Authorization", bearer.as_str())];
            if let Some(account) = account_id {
                headers.push(("ChatGPT-Account-Id", account));
            }
            fetch_windows(
                &format!("{base}/wham/usage"),
                &headers,
                parse_codex_usage,
                "unexpected Codex usage response",
            )
        }
        (UsageProvider::Claude, Some(token)) => {
            let bearer = format!("Bearer {token}");
            let headers = [
                ("Authorization", bearer.as_str()),
                ("anthropic-beta", "oauth-2025-04-20"),
            ];
            fetch_windows(
                &format!("{base}/api/oauth/usage"),
                &headers,
                parse_claude_usage,
                "unexpected Claude usage response",
            )
        }
        (UsageProvider::CommandCode, Some(token)) => {
            let bearer = format!("Bearer {token}");
            let headers = [("Authorization", bearer.as_str())];
            fetch_windows(
                &format!("{base}/alpha/billing/credits"),
                &headers,
                parse_commandcode_usage,
                "unexpected Command Code response",
            )
        }
        _ => ProviderState::NotConfigured,
    };
    ProviderSnapshot {
        provider,
        state,
        updated_at: Some(now),
    }
}

/// GET one usage endpoint and parse it. Any failure becomes a fixed error text, never the body.
fn fetch_windows(
    url: &str,
    headers: &[(&str, &str)],
    parse: fn(&str) -> Result<Vec<UsageWindow>, UsageParseError>,
    unexpected: &'static str,
) -> ProviderState {
    request(url, headers)
        .and_then(|body| parse(&body).map_err(|_| unexpected))
        .map_or_else(ProviderState::Failed, ProviderState::Ready)
}

/// GET `url` with `headers` through the shared curl helper. The protocol follows the URL scheme;
/// production endpoints are `https`, and `http` is only reachable through an explicit test base.
fn request(url: &str, headers: &[(&str, &str)]) -> Result<String, &'static str> {
    curl_get::get(&curl_get::Request {
        url,
        headers,
        max_time_secs: TIMEOUT_SECS,
        connect_timeout_secs: Some(CONNECT_TIMEOUT_SECS),
        max_bytes: u64::from(MAX_BODY_BYTES),
    })
    .map_err(curl_get::GetError::message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// Serves one canned response on loopback and reports the request head to the test.
    /// `hold_secs > 0` accepts the request and stalls without answering.
    fn serve(
        status: &'static str,
        body: &'static str,
        hold_secs: u64,
    ) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Some(Ok(mut stream)) = listener.incoming().next() {
                let mut head = vec![0u8; 4096];
                let n = stream.read(&mut head).unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&head[..n]).into_owned());
                if hold_secs > 0 {
                    std::thread::sleep(std::time::Duration::from_secs(hold_secs));
                    return;
                }
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (base, rx)
    }

    const CLAUDE_BODY: &str =
        r#"{"five_hour":{"utilization":12,"resets_at":"2026-11-12T10:00:00Z"}}"#;

    #[test]
    fn claude_snapshot_sends_bearer_and_beta_header_to_base() {
        let (base, seen) = serve("200 OK", CLAUDE_BODY, 0);
        let snap = fetch_snapshot(
            UsageProvider::Claude,
            Some("fixture-token"),
            None,
            &base,
            42,
        );
        let head = seen.recv().unwrap().to_ascii_lowercase();
        assert!(head.starts_with("get /api/oauth/usage"), "{head}");
        assert!(
            head.contains("authorization: bearer fixture-token"),
            "{head}"
        );
        assert!(head.contains("anthropic-beta: oauth-2025-04-20"), "{head}");
        assert_eq!(snap.updated_at, Some(42));
        let ProviderState::Ready(windows) = snap.state else {
            panic!("expected Ready")
        };
        assert_eq!(windows[0].used_percent, 12.0);
    }

    #[test]
    fn codex_snapshot_sends_bearer_and_account_header_to_base() {
        const CODEX_BODY: &str = r#"{"rate_limit":{"primary_window":{"used_percent":37.5,"limit_window_seconds":18000,"reset_at":1000}}}"#;
        let (base, seen) = serve("200 OK", CODEX_BODY, 0);
        let snap = fetch_snapshot(
            UsageProvider::Codex,
            Some("codex-fixture"),
            Some("acct-1"),
            &base,
            7,
        );
        let head = seen.recv().unwrap().to_ascii_lowercase();
        assert!(head.starts_with("get /wham/usage"), "{head}");
        assert!(
            head.contains("authorization: bearer codex-fixture"),
            "{head}"
        );
        assert!(head.contains("chatgpt-account-id: acct-1"), "{head}");
        let ProviderState::Ready(windows) = snap.state else {
            panic!("expected Ready")
        };
        assert_eq!(windows[0].used_percent, 37.5);
    }

    #[test]
    fn missing_token_is_not_configured_without_network() {
        let snap = fetch_snapshot(
            UsageProvider::CommandCode,
            None,
            None,
            "http://127.0.0.1:9",
            1,
        );
        assert_eq!(snap.state, ProviderState::NotConfigured);
    }

    #[test]
    fn http_error_becomes_failed_without_leaking_token() {
        let (base, _seen) = serve("401 Unauthorized", r#"{"error":"echo"}"#, 0);
        let snap = fetch_snapshot(UsageProvider::Claude, Some("fixture-token"), None, &base, 1);
        let ProviderState::Failed(message) = snap.state else {
            panic!("expected Failed")
        };
        assert!(!message.contains("fixture-token"));
    }

    #[test]
    fn stalled_server_times_out() {
        let (base, _seen) = serve("200 OK", CLAUDE_BODY, 30);
        let started = std::time::Instant::now();
        assert!(request(&format!("{base}/x"), &[]).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(u64::from(TIMEOUT_SECS) + 5));
    }

    #[test]
    fn header_values_with_quotes_are_refused() {
        let headers = [("Authorization", "Bearer a\"b")];
        assert_eq!(
            request("http://127.0.0.1:9/x", &headers),
            Err("credential contains unsupported characters")
        );
    }
}
