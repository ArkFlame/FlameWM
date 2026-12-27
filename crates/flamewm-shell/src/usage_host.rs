//! AI usage refresh scheduler for the tray card. Mirrors [`crate::weather_host::WeatherHost`]:
//! network work runs on a worker thread, the owner only polls the channel in `tick`.
//! Credentials are read on the worker from the provider's documented file or env var and are
//! never stored on this type or rendered.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flamewm_usage::{
    claude_credential_state, claude_token, codex_credentials, commandcode_token, fetch_snapshot,
    widget_visible, CredentialState, ProviderSnapshot, ProviderState, UsageProvider, CLAUDE_BASE,
    CODEX_BASE, COMMANDCODE_BASE,
};

use crate::weather_host::spawn_worker;

/// How often enabled providers are refetched while the shell runs.
pub const USAGE_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

/// Cap for retrying a provider whose last fetch failed. `CodexBar`'s
/// `.vendor/CodexBar-main/Sources/CodexBarCore/Providers/Claude/ClaudeOAuth/ClaudeOAuthRefreshFailureGate.swift`
/// uses the same pattern: a transient base delay that doubles up to a cap.
pub const USAGE_BACKOFF_CAP: Duration = Duration::from_secs(60 * 60);

/// Floor for the retry delay, so even a misconfigured zero interval cannot busy-poll.
const USAGE_RETRY_MIN: Duration = Duration::from_secs(60);

/// Providers fetched by default. `OpenCodeGo` (cookie-only) and `OpenDesign` (no usage source)
/// are not in this list; they stay "not configured".
pub const DEFAULT_PROVIDERS: [UsageProvider; 3] = [
    UsageProvider::Codex,
    UsageProvider::Claude,
    UsageProvider::CommandCode,
];

type UsageResult = Vec<ProviderSnapshot>;

/// Cancellation for one worker run. Each fetch and each widget probe gets its own token: a
/// cancelled probe reports "hidden", so a fetch must never cancel the probe's token.
#[derive(Clone, Debug, Default)]
pub struct UsageCancellation(Arc<AtomicBool>);

impl UsageCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn run<T: Default>(&self, work: impl FnOnce() -> T) -> T {
        if self.is_cancelled() {
            T::default()
        } else {
            work()
        }
    }
}

/// Failure schedule of one provider whose last fetch failed. A provider with no entry is healthy
/// or unfetched and is requested on every interval.
#[derive(Debug, Clone, Copy)]
struct ProviderBackoff {
    provider: UsageProvider,
    /// Consecutive failed fetches of this provider; drives the bounded doubling delay.
    failures: u8,
    /// Earliest instant this provider may be requested again.
    retry_at: Instant,
}

#[derive(Debug)]
pub struct UsageHost {
    pub enabled: Vec<UsageProvider>,
    interval: Duration,
    pub snapshots: UsageResult,
    last_started: Option<Instant>,
    /// Failed providers waiting out their own backoff. Other providers are never held back by it.
    backoff: Vec<ProviderBackoff>,
    inflight: Option<mpsc::Receiver<UsageResult>>,
    /// Providers the in-flight fetch was asked for, so its outcome is recorded per provider.
    inflight_providers: Vec<UsageProvider>,
    /// Token of the in-flight fetch only. Kept apart from the widget probe's token.
    inflight_cancel: UsageCancellation,
    /// False while the usage popup is closed: no fetch starts, no credentials are read, and no
    /// wake is scheduled. Results already in flight are still polled.
    needed: bool,
}

impl Default for UsageHost {
    fn default() -> Self {
        Self {
            enabled: DEFAULT_PROVIDERS.to_vec(),
            interval: USAGE_REFRESH_INTERVAL,
            snapshots: Vec::new(),
            last_started: None,
            backoff: Vec::new(),
            inflight: None,
            inflight_providers: Vec::new(),
            inflight_cancel: UsageCancellation::default(),
            needed: true,
        }
    }
}

impl UsageHost {
    /// Marks whether the usage popup currently needs data. Fetches start only while needed.
    pub fn set_needed(&mut self, needed: bool) {
        self.needed = needed;
    }

    /// Discards data, replies and the in-flight fetch of the previous enabled session.
    pub fn disable(&mut self) {
        self.set_needed(false);
        self.configure(Vec::new(), self.interval);
        self.drop_inflight();
        self.snapshots.clear();
    }

