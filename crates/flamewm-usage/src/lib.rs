//! Pure AI-subscription usage model. No I/O: hosts fetch payloads and hand them here.
//!
//! Reference: `.vendor/CodexBar-main/Sources/CodexBarCore/Providers/Codex/CodexOAuth/CodexOAuthUsageFetcher.swift`
//! (`wham/usage` payload: `rate_limit.primary_window` / `secondary_window`, each with
//! `used_percent`, `reset_at` (unix seconds) and `limit_window_seconds`).

use std::path::{Path, PathBuf};

use serde_json::Value;

mod fetch;
pub use fetch::{CLAUDE_BASE, CODEX_BASE, COMMANDCODE_BASE, TIMEOUT_SECS, fetch_snapshot};

/// What the card shows for one provider. `Failed` carries a fixed, secret-free reason.
#[derive(Clone, Debug, PartialEq)]
pub enum ProviderState {
    NotConfigured,
    Ready(Vec<UsageWindow>),
    Failed(&'static str),
}

/// Typed per-provider result handed from the fetch worker to the shell.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderSnapshot {
    pub provider: UsageProvider,
    pub state: ProviderState,
    /// Unix seconds when the fetch finished.
    pub updated_at: Option<i64>,
}

/// The override directory when it is set and non-empty, else `<home>/<default>`.
fn resolve_config_dir(home: &Path, override_dir: Option<&str>, default: &str) -> PathBuf {
    override_dir
        .filter(|d| !d.is_empty())
        .map_or_else(|| home.join(default), PathBuf::from)
}

/// Access token for Claude from `$CLAUDE_CONFIG_DIR/.credentials.json`, else `<home>/.claude/.credentials.json`.
/// Reads only that file; returns `None` when it is missing or unreadable.
#[must_use]
pub fn claude_token(home: &Path, config_dir: Option<&str>) -> Option<String> {
    let dir = resolve_config_dir(home, config_dir, ".claude");
    let body = flamewm_api::safe_config::read_text(&dir.join(".credentials.json")).ok()?;
    parse_claude_credentials(&body)
}

/// Command Code API key from `COMMAND_CODE_API_KEY`, trimmed; `None` when empty or unset.
#[must_use]
pub fn commandcode_token(api_key: Option<&str>) -> Option<String> {
    api_key
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
}

/// Codex OAuth credentials from `$CODEX_HOME/auth.json`, else `<home>/.codex/auth.json`, as
/// `CodexBar` reads them: `tokens.access_token` plus the optional `tokens.account_id`. Reads only
/// that file; `None` when it is missing, unreadable or has no access token.
#[must_use]
pub fn codex_credentials(
    home: &Path,
    codex_home: Option<&str>,
) -> Option<(String, Option<String>)> {
    let dir = resolve_config_dir(home, codex_home, ".codex");
    let text = flamewm_api::safe_config::read_text(&dir.join("auth.json")).ok()?;
    let root: Value = serde_json::from_str(&text).ok()?;
    let tokens = root.get("tokens")?;
    let token = tokens.get("access_token")?.as_str()?.trim();
    if token.is_empty() {
        return None;
    }
    let account = tokens
        .get("account_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_owned);
    Some((token.to_owned(), account))
}

/// Providers the usage card can show. `Codex`, `Claude` and `CommandCode` have fetch sources;
/// `OpenCodeGo` and `OpenDesign` have none and stay "not configured".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageProvider {
    Codex,
    Claude,
    OpenCodeGo,
    CommandCode,
    OpenDesign,
}

impl UsageProvider {
    pub const ALL: [Self; 5] = [
        Self::Codex,
        Self::Claude,
        Self::OpenCodeGo,
        Self::CommandCode,
        Self::OpenDesign,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT / Codex",
            Self::Claude => "Claude",
            Self::OpenCodeGo => "OpenCode Go",
            Self::CommandCode => "Command Code",
            Self::OpenDesign => "OpenDesign",
        }
    }
}

