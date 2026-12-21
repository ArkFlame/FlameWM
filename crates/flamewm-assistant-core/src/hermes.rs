//! Hermes proxy provider: an OpenAI-compatible server on loopback. It is detected by a short
//! probe and never installed, started or configured from here.

use std::time::Duration;

use serde_json::Value;

use crate::CancelToken;
use crate::openai::{Endpoint, OpenAiClient};

pub const PROXY_BASE_URL: &str = "http://127.0.0.1:8645/v1";
/// Test hook: a loopback base URL that replaces `PROXY_BASE_URL`. Other hosts are ignored.
pub const BASE_URL_ENV: &str = "FLAMEWM_ASSISTANT_PROXY_URL";
pub const LABEL: &str = "Hermes proxy";
/// The proxy accepts any bearer token. This one only identifies the app.
const BEARER: &str = "flamewm-assistant";
/// Limit for each probe request. Loopback answers well inside this; a silent port fails fast.
const PROBE_LIMIT: Duration = Duration::from_millis(300);

/// True for an `http://` loopback base. The host must end at `:`, `/` or the string end, so
/// `http://localhost.example` is refused. The authority (up to the first `/`) must not hold `@`,
/// so `http://localhost:80@evil.example/` (host `evil.example`) is refused.
pub(crate) fn is_loopback_base(value: &str) -> bool {
    ["http://127.0.0.1", "http://localhost"].iter().any(|host| {
        value.strip_prefix(host).is_some_and(|rest| {
            let authority_ok = !rest.split('/').next().unwrap_or_default().contains('@');
            (rest.is_empty() || rest.starts_with([':', '/'])) && authority_ok
        })
    })
}

/// The proxy base URL in use: the loopback test hook when set, otherwise `PROXY_BASE_URL`.
pub fn base_url() -> String {
    std::env::var(BASE_URL_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| is_loopback_base(value))
        .unwrap_or_else(|| PROXY_BASE_URL.to_owned())
}

/// Endpoint for chat and model listing. No time limit, because replies stream.
pub fn endpoint(base_url: &str) -> Endpoint {
    Endpoint {
        label: LABEL,
        base_url: base_url.to_owned(),
        bearer: BEARER.to_owned(),
        max_time: None,
    }
}

/// Health body of a Hermes model proxy. The agent server reports `platform` and is not a proxy.
/// `authenticated: false` means the proxy has no upstream login yet.
pub fn is_proxy_health(health: &Value) -> bool {
    health.get("status").and_then(Value::as_str) == Some("ok")
        && health.get("platform").is_none()
        && health
            .get("upstream")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        && health.get("authenticated").and_then(Value::as_bool) != Some(false)
}

/// Accepts a model list only when a usable proxy returned at least one id.
fn accepted_models(models: Option<Vec<String>>) -> Option<Vec<String>> {
    models.filter(|ids| !ids.is_empty())
}