    /// Whether `provider` may be requested at `now`: it is not backing off, or its backoff ended.
    fn ready(&self, provider: UsageProvider, now: Instant) -> bool {
        self.retry_at_of(provider).is_none_or(|at| now >= at)
    }

    /// Earliest instant `provider` may be requested again; `None` when it is not backing off.
    fn retry_at_of(&self, provider: UsageProvider) -> Option<Instant> {
        self.backoff
            .iter()
            .find(|entry| entry.provider == provider)
            .map(|entry| entry.retry_at)
    }

    /// True when at least one provider is enabled and ready, the popup needs data, no fetch is
    /// running, and the normal interval has elapsed. A provider still backing off is skipped,
    /// never the whole refresh.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.needed
            && self.inflight.is_none()
            && self
                .last_started
                .is_none_or(|t| now.duration_since(t) >= self.interval)
            && self.enabled.iter().any(|&p| self.ready(p, now))
    }

    /// Applies the saved provider list and refresh interval; takes effect on the next due check.
    /// A changed selection clears every backoff so a newly added credential is picked up promptly.
    pub fn configure(&mut self, enabled: Vec<UsageProvider>, interval: Duration) {
        if self.enabled != enabled || self.interval != interval {
            self.enabled = enabled;
            self.interval = interval;
            self.last_started = None;
            self.backoff.clear();
            // Cancel any fetch started for the previous provider set (mirrors
            // `WeatherHost::apply_settings`): its result would otherwise be applied in
            // `tick` against the new selection, overwriting snapshots and re-arming backoff.
            self.drop_inflight();
        }
    }

    /// Forgets the in-flight fetch: its receiver is dropped and its token cancelled, so the worker
    /// stops before its next provider and its late result is never read.
    fn drop_inflight(&mut self) {
        self.inflight_cancel.cancel();
        self.inflight = None;
        self.inflight_providers.clear();
    }

    /// Instant the next refresh becomes due, for the reactor wake. `None` when no provider is
    /// enabled (idle wakeups stay at zero) or while a fetch runs: its worker writes the wake.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.needed || self.enabled.is_empty() || self.inflight.is_some() {
            return None;
        }
        let interval_at = self.last_started.map(|started| started + self.interval);
        // Earliest retry across enabled providers. `min` ranks `None` (not backing off) first, so
        // any provider that is ready makes the interval alone the next deadline.
        let retry_at = self
            .enabled
            .iter()
            .map(|&p| self.retry_at_of(p))
            .min()
            .flatten();
        match (interval_at, retry_at) {
            (Some(interval_at), Some(retry_at)) => Some(interval_at.max(retry_at)),
            (interval_at, retry_at) => interval_at.or(retry_at),
        }
    }

    /// Polls a finished fetch, then starts a new one when due. Returns `true` when snapshots changed.
    /// The fetch receives the providers that are ready now and its own cancellation token.
    pub fn tick(
        &mut self,
        now: Instant,
        fetch: impl FnOnce(Vec<UsageProvider>, UsageCancellation) -> mpsc::Receiver<UsageResult>,
    ) -> bool {
        let mut changed = false;
        if let Some(rx) = self.inflight.as_ref() {
            match rx.try_recv() {
                Ok(fresh) => {
                    let requested = std::mem::take(&mut self.inflight_providers);
                    self.record_outcomes(now, &requested, Some(&fresh));
                    let snapshots = self.merge_snapshots(&requested, fresh);
                    // Typed comparison: a refetch that returns the same states is not a change, so the
                    // card is not reprojected. The new snapshots are still stored (fresh `updated_at`).
                    changed = !same_provider_states(&self.snapshots, &snapshots);
                    self.snapshots = snapshots;
                    self.inflight = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    let requested = std::mem::take(&mut self.inflight_providers);
                    self.record_outcomes(now, &requested, None);
                    self.inflight = None;
                }
            }
        }
        if self.due(now) {
            let providers: Vec<UsageProvider> = self
                .enabled
                .iter()
                .copied()
                .filter(|&p| self.ready(p, now))
                .collect();
            self.last_started = Some(now);
            self.inflight_providers.clone_from(&providers);
            self.inflight_cancel = UsageCancellation::default();
            self.inflight = Some(fetch(providers, self.inflight_cancel.clone()));
        }
        changed
    }

    /// Records each requested provider's outcome. `Failed` (or no result at all, when the worker
    /// vanished) extends that provider's own backoff; `Ready` or `NotConfigured` clears it. A
    /// provider missing from a returned result keeps its backoff unchanged.
    fn record_outcomes(
        &mut self,
        now: Instant,
        requested: &[UsageProvider],
        fresh: Option<&UsageResult>,
    ) {
        for &provider in requested {
            let failed = match fresh {
                None => true,
                Some(fresh) => match fresh.iter().find(|s| s.provider == provider) {
                    Some(snapshot) => matches!(snapshot.state, ProviderState::Failed(_)),
                    None => continue,
                },
            };
            if failed {
                let failures = self
                    .backoff
                    .iter()
                    .find(|entry| entry.provider == provider)
                    .map_or(0, |entry| entry.failures)
                    .saturating_add(1);
                self.backoff.retain(|entry| entry.provider != provider);
                self.backoff.push(ProviderBackoff {
                    provider,
                    failures,
                    retry_at: now + retry_delay(self.interval, failures),
                });
            } else {
                self.backoff.retain(|entry| entry.provider != provider);
            }
        }
    }

    /// Stored snapshots after a fetch that asked only for `requested`. Enabled providers left out of
    /// that fetch (still backing off) keep their last snapshot, in enabled order, so the card shows
    /// them as before. When every enabled provider was requested, the fresh list is stored as is.
    fn merge_snapshots(&self, requested: &[UsageProvider], mut fresh: UsageResult) -> UsageResult {
        if self.enabled.iter().all(|p| requested.contains(p)) {
            return fresh;
        }
        fresh.extend(
            self.snapshots
                .iter()
                .filter(|s| self.enabled.contains(&s.provider) && !requested.contains(&s.provider))
                .cloned(),
        );
        fresh.sort_by_key(|s| self.enabled.iter().position(|p| *p == s.provider));
        fresh
    }

    /// Clears every provider's failure backoff so the next due check may fetch at once. Called when
    /// the widget becomes visible, so a credential that appeared while hidden is picked up without
    /// waiting out a capped retry.
    pub fn reset_backoff(&mut self) {
        self.backoff.clear();
    }
}