/// One rate-limit lane, for example the 5-hour session or the weekly allowance.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageWindow {
    /// Percent used, clamped to 0..=100 for display.
    pub used_percent: f64,
    /// Length of the window in seconds, when the provider reports it.
    pub window_seconds: Option<i64>,
    /// Reset instant in unix seconds, when the provider reports it.
    pub resets_at: Option<i64>,
}

impl UsageWindow {
    /// Human name for the lane, derived from its length: `session` (<= 6 h), `weekly` (>= 6 days), else `window`.
    #[must_use]
    pub fn lane_name(&self) -> &'static str {
        match self.window_seconds {
            Some(s) if s <= 6 * 3600 => "session",
            Some(s) if s >= 6 * 86_400 => "weekly",
            _ => "window",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum UsageParseError {
    /// The payload is not JSON.
    Malformed,
    /// The payload is JSON but has no usable rate-limit lane.
    NoWindows,
}

/// Parses a Codex `wham/usage` payload into its primary and secondary lanes.
/// Lanes missing `used_percent` are skipped; a payload with no lanes is `NoWindows`.
pub fn parse_codex_usage(body: &str) -> Result<Vec<UsageWindow>, UsageParseError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageParseError::Malformed)?;
    let limits = root.get("rate_limit").ok_or(UsageParseError::NoWindows)?;
    let windows: Vec<UsageWindow> = ["primary_window", "secondary_window"]
        .iter()
        .filter_map(|key| limits.get(*key))
        .filter_map(codex_window)
        .collect();
    if windows.is_empty() {
        return Err(UsageParseError::NoWindows);
    }
    Ok(windows)
}

fn codex_window(lane: &Value) -> Option<UsageWindow> {
    let used = lane.get("used_percent")?.as_f64()?;
    Some(UsageWindow {
        used_percent: used.clamp(0.0, 100.0),
        window_seconds: lane.get("limit_window_seconds").and_then(Value::as_i64),
        resets_at: lane.get("reset_at").and_then(Value::as_i64),
    })
}

/// Reset text for the card: `resets in 2h 5m`, `resets in 3d 4h`, `resets now`, or `None` when unknown.
#[must_use]
pub fn reset_countdown(now: i64, resets_at: Option<i64>) -> Option<String> {
    // Saturating: `resets_at` is provider JSON; i64::MIN must not overflow (debug panic).
    let remaining = resets_at?.saturating_sub(now);
    if remaining <= 0 {
        return Some("resets now".to_owned());
    }
    let minutes = remaining.saturating_add(59) / 60;
    let (days, hours, mins) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    Some(match (days, hours) {
        (0, 0) => format!("resets in {mins}m"),
        (0, _) => format!("resets in {hours}h {mins}m"),
        _ => format!("resets in {days}d {hours}h"),
    })
}

/// Claude OAuth usage (`GET https://api.anthropic.com/api/oauth/usage`, header `anthropic-beta: oauth-2025-04-20`).
/// Reference: `.vendor/CodexBar-main/Sources/CodexBarCore/Providers/Claude/ClaudeOAuth/ClaudeOAuthUsageFetcher.swift`.
/// Lanes: `five_hour` (5 h) and `seven_day` (7 d); `utilization` is percent, `resets_at` is RFC 3339.
pub fn parse_claude_usage(body: &str) -> Result<Vec<UsageWindow>, UsageParseError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageParseError::Malformed)?;
    let windows: Vec<UsageWindow> = [("five_hour", 5 * 3600), ("seven_day", 7 * 86_400)]
        .iter()
        .filter_map(|(key, seconds)| {
            let lane = root.get(*key)?;
            Some(UsageWindow {
                used_percent: lane.get("utilization")?.as_f64()?.clamp(0.0, 100.0),
                window_seconds: Some(*seconds),
                resets_at: lane
                    .get("resets_at")
                    .and_then(Value::as_str)
                    .and_then(rfc3339_unix),
            })
        })
        .collect();
    if windows.is_empty() {
        return Err(UsageParseError::NoWindows);
    }
    Ok(windows)
}