/// Checks whether a Hermes model proxy answers at `base_url` and returns its model ids.
/// `None` means nothing usable is there: refused, slow, HTML, the agent server, or not logged in.
pub fn probe(base_url: &str, cancel: &CancelToken) -> Option<Vec<String>> {
    let mut ep = endpoint(base_url);
    ep.max_time = Some(PROBE_LIMIT);
    let client = OpenAiClient::new(ep).ok()?;
    let root = base_url.trim_end_matches('/').trim_end_matches("/v1");
    let health = client.get_json(&format!("{root}/health"), cancel).ok()?;
    if !is_proxy_health(&health) {
        return None;
    }
    accepted_models(client.list_models(cancel).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::SseParser;
    use crate::test_support::{reply, serve, serve_prompt, sse};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    const GOOD_HEALTH: &str = r#"{"status":"ok","upstream":"Nous Portal","authenticated":true}"#;
    const MODELS: &str = r#"{"data":[{"id":"a/b:free"},{"id":"c/d"}]}"#;
    /// Hard bound for the two real loopback tests; canned tests need none.
    const TEST_TIMEOUT: Duration = Duration::from_secs(2);

    fn json(text: &str) -> Option<Value> {
        serde_json::from_str(text).ok()
    }

    fn bounded<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let _ = tx.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)));
        });
        match rx.recv_timeout(TEST_TIMEOUT) {
            Ok(Ok(value)) => {
                let _ = worker.join();
                value
            }
            Ok(Err(payload)) => {
                let _ = worker.join();
                std::panic::resume_unwind(payload);
            }
            Err(error) => panic!("bounded test work did not finish: {error}"),
        }
    }

    fn bounded_join<T: Send + 'static>(worker: thread::JoinHandle<T>) -> T {
        bounded(move || match worker.join() {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        })
    }

    fn bounded_probe(base_url: &str) -> Option<Vec<String>> {
        let url = base_url.to_owned();
        bounded(move || probe(&url, &CancelToken::new()))
    }

    /// An ephemeral loopback port that is already closed when probed.
    fn closed_loopback_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("address");
        drop(listener);
        format!("http://{address}/v1")
    }

    #[test]
    fn loopback_hook_refuses_hosts_that_only_start_with_loopback() {
        assert!(is_loopback_base("http://127.0.0.1:8645/v1"));
        assert!(is_loopback_base("http://localhost/v1"));
        assert!(is_loopback_base("http://127.0.0.1:8645/v1"));
        assert!(is_loopback_base("http://localhost"));
        assert!(!is_loopback_base("http://localhost:80@evil.example"));
        assert!(!is_loopback_base("http://127.0.0.1@evil"));
        assert!(!is_loopback_base("http://127.0.0.1.evil.example/v1"));
        assert!(!is_loopback_base("http://localhost.evil.example/v1"));
        assert!(!is_loopback_base("https://127.0.0.1/v1"));
    }

    #[test]
    fn health_rules_accept_only_a_model_proxy() {
        let ok: Value = serde_json::from_str(GOOD_HEALTH).unwrap();
        assert!(is_proxy_health(&ok));
        let agent: Value =
            serde_json::from_str(r#"{"status":"ok","platform":"hermes-agent","upstream":"x"}"#)
                .unwrap();
        assert!(!is_proxy_health(&agent));
        let logged_out: Value = serde_json::from_str(
            r#"{"status":"ok","upstream":"Nous Portal","authenticated":false}"#,
        )
        .unwrap();
        assert!(!is_proxy_health(&logged_out));
        let no_upstream: Value = serde_json::from_str(r#"{"status":"ok"}"#).unwrap();
        assert!(!is_proxy_health(&no_upstream));
        let down: Value = serde_json::from_str(r#"{"status":"down","upstream":"x"}"#).unwrap();
        assert!(!is_proxy_health(&down));
    }

    #[test]
    fn probe_finds_a_proxy_and_its_models() {
        let health = json(GOOD_HEALTH).expect("canned health is JSON");
        let models = json(MODELS).expect("canned model list is JSON");
        assert!(is_proxy_health(&health));
        let ids: Vec<String> = models["data"]
            .as_array()
            .expect("model array")
            .iter()
            .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            accepted_models(Some(ids)),
            Some(vec!["a/b:free".into(), "c/d".into()])
        );
    }

    #[test]
    fn probe_over_loopback_finds_a_proxy_and_its_models() {
        let (url, server) = serve_prompt(vec![
            reply("200 OK", "application/json", GOOD_HEALTH),
            reply("200 OK", "application/json", MODELS),
        ]);
        let result = bounded(move || probe(&format!("{url}/v1"), &CancelToken::new()));
        assert_eq!(result, Some(vec!["a/b:free".into(), "c/d".into()]));
        bounded_join(server);
    }

    #[test]
    fn probe_rejects_html_and_agent_servers() {
        let (url, server) = serve_prompt(vec![reply(
            "200 OK",
            "text/html",
            "<!DOCTYPE HTML><html></html>",
        )]);
        assert_eq!(bounded_probe(&format!("{url}/v1")), None);
        bounded_join(server);

        let (url, server) = serve_prompt(vec![reply(
            "200 OK",
            "application/json",
            r#"{"status":"ok","platform":"hermes-agent","upstream":"x"}"#,
        )]);
        assert_eq!(bounded_probe(&format!("{url}/v1")), None);
        bounded_join(server);

        // The same decision on canned values stays pure and socket-free.
        assert!(json("<!DOCTYPE HTML><html></html>").is_none());
        let agent = json(r#"{"status":"ok","platform":"hermes-agent","upstream":"x"}"#);
        assert!(agent.is_some_and(|value| !is_proxy_health(&value)));
    }

    #[test]
    fn probe_rejects_non_json_model_lists() {
        let (url, server) = serve_prompt(vec![
            reply("200 OK", "application/json", GOOD_HEALTH),
            reply("200 OK", "text/html", "<html>nope</html>"),
        ]);
        assert_eq!(bounded_probe(&format!("{url}/v1")), None);
        bounded_join(server);
        assert!(json("<html>nope</html>").is_none());
        assert_eq!(accepted_models(None), None);
    }

    #[test]
    fn probe_with_no_response_is_none() {
        assert_eq!(bounded_probe(&closed_loopback_url()), None);
        assert_eq!(accepted_models(None), None);
    }

    #[test]
    fn chat_streams_through_the_proxy_with_a_dummy_bearer() {
        let ep = endpoint(PROXY_BASE_URL);
        assert_eq!(ep.label, LABEL);
        assert_eq!(ep.bearer, BEARER);
        let mut parser = SseParser::default();
        let mut frames = Vec::new();
        parser.feed(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n",
            &mut frames,
        );
        assert_eq!(frames.len(), 2);
        assert!(frames[0].contains("\"hi\""));
        assert_eq!(frames[1], "[DONE]");
    }

    #[test]
    fn chat_over_loopback_uses_the_dummy_bearer() {
        let (url, server) = serve(vec![sse(&[
            r#"{"choices":[{"delta":{"content":"hi"}}]}"#,
            "[DONE]",
        ])]);
        let base = format!("{url}/v1");
        let text = bounded(move || {
            let client = OpenAiClient::new(endpoint(&base)).unwrap();
            let mut seen = String::new();
            client
                .chat("c/d", &[], &CancelToken::new(), &mut |piece| {
                    seen.push_str(piece);
                })
                .unwrap();
            seen
        });
        assert_eq!(text, "hi");
        let seen = bounded_join(server);
        assert!(seen[0].starts_with("POST /v1/chat/completions "));
        assert!(
            seen[0]
                .to_lowercase()
                .contains("authorization: bearer flamewm-assistant")
        );
    }
}