/// Retry delay of one provider after `failures` consecutive failed fetches: the interval doubled per
/// failure, clamped to `[USAGE_RETRY_MIN, USAGE_BACKOFF_CAP]`. The shift stops at 5, so the multiply
/// never overflows even for a long failure streak.
#[must_use]
fn retry_delay(interval: Duration, failures: u8) -> Duration {
    let shift = u32::from(failures.min(5));
    interval
        .saturating_mul(1_u32 << shift)
        .clamp(USAGE_RETRY_MIN, USAGE_BACKOFF_CAP)
}

/// True when two fetch results carry the same provider states in the same order. `updated_at` is
/// ignored: it changes on every fetch and the card only renders it at minute resolution.
fn same_provider_states(a: &[ProviderSnapshot], b: &[ProviderSnapshot]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.provider == y.provider && x.state == y.state)
}

/// Production fetch on a worker thread: one request per enabled provider, bounded by the
/// fetch timeout. Tokens come from `$CODEX_HOME`, `$CLAUDE_CONFIG_DIR` or `$HOME`, and
/// `COMMAND_CODE_API_KEY`.
#[must_use]
pub fn spawn_usage_fetch(
    providers: Vec<UsageProvider>,
    waker: Option<Arc<UnixStream>>,
    cancellation: UsageCancellation,
) -> mpsc::Receiver<UsageResult> {
    spawn_worker("flamewm-usage", waker, move || {
        if cancellation.is_cancelled() {
            return Vec::new();
        }
        // Proof seam: a fixture file replaces the network and credential reads entirely.
        if let Some(path) = std::env::var_os("FLAMEWM_USAGE_FIXTURE") {
            let now = chrono::Utc::now().timestamp();
            return cancellation.run(|| {
                std::fs::read_to_string(path)
                    .ok()
                    .and_then(|body| flamewm_usage::parse_fixture(&body, now).ok())
                    .unwrap_or_default()
            });
        }
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
        let codex_home = std::env::var("CODEX_HOME").ok();
        let now = chrono::Utc::now().timestamp();
        providers
            .into_iter()
            .take_while(|_| !cancellation.is_cancelled())
            .map_while(|provider| {
                let (token, account, base) = match provider {
                    UsageProvider::Codex => {
                        let (token, account) = codex_credentials(&home, codex_home.as_deref())
                            .map_or((None, None), |(token, account)| (Some(token), account));
                        (token, account, CODEX_BASE)
                    }
                    UsageProvider::Claude => (
                        claude_token(&home, config_dir.as_deref()),
                        None,
                        CLAUDE_BASE,
                    ),
                    UsageProvider::CommandCode => (
                        commandcode_token(std::env::var("COMMAND_CODE_API_KEY").ok().as_deref()),
                        None,
                        COMMANDCODE_BASE,
                    ),
                    _ => (None, None, ""),
                };
                cancellation.run(|| {
                    Some(fetch_snapshot(
                        provider,
                        token.as_deref(),
                        account.as_deref(),
                        base,
                        now,
                    ))
                })
            })
            .collect()
    })
}