/// Access token from the Claude CLI credentials file (`claudeAiOauth.accessToken`).
/// The file lives at `$CLAUDE_CONFIG_DIR/.credentials.json`, or `~/.claude/.credentials.json` when unset.
#[must_use]
pub fn parse_claude_credentials(body: &str) -> Option<String> {
    let root: Value = serde_json::from_str(body).ok()?;
    let token = root.get("claudeAiOauth")?.get("accessToken")?.as_str()?;
    (!token.is_empty()).then(|| token.to_owned())
}

/// Whether a provider has a login on disk. Judged from local files only: no request is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialState {
    /// No token, key or credentials file was found.
    Missing,
    /// A usable token or key is present.
    Present,
    /// A Claude login is present but its `expiresAt` is in the past. The account is still linked,
    /// so it counts as configured and the card shows the fetch outcome (e.g. an auth failure).
    Expired,
}

/// Widget decision: the AI usage widget shows when at least one enabled provider has any login,
/// expired or not. Missing providers never count, so a partial set still shows the widget.
#[must_use]
pub fn widget_visible(states: &[CredentialState]) -> bool {
    states
        .iter()
        .any(|state| *state != CredentialState::Missing)
}

/// Login state from the Claude CLI credentials body. `expiresAt` is unix milliseconds; a token
/// at or past it is `Expired`, and an unparseable or token-less body is `Missing`.
#[must_use]
pub fn parse_claude_credential_state(body: &str, now_ms: i64) -> CredentialState {
    // One JSON parse: the token check and `expiresAt` read the same `claudeAiOauth` object.
    let Ok(root) = serde_json::from_str::<Value>(body) else {
        return CredentialState::Missing;
    };
    let oauth = root.get("claudeAiOauth");
    let has_token = oauth
        .and_then(|oauth| oauth.get("accessToken"))
        .and_then(Value::as_str)
        .is_some_and(|token| !token.is_empty());
    if !has_token {
        return CredentialState::Missing;
    }
    let expires_at = oauth
        .and_then(|oauth| oauth.get("expiresAt"))
        .and_then(Value::as_i64);
    match expires_at {
        Some(expires) if expires <= now_ms => CredentialState::Expired,
        _ => CredentialState::Present,
    }
}

/// Claude login state read from `$CLAUDE_CONFIG_DIR/.credentials.json` (or `<home>/.claude`).
#[must_use]
pub fn claude_credential_state(
    home: &Path,
    config_dir: Option<&str>,
    now_ms: i64,
) -> CredentialState {
    let dir = resolve_config_dir(home, config_dir, ".claude");
    flamewm_api::safe_config::read_text(&dir.join(".credentials.json"))
        .map_or(CredentialState::Missing, |body| {
            parse_claude_credential_state(&body, now_ms)
        })
}

/// Command Code billing (`GET https://api.commandcode.ai/alpha/billing/credits`, `Authorization: Bearer <key>`).
/// Lanes come from `windowLimits.fiveHour` / `windowLimits.weekly` (under `data` or the root), each with
/// `used`, `cap` and `resetAt`. A lane without a positive `cap` is skipped.
/// Reference: `.vendor/CodexBar-main/Sources/CodexBarCore/Providers/CommandCode/CommandCodeUsageFetcher.swift`.
pub fn parse_commandcode_usage(body: &str) -> Result<Vec<UsageWindow>, UsageParseError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageParseError::Malformed)?;
    let root = root.get("data").unwrap_or(&root);
    let limits = root
        .get("windowLimits")
        .or_else(|| root.get("credits").and_then(|c| c.get("windowLimits")))
        .ok_or(UsageParseError::NoWindows)?;
    let windows: Vec<UsageWindow> = [("fiveHour", 5 * 3600), ("weekly", 7 * 86_400)]
        .iter()
        .filter_map(|(key, seconds)| {
            let lane = limits.get(*key)?;
            let cap = lane.get("cap")?.as_f64().filter(|c| *c > 0.0)?;
            let used = lane.get("used").and_then(Value::as_f64).unwrap_or(0.0);
            Some(UsageWindow {
                used_percent: (used / cap * 100.0).clamp(0.0, 100.0),
                window_seconds: Some(*seconds),
                resets_at: lane
                    .get("resetAt")
                    .and_then(Value::as_str)
                    .and_then(rfc3339_unix),
            })
        })
        .collect();
    if windows.is_empty() {
        return Err(UsageParseError::NoWindows);
    }
    Ok(windows)
}

/// Proof seam (`FLAMEWM_USAGE_FIXTURE`): a JSON array of snapshots, so the card can be proven
/// with no network and no credentials. Shape:
/// `[{"provider":"claude","state":"ready","windows":[{"used_percent":37,"window_seconds":18000,"resets_at":1000}]},
///   {"provider":"command_code","state":"not_configured"},{"provider":"claude","state":"failed"}]`
/// Unknown providers are skipped. A `ready` entry with no usable window becomes `Failed`.
pub fn parse_fixture(body: &str, now: i64) -> Result<Vec<ProviderSnapshot>, UsageParseError> {
    let root: Value = serde_json::from_str(body).map_err(|_| UsageParseError::Malformed)?;
    let entries = root.as_array().ok_or(UsageParseError::Malformed)?;
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let provider = match entry.get("provider")?.as_str()? {
                "codex" => UsageProvider::Codex,
                "claude" => UsageProvider::Claude,
                "opencode_go" => UsageProvider::OpenCodeGo,
                "command_code" => UsageProvider::CommandCode,
                "opendesign" => UsageProvider::OpenDesign,
                _ => return None,
            };
            let state = match entry.get("state")?.as_str()? {
                "ready" => {
                    let windows: Vec<UsageWindow> = entry
                        .get("windows")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(fixture_window)
                        .collect();
                    if windows.is_empty() {
                        ProviderState::Failed("no usage windows")
                    } else {
                        ProviderState::Ready(windows)
                    }
                }
                "failed" => ProviderState::Failed("fixture failure"),
                _ => ProviderState::NotConfigured,
            };
            Some(ProviderSnapshot {
                provider,
                state,
                updated_at: Some(now),
            })
        })
        .collect())
}

fn fixture_window(lane: &Value) -> Option<UsageWindow> {
    Some(UsageWindow {
        used_percent: lane.get("used_percent")?.as_f64()?.clamp(0.0, 100.0),
        window_seconds: lane.get("window_seconds").and_then(Value::as_i64),
        resets_at: lane.get("resets_at").and_then(Value::as_i64),
    })
}

/// A non-empty all-ASCII-digit field as a number. Signs and spaces are rejected, unlike `parse`.
fn digits(field: &str) -> Option<i64> {
    if !field.is_empty() && field.bytes().all(|c| c.is_ascii_digit()) {
        field.parse::<i64>().ok()
    } else {
        None
    }
}