/// Whether the AI usage tray widget should show: a credentials-only probe, no network request and no
/// fetch, so it runs on the shell loop without the popup open. Only `providers` (the enabled ones)
/// count. The fixture seam reads the same fixture file as the fetch, so the widget is provable.
#[must_use]
pub fn probe_widget_visible(providers: &[UsageProvider], cancellation: &UsageCancellation) -> bool {
    let now = chrono::Utc::now();
    if let Some(path) = std::env::var_os("FLAMEWM_USAGE_FIXTURE") {
        return cancellation.run(|| {
            std::fs::read_to_string(path)
                .ok()
                .and_then(|body| flamewm_usage::parse_fixture(&body, now.timestamp()).ok())
                .is_some_and(|snapshots| {
                    let states: Vec<CredentialState> = snapshots
                        .iter()
                        .filter(|s| providers.contains(&s.provider))
                        .map(|s| match s.state {
                            ProviderState::NotConfigured => CredentialState::Missing,
                            _ => CredentialState::Present,
                        })
                        .collect();
                    widget_visible(&states)
                })
        });
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let codex_home = std::env::var("CODEX_HOME").ok();
    let states: Vec<CredentialState> = providers
        .iter()
        .take_while(|_| !cancellation.is_cancelled())
        .map(|provider| match provider {
            UsageProvider::Codex => {
                if codex_credentials(&home, codex_home.as_deref()).is_some() {
                    CredentialState::Present
                } else {
                    CredentialState::Missing
                }
            }
            UsageProvider::Claude => {
                claude_credential_state(&home, config_dir.as_deref(), now.timestamp_millis())
            }
            UsageProvider::CommandCode => {
                if commandcode_token(std::env::var("COMMAND_CODE_API_KEY").ok().as_deref())
                    .is_some()
                {
                    CredentialState::Present
                } else {
                    CredentialState::Missing
                }
            }
            // No fetch source: never configured here.
            UsageProvider::OpenCodeGo | UsageProvider::OpenDesign => CredentialState::Missing,
        })
        .collect();
    widget_visible(&states)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_usage::ProviderState;

    fn snapshot(provider: UsageProvider) -> ProviderSnapshot {
        ProviderSnapshot {
            provider,
            state: ProviderState::NotConfigured,
            updated_at: Some(1),
        }
    }

    fn failed_snapshot(provider: UsageProvider) -> ProviderSnapshot {
        ProviderSnapshot {
            provider,
            state: ProviderState::Failed("HTTP 429"),
            updated_at: Some(1),
        }
    }

    fn ready_snapshot(provider: UsageProvider, updated_at: i64) -> ProviderSnapshot {
        ProviderSnapshot {
            provider,
            state: ProviderState::Ready(vec![]),
            updated_at: Some(updated_at),
        }
    }

    #[test]
    fn tick_starts_one_fetch_then_waits_for_the_interval() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        let mut calls = 0;
        assert!(!host.tick(start, |providers, _| {
            calls += 1;
            assert_eq!(providers, DEFAULT_PROVIDERS.to_vec());
            rx
        }));
        assert!(!host.due(start), "a fetch is in flight");
        tx.send(vec![ProviderSnapshot {
            provider: UsageProvider::Claude,
            state: ProviderState::Ready(vec![]),
            updated_at: Some(1),
        }])
        .unwrap();
        assert!(host.tick(start, |_, _| panic!(
            "no fetch while in flight or inside the interval"
        )));
        assert_eq!(host.snapshots.len(), 1);
        assert!(!host.due(
            start
                + USAGE_REFRESH_INTERVAL
                    .checked_sub(Duration::from_secs(1))
                    .unwrap()
        ));
        assert!(host.due(start + USAGE_REFRESH_INTERVAL));
        assert_eq!(calls, 1);
    }

    #[test]
    fn identical_states_from_a_refetch_store_new_snapshots_without_a_change() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        host.tick(start, |_, _| rx);
        tx.send(vec![ProviderSnapshot {
            provider: UsageProvider::Claude,
            state: ProviderState::Ready(vec![]),
            updated_at: Some(1),
        }])
        .unwrap();
        assert!(host.tick(start, |_, _| panic!("inside interval")));
        let later = start + USAGE_REFRESH_INTERVAL;
        let (tx2, rx2) = mpsc::channel();
        host.tick(later, |_, _| rx2);
        tx2.send(vec![ProviderSnapshot {
            provider: UsageProvider::Claude,
            state: ProviderState::Ready(vec![]),
            updated_at: Some(2),
        }])
        .unwrap();
        assert!(!host.tick(later, |_, _| panic!("in flight")));
        assert_eq!(host.snapshots[0].updated_at, Some(2));
    }

    #[test]
    fn disconnected_worker_clears_inflight_without_snapshots() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel::<UsageResult>();
        drop(tx);
        host.tick(start, |_, _| rx);
        assert!(!host.tick(start, |_, _| mpsc::channel().1));
        assert_eq!(host.snapshots.len(), 0);
    }

    #[test]
    fn disabled_usage_never_fetches_or_arms_a_wake() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        host.tick(start, |_, _| rx);
        host.snapshots.push(snapshot(UsageProvider::Codex));
        host.disable();
        assert!(tx.send(Vec::new()).is_err());
        assert_eq!(host.snapshots.len(), 0);
        assert!(!host.due(start));
        assert_eq!(host.next_deadline(), None);
        assert!(!host.tick(start, |_, _| panic!(
            "disabled usage must not spawn a worker"
        )));

        host.configure(DEFAULT_PROVIDERS.to_vec(), USAGE_REFRESH_INTERVAL);
        host.set_needed(true);
        let (tx, rx) = mpsc::channel();
        host.tick(start, |_, _| rx);
        tx.send(vec![snapshot(UsageProvider::Codex)]).unwrap();
        assert!(host.tick(start, |_, _| panic!("refresh already started")));
    }

    #[test]
    fn disabled_session_skips_worker_io_even_after_reenable() {
        let cancellation = UsageCancellation::default();
        let queued = cancellation.clone();
        cancellation.cancel();
        let reenabled = UsageCancellation::default();
        assert!(!queued.run(|| -> bool { panic!("disabled worker must not read credentials") }));
        assert!(reenabled.run(|| true));
    }

    #[test]
    fn failed_providers_back_off_then_ready_snapshots_restore_cadence() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        host.tick(start, |_, _| rx);
        tx.send(DEFAULT_PROVIDERS.map(failed_snapshot).to_vec())
            .unwrap();
        host.tick(start, |_, _| panic!("inside interval"));
        // Every provider failed: the first retry is two intervals out.
        let retry_at = start + 2 * USAGE_REFRESH_INTERVAL;
        assert_eq!(host.next_deadline(), Some(retry_at));
        assert!(!host.due(start + USAGE_REFRESH_INTERVAL));
        let (tx2, rx2) = mpsc::channel();
        assert!(!host.tick(retry_at, |providers, _| {
            assert_eq!(providers, DEFAULT_PROVIDERS.to_vec());
            rx2
        }));
        tx2.send(vec![
            ready_snapshot(UsageProvider::Codex, 2),
            ready_snapshot(UsageProvider::Claude, 2),
            ready_snapshot(UsageProvider::CommandCode, 2),
        ])
        .unwrap();
        assert!(host.tick(retry_at, |_, _| panic!("in flight")));
        assert_eq!(
            host.next_deadline(),
            Some(retry_at + USAGE_REFRESH_INTERVAL)
        );
    }

    #[test]
    fn failed_provider_backs_off_while_healthy_providers_keep_their_cadence() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        host.tick(start, |_, _| rx);
        tx.send(vec![
            ready_snapshot(UsageProvider::Codex, 1),
            failed_snapshot(UsageProvider::Claude),
            snapshot(UsageProvider::CommandCode),
        ])
        .unwrap();
        host.tick(start, |_, _| panic!("inside interval"));
        // Only Claude backs off, so the interval alone sets the next wake.
        assert_eq!(host.next_deadline(), Some(start + USAGE_REFRESH_INTERVAL));

        let second = start + USAGE_REFRESH_INTERVAL;
        let (tx2, rx2) = mpsc::channel();
        host.tick(second, |providers, _| {
            assert_eq!(
                providers,
                vec![UsageProvider::Codex, UsageProvider::CommandCode]
            );
            rx2
        });
        tx2.send(vec![
            ready_snapshot(UsageProvider::Codex, 2),
            snapshot(UsageProvider::CommandCode),
        ])
        .unwrap();
        // Same provider states (only `updated_at` moved), so the card is not reprojected.
        assert!(!host.tick(second, |_, _| panic!("inside interval")));
        // Claude is left out of the refresh but keeps its last failed snapshot in enabled order,
        // so the card renders the same rows it did before.
        assert_eq!(
            host.snapshots,
            vec![
                ready_snapshot(UsageProvider::Codex, 2),
                failed_snapshot(UsageProvider::Claude),
                snapshot(UsageProvider::CommandCode),
            ]
        );
        // Claude's retry falls on the next interval, which then requests every provider.
        let retry_at = start + 2 * USAGE_REFRESH_INTERVAL;
        assert_eq!(host.next_deadline(), Some(retry_at));
        let (_tx3, rx3) = mpsc::channel();
        host.tick(retry_at, |providers, _| {
            assert_eq!(providers, DEFAULT_PROVIDERS.to_vec());
            rx3
        });
    }

    #[test]
    fn not_configured_provider_is_fetched_every_interval() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        host.tick(start, |_, _| rx);
        tx.send(DEFAULT_PROVIDERS.map(snapshot).to_vec()).unwrap();
        host.tick(start, |_, _| panic!("inside interval"));
        // No backoff without a failed request: credentials added later are seen on the next interval.
        assert_eq!(host.next_deadline(), Some(start + USAGE_REFRESH_INTERVAL));
        assert!(host.due(start + USAGE_REFRESH_INTERVAL));
    }

    #[test]
    fn retry_delay_doubles_per_failure_then_caps_at_one_hour() {
        let interval = USAGE_REFRESH_INTERVAL;
        assert_eq!(retry_delay(interval, 1), interval * 2);
        assert_eq!(retry_delay(interval, 2), interval * 4);
        assert_eq!(retry_delay(interval, 3), interval * 8);
        assert_eq!(retry_delay(interval, 4), USAGE_BACKOFF_CAP);
        assert_eq!(retry_delay(interval, u8::MAX), USAGE_BACKOFF_CAP);
        assert_eq!(retry_delay(Duration::ZERO, 1), USAGE_RETRY_MIN);
    }

    #[test]
    fn reset_backoff_lets_the_next_due_check_fetch_at_once() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        host.set_needed(true);
        host.tick(start, |_, _| rx);
        tx.send(DEFAULT_PROVIDERS.map(failed_snapshot).to_vec())
            .unwrap();
        host.tick(start, |_, _| panic!("inside interval"));
        assert!(!host.due(start + USAGE_REFRESH_INTERVAL));
        host.reset_backoff();
        assert!(host.due(start + USAGE_REFRESH_INTERVAL));
    }

    #[test]
    fn configure_and_disable_cancel_only_the_inflight_fetch() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        let mut first = None;
        let (_tx, rx) = mpsc::channel::<UsageResult>();
        host.tick(start, |_, cancellation| {
            first = Some(cancellation);
            rx
        });
        let first = first.expect("fetch token");
        assert!(!first.is_cancelled());
        host.configure(vec![UsageProvider::Codex], USAGE_REFRESH_INTERVAL);
        assert!(
            first.is_cancelled(),
            "a changed selection stops the old worker"
        );

        let mut second = None;
        let (_tx2, rx2) = mpsc::channel::<UsageResult>();
        host.tick(start, |_, cancellation| {
            second = Some(cancellation);
            rx2
        });
        let second = second.expect("fetch token");
        assert!(!second.is_cancelled());
        host.disable();
        assert!(second.is_cancelled(), "disabling stops the worker too");
    }

    #[test]
    fn zero_interval_after_disconnect_cannot_busy_poll() {
        let mut host = UsageHost::default();
        let start = Instant::now();
        host.configure(vec![UsageProvider::Codex], Duration::ZERO);
        let (tx, rx) = mpsc::channel::<UsageResult>();
        drop(tx);
        host.tick(start, |_, _| rx);
        assert!(!host.due(start));
        assert!(!host.tick(start, |_, _| panic!("no immediate retry")));
        assert_eq!(host.next_deadline(), Some(start + USAGE_RETRY_MIN));
    }
}