/// Days in `month` (1-12) of `year`, Gregorian leap rule.
fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Unix seconds for an RFC 3339 timestamp such as `2026-11-12T10:00:00.123Z` or `...+02:00`
/// (`+HHMM` too). Fields are digits only and range-checked, so malformed data yields `None`
/// rather than a finite but wrong instant.
#[must_use]
pub fn rfc3339_unix(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |range: std::ops::Range<usize>| digits(text.get(range)?);
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = &text[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        rest = frac.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            // `rest` starts with an ASCII sign, so byte 1 is a char boundary.
            let body = &rest[1..];
            let (oh, om) = match body.len() {
                5 if body.as_bytes()[2] == b':' => {
                    (digits(body.get(0..2)?)?, digits(body.get(3..5)?)?)
                }
                4 => (digits(body.get(0..2)?)?, digits(body.get(2..4)?)?),
                _ => return None,
            };
            if oh > 23 || om > 59 {
                return None;
            }
            sign * (oh * 3600 + om * 60)
        }
    };
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_FIXTURE: &str = r#"{"five_hour":{"utilization":37.5,"resets_at":"2026-11-12T10:00:00.000000+00:00"},
        "seven_day":{"utilization":104,"resets_at":"2026-11-15T00:00:00Z"},"extra_usage":null}"#;

    #[test]
    fn claude_usage_maps_five_hour_and_seven_day() {
        let w = parse_claude_usage(CLAUDE_FIXTURE).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].used_percent, 37.5);
        assert_eq!(w[0].lane_name(), "session");
        assert_eq!(w[0].resets_at, rfc3339_unix("2026-11-12T10:00:00Z"));
        assert_eq!(w[1].used_percent, 100.0);
        assert_eq!(w[1].lane_name(), "weekly");
        assert_eq!(
            parse_claude_usage(r#"{"extra_usage":null}"#),
            Err(UsageParseError::NoWindows)
        );
    }

    #[test]
    fn codex_credentials_read_codex_home_or_dot_codex_only() {
        let root = std::env::temp_dir().join(format!("flamewm-codex-test-{}", std::process::id()));
        let home = root.join("home");
        let custom = root.join("custom");
        for dir in [home.join(".codex"), custom.clone()] {
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::write(
            home.join(".codex/auth.json"),
            r#"{"tokens":{"access_token":"home-token","account_id":"acct-1"}}"#,
        )
        .unwrap();
        std::fs::write(
            custom.join("auth.json"),
            r#"{"tokens":{"access_token":"custom-token"}}"#,
        )
        .unwrap();
        assert_eq!(
            codex_credentials(&home, None),
            Some(("home-token".to_owned(), Some("acct-1".to_owned())))
        );
        assert_eq!(
            codex_credentials(&home, custom.to_str()),
            Some(("custom-token".to_owned(), None))
        );
        assert_eq!(codex_credentials(&root.join("empty"), None), None);
        std::fs::write(
            home.join(".codex/auth.json"),
            r#"{"tokens":{"access_token":" "}}"#,
        )
        .unwrap();
        assert_eq!(codex_credentials(&home, None), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn claude_token_reads_home_or_config_dir_only() {
        let root = std::env::temp_dir().join(format!("flamewm-usage-test-{}", std::process::id()));
        let home = root.join("home");
        let config = root.join("config");
        for dir in [home.join(".claude"), config.clone()] {
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::write(
            home.join(".claude/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"home-token"}}"#,
        )
        .unwrap();
        std::fs::write(
            config.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"config-token"}}"#,
        )
        .unwrap();
        assert_eq!(claude_token(&home, None).as_deref(), Some("home-token"));
        assert_eq!(claude_token(&home, Some("")).as_deref(), Some("home-token"));
        assert_eq!(
            claude_token(&home, config.to_str()).as_deref(),
            Some("config-token")
        );
        assert_eq!(claude_token(&root.join("empty"), None), None);
        assert_eq!(commandcode_token(Some("  ")), None);
        assert_eq!(commandcode_token(Some(" key ")).as_deref(), Some("key"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn credential_files_over_the_cap_or_not_regular_read_as_missing() {
        let root = std::env::temp_dir().join(format!("flamewm-usage-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let claude = root.join(".claude");
        let codex = root.join(".codex");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        // Valid JSON padded past the shared config cap: it must be refused, never parsed.
        let padded = format!(
            r#"{{"claudeAiOauth":{{"accessToken":"t"}},"tokens":{{"access_token":"t"}}}}{}"#,
            " ".repeat(flamewm_api::safe_config::MAX_CONFIG_BYTES as usize)
        );
        std::fs::write(claude.join(".credentials.json"), &padded).unwrap();
        std::fs::write(codex.join("auth.json"), &padded).unwrap();
        assert_eq!(claude_token(&root, None), None);
        assert_eq!(codex_credentials(&root, None), None);
        assert_eq!(
            claude_credential_state(&root, None, 0),
            CredentialState::Missing
        );
        // A FIFO planted under the credential name is refused instead of blocking the reader.
        let credentials = claude.join(".credentials.json");
        std::fs::remove_file(&credentials).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(&credentials)
            .status()
            .unwrap();
        assert!(made.success());
        assert_eq!(claude_token(&root, None), None);
        assert_eq!(
            claude_credential_state(&root, None, 0),
            CredentialState::Missing
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn claude_credentials_yield_only_a_nonempty_token() {
        let body = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat-fixture","expiresAt":1}}"#;
        assert_eq!(
            parse_claude_credentials(body).as_deref(),
            Some("sk-ant-oat-fixture")
        );
        assert_eq!(
            parse_claude_credentials(r#"{"claudeAiOauth":{"accessToken":""}}"#),
            None
        );
        assert_eq!(parse_claude_credentials("{bad"), None);
    }

    #[test]
    fn widget_hidden_when_no_provider_has_any_login() {
        assert!(!widget_visible(&[]));
        assert!(!widget_visible(&[CredentialState::Missing]));
        assert!(!widget_visible(&[
            CredentialState::Missing,
            CredentialState::Missing
        ]));
    }

    #[test]
    fn widget_shown_for_one_present_login_or_a_partial_set() {
        assert!(widget_visible(&[CredentialState::Present]));
        assert!(widget_visible(&[
            CredentialState::Missing,
            CredentialState::Present
        ]));
    }

    #[test]
    fn widget_shown_for_expired_login_so_the_failure_is_visible() {
        assert!(widget_visible(&[CredentialState::Expired]));
        assert!(widget_visible(&[
            CredentialState::Missing,
            CredentialState::Expired
        ]));
    }

    #[test]
    fn claude_credential_state_tracks_token_and_expiry() {
        let now_ms = 1_000_000;
        let fresh = r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":2000000}}"#;
        let stale = r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":999999}}"#;
        let boundary = r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":1000000}}"#;
        let no_expiry = r#"{"claudeAiOauth":{"accessToken":"t"}}"#;
        let empty_token = r#"{"claudeAiOauth":{"accessToken":"","expiresAt":2000000}}"#;
        assert_eq!(
            parse_claude_credential_state(fresh, now_ms),
            CredentialState::Present
        );
        assert_eq!(
            parse_claude_credential_state(no_expiry, now_ms),
            CredentialState::Present
        );
        assert_eq!(
            parse_claude_credential_state(stale, now_ms),
            CredentialState::Expired
        );
        assert_eq!(
            parse_claude_credential_state(boundary, now_ms),
            CredentialState::Expired
        );
        assert_eq!(
            parse_claude_credential_state(empty_token, now_ms),
            CredentialState::Missing
        );
        assert_eq!(
            parse_claude_credential_state("{bad", now_ms),
            CredentialState::Missing
        );
        assert_eq!(
            parse_claude_credential_state("{}", now_ms),
            CredentialState::Missing
        );
    }

    #[test]
    fn claude_credential_state_reads_missing_file_as_missing() {
        let root = std::env::temp_dir().join(format!("flamewm-usage-state-{}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        assert_eq!(
            claude_credential_state(&home, None, 0),
            CredentialState::Missing
        );
        std::fs::write(
            home.join(".claude/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":5}}"#,
        )
        .unwrap();
        assert_eq!(
            claude_credential_state(&home, None, 10),
            CredentialState::Expired
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn commandcode_usage_uses_used_over_cap() {
        let body = r#"{"success":true,"data":{"windowLimits":{
            "fiveHour":{"used":30,"cap":120,"resetAt":"2026-11-12T10:00:00Z"},
            "weekly":{"used":5,"cap":0,"resetAt":"2026-11-15T00:00:00Z"}}}}"#;
        let w = parse_commandcode_usage(body).unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].used_percent, 25.0);
        assert_eq!(w[0].lane_name(), "session");
        assert_eq!(
            parse_commandcode_usage(r#"{"credits":{}}"#),
            Err(UsageParseError::NoWindows)
        );
    }

    #[test]
    fn fixture_maps_states_and_skips_unknown_providers() {
        let body = r#"[{"provider":"claude","state":"ready","windows":[{"used_percent":150,"window_seconds":18000,"resets_at":100}]},
            {"provider":"command_code","state":"not_configured"},{"provider":"nope","state":"ready"},
            {"provider":"codex","state":"ready","windows":[]},{"provider":"claude","state":"failed"}]"#;
        let snaps = parse_fixture(body, 7).unwrap();
        assert_eq!(snaps.len(), 4);
        let ProviderState::Ready(windows) = &snaps[0].state else {
            panic!("ready")
        };
        assert_eq!(
            (windows[0].used_percent, windows[0].resets_at),
            (100.0, Some(100))
        );
        assert_eq!(snaps[1].state, ProviderState::NotConfigured);
        assert_eq!(snaps[2].state, ProviderState::Failed("no usage windows"));
        assert_eq!(snaps[3].state, ProviderState::Failed("fixture failure"));
        assert_eq!(snaps[0].updated_at, Some(7));
        assert_eq!(parse_fixture("{}", 0), Err(UsageParseError::Malformed));
    }

    #[test]
    fn rfc3339_handles_offsets_and_fractions() {
        assert_eq!(rfc3339_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339_unix("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(rfc3339_unix("2000-03-01T00:00:00.5Z"), Some(951_868_800));
        assert_eq!(rfc3339_unix("2026-13"), None);
        assert_eq!(rfc3339_unix("2026-13-01T00:00:00Z"), None);
        assert_eq!(rfc3339_unix("2026-02-30T00:00:00Z"), None);
        assert_eq!(rfc3339_unix("2026-02-29T00:00:00Z"), None);
        assert_eq!(rfc3339_unix("2024-02-29T00:00:00Z"), Some(1_709_164_800));
        assert_eq!(rfc3339_unix("2026-11-12T24:00:00Z"), None);
        assert_eq!(rfc3339_unix("2026-11-12T10:60:00Z"), None);
        assert_eq!(rfc3339_unix("+026-11-12T10:00:00Z"), None);
        assert_eq!(
            rfc3339_unix("2026-11-12T10:00:00+0200"),
            rfc3339_unix("2026-11-12T10:00:00+02:00")
        );
        assert_eq!(rfc3339_unix("2026-11-12T10:00:00+02:00:00"), None);
        assert_eq!(rfc3339_unix("2026-11-12T10:00:00+24:00"), None);
    }

    const FIXTURE: &str = r#"{"plan_type":"plus","rate_limit":{
        "primary_window":{"used_percent":42,"reset_at":1000000,"limit_window_seconds":18000},
        "secondary_window":{"used_percent":130,"reset_at":1500000,"limit_window_seconds":604800}}}"#;

    #[test]
    fn parses_both_lanes_and_clamps_percent() {
        let w = parse_codex_usage(FIXTURE).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].used_percent, 42.0);
        assert_eq!(w[0].resets_at, Some(1_000_000));
        assert_eq!(w[0].lane_name(), "session");
        assert_eq!(w[1].used_percent, 100.0);
        assert_eq!(w[1].lane_name(), "weekly");
    }

    #[test]
    fn rejects_garbage_and_empty_limits() {
        assert_eq!(
            parse_codex_usage("not json"),
            Err(UsageParseError::Malformed)
        );
        assert_eq!(
            parse_codex_usage(r#"{"rate_limit":{}}"#),
            Err(UsageParseError::NoWindows)
        );
        assert_eq!(
            parse_codex_usage(r#"{"other":1}"#),
            Err(UsageParseError::NoWindows)
        );
        assert_eq!(
            parse_codex_usage(r#"{"rate_limit":{"primary_window":{"reset_at":5}}}"#),
            Err(UsageParseError::NoWindows)
        );
    }

    #[test]
    fn countdown_formats_remaining_time() {
        assert_eq!(reset_countdown(0, None), None);
        assert_eq!(
            reset_countdown(100, Some(100)).as_deref(),
            Some("resets now")
        );
        assert_eq!(
            reset_countdown(0, Some(59 * 60 + 1)).as_deref(),
            Some("resets in 1h 0m")
        );
        assert_eq!(
            reset_countdown(0, Some(2 * 3600 + 5 * 60)).as_deref(),
            Some("resets in 2h 5m")
        );
        assert_eq!(
            reset_countdown(0, Some(3 * 86_400 + 4 * 3600)).as_deref(),
            Some("resets in 3d 4h")
        );
    }

    #[test]
    fn provider_labels_are_distinct() {
        let mut labels: Vec<_> = UsageProvider::ALL.iter().map(|p| p.label()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), UsageProvider::ALL.len());
    }
}
