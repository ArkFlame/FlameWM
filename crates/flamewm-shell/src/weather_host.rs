//! Weather scheduler (main shell) and location search state (quick-control host).
//!
//! The main shell owns [`WeatherHost`]: it fetches the forecast, applies the
//! result, and pushes a [`WeatherFeed`] to the popup host over the existing
//! parent->host stdin channel. The popup host owns [`LocationSearch`], which
//! runs the geocoding query for the picker. Both run network work on a worker
//! thread; the UI thread only polls a channel while a request is in flight.

use std::io::{Read, Write};
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use flamewm_weather::weather::{
    WeatherError, WeatherFeed, WeatherLocation, WeatherProvider, WeatherSettings, WeatherState,
};

use crate::weather_provider::{CurlFetcher, OpenMeteo};

/// Default spacing between weather fetches while the widget or popup is visible.
/// Configurable through the `weatherRefreshMinutes` setting, 1 to 60. Current conditions
/// update on a quarter-hour step upstream, so faster polling mostly re-reads the same payload.
pub const WEATHER_REFRESH_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// First retry delay after a failed fetch. Each consecutive failure doubles it, up to
/// [`WEATHER_RETRY_CAP`]. Mirrors the shared reconnect schedule in
/// `flamewm-integrations-core::backoff`; kept local so the shell does not gain a manifest edge.
const WEATHER_RETRY_BASE: Duration = Duration::from_secs(30);

/// Longest wait between retries while fetches keep failing (offline, upstream down).
const WEATHER_RETRY_CAP: Duration = Duration::from_secs(60 * 60);

/// Caps the shift so `1 << shift` stays small; 30 s << 7 already exceeds the one hour cap.
const WEATHER_RETRY_MAX_SHIFT: u32 = 7;

/// Minimum gap between a fetch start and a network-up edge that clears its pending retry. Set to
/// the shortest refresh interval (one minute), so an edge never blocks a stale refresh.
const NETWORK_UP_RETRY_SPACING: Duration = Duration::from_secs(60);

fn weather_retry_delay(consecutive_failures: u8, cap: Duration) -> Duration {
    let shift = u32::from(consecutive_failures.saturating_sub(1)).min(WEATHER_RETRY_MAX_SHIFT);
    WEATHER_RETRY_BASE.saturating_mul(1_u32 << shift).min(cap)
}

/// Whether a network-bound refresh may run now. Only a network reported as unavailable holds it back:
/// `Unknown` counts as reachable so startup is not held, and a fetch that fails there backs off.
/// Shared by the forecast and the automatic-location lookup so both follow one rule.
#[must_use]
pub fn network_may_fetch(availability: flamewm_api::system::ServiceAvailability) -> bool {
    availability != flamewm_api::system::ServiceAvailability::Unavailable
}

/// Same forecast content, ignoring the fetch timestamp. An unchanged payload keeps the
/// previous state so nothing is re-projected or re-published.
fn same_forecast(
    a: &flamewm_weather::weather::WeatherSnapshot,
    b: &flamewm_weather::weather::WeatherSnapshot,
) -> bool {
    a.location == b.location
        && a.temperature_c == b.temperature_c
        && a.condition == b.condition
        && a.days == b.days
        && a.is_day == b.is_day
}

/// Write end handed to worker threads. Shared, so one pipe serves every worker of a loop.
pub type Waker = Arc<UnixStream>;

/// Completion wake for worker-thread results. The reactor watches [`Self::reader`]; a worker
/// writes one byte after it has sent its result, so the loop wakes once per result and never
/// polls. Both ends are nonblocking: a full pipe already means a wake is pending.
#[derive(Debug)]
pub struct ResultWake {
    reader: Arc<UnixStream>,
    waker: Waker,
}

impl ResultWake {
    pub fn new() -> std::io::Result<Self> {
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        writer.set_nonblocking(true)?;
        Ok(Self {
            reader: Arc::new(reader),
            waker: Arc::new(writer),
        })
    }

    /// The read end for reactor registration (`AsRawFd` via [`Self::fd`]).
    #[must_use]
    pub fn reader(&self) -> Arc<UnixStream> {
        Arc::clone(&self.reader)
    }

    #[must_use]
    pub fn fd(&self) -> RawFd {
        self.reader.as_raw_fd()
    }

    #[must_use]
    pub fn waker(&self) -> Option<Waker> {
        Some(Arc::clone(&self.waker))
    }

    /// Consumes pending wake bytes. The tick that follows applies the results.
    pub fn drain(reader: &UnixStream) {
        let mut buf = [0_u8; 64];
        loop {
            match (&*reader).read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
}

/// Writes the wake byte when dropped. Owned by the worker closure, so the byte is also written
/// when the thread cannot start: the dropped sender then reports disconnected on the next tick.
struct WakeOnDrop(Waker);

impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        let _ = (&*self.0).write(&[1]);
    }
}

/// Runs `work` on a named worker thread and returns its result channel. The result is sent
/// before the wake byte, so a wake always finds the result already queued.
#[must_use]
pub fn spawn_worker<T: Send + 'static>(
    name: &str,
    waker: Option<Waker>,
    work: impl FnOnce() -> T + Send + 'static,
) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let guard = waker.map(WakeOnDrop);
    let spawned = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let _wake = guard;
            let _ = tx.send(work());
        });
    // A refused thread leaves a closed channel: the caller reports `Transport` and keeps
    // running. Say it once instead of failing silently on every refresh.
    if spawned.is_err() {
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if WARNED.set(()).is_ok() {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: {name} worker could not start; that feature stays offline"
            );
        }
    }
    rx
}

type WeatherResult = Result<flamewm_weather::weather::WeatherSnapshot, WeatherError>;

/// A forecast fetch on its worker thread, with the location it was started for. Its result is
/// judged against that location, not against the settings current when it is polled.
#[derive(Debug, Clone)]
struct InFlightFetch {
    location: WeatherLocation,
    rx: Arc<Mutex<mpsc::Receiver<WeatherResult>>>,
}

/// Weather refresh scheduler. It never fetches while disabled or without a location,
/// fetches when visible data is stale, then at most every [`WEATHER_REFRESH_INTERVAL`]
/// while enabled. Network work runs on a worker thread; the caller only polls the channel.
#[derive(Debug, Clone)]
pub struct WeatherHost {
    pub settings: WeatherSettings,
    pub state: WeatherState,
    fetch_on_open: bool,
    last_started: Option<Instant>,
    /// Consecutive failed fetches; reset on success or when settings change.
    consecutive_failures: u8,
    /// One-shot retry deadline set only after a failure; no periodic wake is armed for it.
    retry_at: Option<Instant>,
    /// Shared so the scheduler stays `Clone`; only the owning thread polls it.
    inflight: Option<InFlightFetch>,
    /// Periodic refresh spacing; set from the `weatherRefreshMinutes` setting.
    refresh_interval: Duration,
    /// Tray weather item currently shown. Periodic, retry and enable-time fetches run only
    /// while true; a stale popup-open request is also eligible. Starts false until the first tick.
    tray_visible: bool,
    /// Enable or location change, or a stale tray becoming visible: fetch once the tray is shown.
    fetch_when_visible: bool,
    /// Network is not reported unavailable. While false, periodic, retry and tray fetches wait;
    /// a popup-open request still allows one freshness-qualified attempt. Unknown counts as online
    /// so startup is not held back.
    online: bool,
}

impl WeatherHost {
    #[must_use]
    pub fn new() -> Self {
        Self {
            settings: WeatherSettings::default(),
            state: WeatherState::Disabled,
            fetch_on_open: false,
            last_started: None,
            consecutive_failures: 0,
            retry_at: None,
            inflight: None,
            refresh_interval: WEATHER_REFRESH_INTERVAL,
            tray_visible: false,
            fetch_when_visible: false,
            online: true,
        }
    }

    /// Records network availability. Coming back online fetches once (on the next visible tick)
    /// when the data is stale or a retry was pending; no fetch is started here. A retry that
    /// is pending inside [`NETWORK_UP_RETRY_SPACING`] keeps its backoff deadline, so a flapping
    /// link cannot restart a failing fetch on every up-edge.
    pub fn set_online(&mut self, online: bool, now: Instant) {
        let came_online = online && !self.online;
        self.online = online;
        let spaced = self
            .last_started
            .is_none_or(|started| now.duration_since(started) >= NETWORK_UP_RETRY_SPACING);
        if came_online && spaced && (self.retry_at.is_some() || self.is_stale(now)) {
            self.retry_at = None;
            self.fetch_when_visible = true;
        }
    }

    /// The view pushed to the popup host.
    #[must_use]
    pub fn feed(&self) -> WeatherFeed {
        WeatherFeed {
            settings: self.settings.clone(),
            state: self.state.clone(),
        }
    }

    /// Applies settings and resets the visible state to match (disabled or unconfigured).
    /// Enabling or choosing a location fetches once the tray item is visible, so the tray
    /// shows data without the popup open. A location change drops the old city's
    /// snapshot and any in-flight fetch for it.
    pub fn apply_settings(&mut self, settings: WeatherSettings) {
        let location_changed = self.settings.location != settings.location;
        let became_active = settings.enabled
            && settings.location.is_some()
            && (!self.settings.enabled || location_changed);
        if !settings.enabled || location_changed {
            self.inflight = None;
        }
        if became_active {
            // Freshness belongs to the configured location, not the previous
            // disabled/location generation.
            self.last_started = None;
        }
        if location_changed {
            self.state = WeatherState::Disabled;
        }
        if became_active {
            self.fetch_when_visible = true;
        }
        if !settings.enabled {
            self.fetch_when_visible = false;
        }
        if !settings.enabled || location_changed || became_active {
            self.consecutive_failures = 0;
            self.retry_at = None;
        }
        self.settings = settings;
        let state = std::mem::replace(&mut self.state, WeatherState::Disabled);
        self.state = state.begin_refresh(&self.settings);
    }

    /// Sets the periodic refresh spacing from the `weatherRefreshMinutes` setting (clamped to
    /// 1..=60 minutes; `None` or unset keeps the 15 minute default).
    pub fn set_refresh_minutes(&mut self, minutes: Option<i64>) {
        self.refresh_interval = minutes.map_or(WEATHER_REFRESH_INTERVAL, |m| {
            Duration::from_secs(u64::try_from(m.clamp(1, 60)).unwrap_or(5) * 60)
        });
    }

    /// Called when the weather popup opens: check freshness on the next tick, even with the tray hidden.
    pub fn request_open_fetch(&mut self) {
        self.fetch_on_open = true;
    }

    /// Reports whether the tray weather item is shown. While hidden, no periodic, retry or
    /// enable-time fetch runs (a popup open still does). Showing it again refreshes once if
    /// the last fetch is older than the refresh interval; a pending failure backoff is left alone.
    pub fn set_tray_visible(&mut self, visible: bool, now: Instant) {
        let became_visible = visible && !self.tray_visible;
        self.tray_visible = visible;
        if became_visible && self.retry_at.is_none() && self.is_stale(now) {
            self.fetch_when_visible = true;
        }
    }

    /// True when no fetch has started, or the last one started a full refresh interval ago.
    fn is_stale(&self, now: Instant) -> bool {
        self.last_started
            .is_none_or(|started| now.duration_since(started) >= self.refresh_interval)
    }

    #[must_use]
    pub fn fetch_due(&self, now: Instant) -> bool {
        if !self.settings.enabled || self.settings.location.is_none() || self.inflight.is_some() {
            return false;
        }
        if self.fetch_on_open {
            // Offline: no request, matching `next_deadline`; the online edge re-arms it.
            return self.online
                && self.is_stale(now)
                && self.retry_at.is_none_or(|retry_at| now >= retry_at);
        }
        if !self.tray_visible || !self.online {
            return false;
        }
        self.fetch_when_visible
            || match self.retry_at {
                // A failed fetch owns the schedule until it succeeds: the normal periodic
                // interval must not cut short an in-progress exponential backoff.
                Some(retry_at) => now >= retry_at,
                None => self
                    .last_started
                    .is_some_and(|started| now.duration_since(started) >= self.refresh_interval),
            }
    }

    /// Instant the next refresh becomes due, for the shell wake slot. `None` while weather is
    /// disabled or has no location (the tick then never fetches), while the tray item is hidden
    /// (unless the popup asked), and while a fetch is in flight: its completion worker wakes the
    /// loop through the result socket. After a failure this is a single one-shot retry deadline,
    /// so the wait itself costs no idle wakeups.
    #[must_use]
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if !self.settings.enabled || self.settings.location.is_none() || self.inflight.is_some() {
            return None;
        }
        if self.fetch_on_open {
            // No fetch can start while offline, so a `now` deadline would be republished
            // every turn until the network returns. The online edge wakes the loop itself.
            return (self.online && self.is_stale(now))
                .then(|| self.retry_at.map_or(now, |retry_at| retry_at.max(now)));
        }
        if !self.tray_visible || !self.online {
            return None;
        }
        if self.fetch_when_visible {
            return Some(now);
        }
        self.retry_at.or_else(|| {
            self.last_started
                .map(|started| started + self.refresh_interval)
        })
    }

    /// Advances the scheduler: applies a finished fetch, then starts one if due.
    /// Returns true when the visible state changed.
    pub fn tick(
        &mut self,
        now: Instant,
        fetch: impl FnOnce(WeatherLocation) -> mpsc::Receiver<WeatherResult>,
    ) -> bool {
        let mut changed = false;
        let polled: Option<(WeatherLocation, WeatherResult)> = match self.inflight.as_ref() {
            None => None,
            Some(inflight) => match inflight.rx.lock().map(|guard| guard.try_recv()) {
                Ok(Ok(result)) => Some((inflight.location.clone(), result)),
                Ok(Err(mpsc::TryRecvError::Empty)) => None,
                Ok(Err(mpsc::TryRecvError::Disconnected)) | Err(_) => {
                    Some((inflight.location.clone(), Err(WeatherError::Transport)))
                }
            },
        };
        if let Some((requested, result)) = polled {
            self.inflight = None;
            // A worker result can outlive the location it was fetched for (the feed carries no
            // settings generation), and a failure can be a late error from the previous city. Such
            // a result is dropped by `finish_refresh_for`, under `WeatherSettings::accepts`.
            let accepted = self.settings.accepts(&requested, &result);
            let failed = result.is_err();
            let before = self.state.clone();
            let previous = std::mem::replace(&mut self.state, WeatherState::Disabled);
            // Same forecast as the shown one: keep it, so no projection or feed publish follows.
            let unchanged = accepted
                && match (&previous, &result) {
                    (WeatherState::Ready(old), Ok(fresh)) => same_forecast(old, fresh),
                    _ => false,
                };
            self.state = if unchanged {
                previous
            } else {
                previous.finish_refresh_for(&self.settings, &requested, result)
            };
            // Only a real state change counts: a dropped result that leaves Loading as Loading,
            // or a repeated identical failure, is not visible.
            changed |= self.state != before;
            // A dropped result says nothing about the current city, so the failure streak and the
            // retry deadline are left as they are.
            if accepted {
                if failed {
                    self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                    self.retry_at = Some(
                        now + weather_retry_delay(self.consecutive_failures, WEATHER_RETRY_CAP),
                    );
                } else {
                    self.consecutive_failures = 0;
                    self.retry_at = None;
                }
            }
        }
        // Opening the popup is only a visibility signal, not a request to bypass the
        // freshness window. Clear it when the current data is fresh so normal tray
        // refresh deadlines remain armed.
        if self.fetch_on_open && !self.is_stale(now) {
            self.fetch_on_open = false;
        }
        if self.fetch_due(now) {
            if let Some(location) = self.settings.location.clone() {
                let before = self.state.clone();
                let state = std::mem::replace(&mut self.state, WeatherState::Disabled);
                self.state = state.begin_refresh(&self.settings);
                // Ready stays Ready while refreshing: starting a fetch is not a visible change.
                changed |= self.state != before;
                self.last_started = Some(now);
                self.fetch_on_open = false;
                self.fetch_when_visible = false;
                // A user-opened or due fetch supersedes the pending retry; the next failure
                // moves the counter forward again.
                self.retry_at = None;
                let rx = Arc::new(Mutex::new(fetch(location.clone())));
                self.inflight = Some(InFlightFetch { location, rx });
            }
        }
        changed
    }
}

impl Default for WeatherHost {
    fn default() -> Self {
        Self::new()
    }
}

/// Production fetch: Open-Meteo through the curl fetcher, on a worker thread.
/// If the thread cannot start, the dropped sender reports a transport error.
#[must_use]
pub fn spawn_weather_fetch(
    location: WeatherLocation,
    waker: Option<Waker>,
) -> mpsc::Receiver<WeatherResult> {
    spawn_worker("flamewm-weather", waker, move || {
        flamewm_integrations_linux::background::lower_current_thread();
        OpenMeteo(CurlFetcher).forecast(&location)
    })
}

type SearchResult = Result<Vec<WeatherLocation>, WeatherError>;

/// Production geocoding search on a worker thread (same fetcher as the forecast).
#[must_use]
pub fn spawn_location_search(query: String, waker: Option<Waker>) -> mpsc::Receiver<SearchResult> {
    spawn_worker("flamewm-weather-search", waker, move || {
        flamewm_integrations_linux::background::lower_current_thread();
        OpenMeteo(CurlFetcher).search(&query)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchStatus {
    #[default]
    Idle,
    Searching,
    NoMatches,
    Failed,
    /// The chosen location could not be saved; the picker stays open to retry.
    SaveFailed,
}

/// Location picker state in the popup host. The query lives here; the
/// results come from one geocoding request at a time.
#[derive(Debug, Clone, Default)]
pub struct LocationSearch {
    pub query: String,
    pub focused: bool,
    pub results: Vec<WeatherLocation>,
    pub status: SearchStatus,
    /// Completion wake for the search worker; set once by the owning loop.
    pub wake: Option<Waker>,
    inflight: Option<Arc<Mutex<mpsc::Receiver<SearchResult>>>>,
}

impl LocationSearch {
    /// Starts a search for the trimmed query. Blank queries are ignored.
    pub fn submit(&mut self, spawn: impl FnOnce(String) -> mpsc::Receiver<SearchResult>) -> bool {
        let query = self.query.trim().to_owned();
        if query.is_empty() {
            return false;
        }
        self.results.clear();
        self.status = SearchStatus::Searching;
        self.inflight = Some(Arc::new(Mutex::new(spawn(query))));
        true
    }

    /// Applies a finished search. Returns true when the visible state changed.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = self.inflight.as_ref() else {
            return false;
        };
        let result = match rx.lock().map(|guard| guard.try_recv()) {
            Ok(Ok(result)) => result,
            Ok(Err(mpsc::TryRecvError::Empty)) => return false,
            Ok(Err(mpsc::TryRecvError::Disconnected)) | Err(_) => Err(WeatherError::Transport),
        };
        self.inflight = None;
        match result {
            Ok(found) if found.is_empty() => self.status = SearchStatus::NoMatches,
            Ok(found) => {
                self.results = found;
                self.status = SearchStatus::Idle;
            }
            Err(_) => self.status = SearchStatus::Failed,
        }
        true
    }

    /// Ends the picker session after a location is chosen or the query is cleared.
    pub fn reset(&mut self) {
        self.query.clear();
        self.results.clear();
        self.status = SearchStatus::Idle;
        self.inflight = None;
    }
}

/// Shared weather test fakes; shared by the sibling `weather_auto` tests.
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::mpsc;

    /// A worker that already finished with `result`; no socket, no thread.
    pub(crate) fn answer<T>(result: T) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::channel();
        tx.send(result).unwrap();
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::answer;
    use super::*;
    use flamewm_weather::weather::{TemperatureUnit, WeatherCondition, WeatherSnapshot};
    use std::cell::Cell;

    fn location() -> WeatherLocation {
        WeatherLocation::new("Berlin", 52.52, 13.41, None).unwrap()
    }

    fn settings(enabled: bool, with_location: bool) -> WeatherSettings {
        WeatherSettings {
            enabled,
            location: with_location.then(location),
            units: TemperatureUnit::Celsius,
        }
    }

    /// Stands in for the network: a ready fixture, no socket, no thread.
    fn fixture_rx() -> mpsc::Receiver<WeatherResult> {
        answer(Ok(WeatherSnapshot {
            location: location(),
            temperature_c: 9,
            condition: WeatherCondition::Clear,
            days: Vec::new(),
            is_day: true,
            fetched_at: 1,
        }))
    }

    fn search_fixture(result: SearchResult) -> impl FnOnce(String) -> mpsc::Receiver<SearchResult> {
        move |_| answer(result)
    }

    #[test]
    fn disabled_or_unconfigured_never_fetches() {
        for s in [
            settings(false, true),
            settings(true, false),
            settings(false, false),
        ] {
            let mut host = WeatherHost::new();
            host.apply_settings(s);
            host.request_open_fetch();
            let calls = Cell::new(0);
            let start = Instant::now();
            for step in 0..5 {
                host.tick(start + WEATHER_REFRESH_INTERVAL * step, |_| {
                    calls.set(calls.get() + 1);
                    fixture_rx()
                });
            }
            assert_eq!(calls.get(), 0);
        }
        let mut host = WeatherHost::new();
        host.apply_settings(settings(false, true));
        assert_eq!(host.state, WeatherState::Disabled);
    }

    #[test]
    fn in_flight_fetch_applies_on_the_tick_that_follows_its_wake() {
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        let start = Instant::now();
        host.set_tray_visible(true, start);
        // Worker that has not answered yet: the sender stays alive, so try_recv is Empty.
        let (tx, rx) = mpsc::channel::<WeatherResult>();
        let mut pending = Some(rx);
        host.tick(start, |_| pending.take().expect("one fetch"));
        assert!(!host.tick(start, |_| unreachable!("fetch in flight")));
        assert_eq!(host.state, WeatherState::Loading);
        tx.send(Ok(WeatherSnapshot {
            location: location(),
            temperature_c: 9,
            condition: WeatherCondition::Clear,
            days: Vec::new(),
            is_day: true,
            fetched_at: 1,
        }))
        .unwrap();
        assert!(host.tick(start, |_| unreachable!()));
        assert!(matches!(host.state, WeatherState::Ready(_)));
    }

    #[test]
    fn a_result_for_another_city_is_dropped_without_arming_a_retry() {
        let start = Instant::now();
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        host.set_tray_visible(true, start);
        // A failure streak for Berlin that a dropped Tokyo result must leave alone.
        host.consecutive_failures = 2;
        // The provider answers for Tokyo while Berlin was requested.
        let tokyo = WeatherLocation::new("Tokyo", 35.68, 139.69, None).unwrap();
        let tokyo_snapshot = WeatherSnapshot {
            location: tokyo,
            temperature_c: 20,
            condition: WeatherCondition::Clear,
            days: Vec::new(),
            is_day: true,
            fetched_at: 1,
        };
        host.tick(start, |_| answer(Ok(tokyo_snapshot)));
        // Loading stays Loading, so dropping the result is not a visible change.
        assert!(!host.tick(start, |_| unreachable!("no refetch while data is fresh")));
        assert_eq!(host.state, WeatherState::Loading);
        assert_eq!(host.consecutive_failures, 2);
        assert!(host.retry_at.is_none());
    }

    /// Blocks until the wake pipe has a byte. Bounded, so a missing wake fails instead of hanging.
    fn wait_for_wake(reader: &UnixStream) -> bool {
        let mut buf = [0_u8; 8];
        for _ in 0..500 {
            match (&*reader).read(&mut buf) {
                Ok(n) if n > 0 => return true,
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        false
    }

    #[test]
    fn worker_completion_wakes_the_reader_once_with_the_result_queued() {
        let wake = ResultWake::new().expect("wake pair");
        let reader = wake.reader();
        let (go, gate) = mpsc::channel::<()>();
        let rx = spawn_worker("test-worker", wake.waker(), move || {
            let _ = gate.recv();
            7_u8
        });
        // Still running: no byte, so the loop has nothing to wake for.
        let mut buf = [0_u8; 8];
        assert!(
            matches!((&*reader).read(&mut buf), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
        );
        assert!(rx.try_recv().is_err());
        go.send(()).unwrap();
        assert!(wait_for_wake(&reader), "completion must wake the reader");
        // The result was queued before the byte, so the woken tick finds it.
        assert_eq!(rx.try_recv(), Ok(7));
        ResultWake::drain(&reader);
        assert!(
            matches!((&*reader).read(&mut buf), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
        );
    }

    #[test]
    fn failed_worker_start_still_wakes_and_reports_disconnect() {
        // A worker dropped without running (the spawn-failure path) writes the wake byte.
        let wake = ResultWake::new().expect("wake pair");
        let reader = wake.reader();
        drop(WakeOnDrop(wake.waker().expect("waker")));
        assert!(wait_for_wake(&reader));
    }

    #[test]
    fn enabled_with_location_fetches_on_open_then_every_refresh_interval() {
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        assert_eq!(host.state, WeatherState::Loading);
        let calls = Cell::new(0);
        let start = Instant::now();
        host.set_tray_visible(true, start);
        let fetch = |_: WeatherLocation| {
            calls.set(calls.get() + 1);
            fixture_rx()
        };
        host.tick(start, fetch);
        assert_eq!(
            calls.get(),
            1,
            "enabling with a location fetches once for the tray"
        );
        host.tick(start, fetch);
        assert!(matches!(host.state, WeatherState::Ready(_)));
        assert_eq!(calls.get(), 1);

        host.request_open_fetch();
        host.tick(start, fetch);
        assert_eq!(calls.get(), 1, "fresh popup open does not refetch");
        host.tick(start, fetch);
        assert_eq!(calls.get(), 1);

        host.tick(
            (start + WEATHER_REFRESH_INTERVAL)
                .checked_sub(Duration::from_secs(1))
                .expect("refresh interval exceeds 1 s"),
            fetch,
        );
        assert_eq!(calls.get(), 1, "still inside the refresh window");
        host.tick(start + WEATHER_REFRESH_INTERVAL, fetch);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn hidden_tray_gates_periodic_fetches_and_popup_open_still_fetches() {
        let calls = Cell::new(0);
        let fetch = |_: WeatherLocation| {
            calls.set(calls.get() + 1);
            fixture_rx()
        };
        let start = Instant::now();
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        // Tray hidden from the first tick: enabling must not fetch.
        host.set_tray_visible(false, start);
        host.tick(start, fetch);
        assert_eq!(calls.get(), 0, "hidden tray does not fetch on enable");
        assert_eq!(host.next_deadline(start), None, "hidden tray arms no wake");
        host.tick(start + WEATHER_REFRESH_INTERVAL * 3, fetch);
        assert_eq!(calls.get(), 0, "hidden tray does not refresh periodically");
        assert_eq!(host.next_deadline(start), None);
        // Opening the popup is explicit user intent and fetches even with the tray hidden.
        host.request_open_fetch();
        host.tick(start, fetch);
        assert_eq!(
            calls.get(),
            1,
            "popup open fetches while the tray is hidden"
        );
    }

    #[test]
    fn showing_a_stale_tray_refreshes_once_and_a_fresh_one_does_not() {
        let calls = Cell::new(0);
        let fetch = |_: WeatherLocation| {
            calls.set(calls.get() + 1);
            fixture_rx()
        };
        let start = Instant::now();
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        host.set_tray_visible(true, start);
        host.tick(start, fetch);
        host.tick(start, fetch);
        assert_eq!(calls.get(), 1);

        // Hidden, then shown again inside the window: the data is fresh, no fetch.
        host.set_tray_visible(false, start + Duration::from_secs(10));
        host.set_tray_visible(true, start + Duration::from_secs(60));
        host.tick(start + Duration::from_secs(60), fetch);
        assert_eq!(calls.get(), 1, "fresh data is not refetched on show");

        // Hidden past the interval, then shown: exactly one refresh on the show tick.
        let late = start + WEATHER_REFRESH_INTERVAL + Duration::from_secs(5);
        host.set_tray_visible(false, late);
        host.tick(late, fetch);
        assert_eq!(calls.get(), 1, "no fetch while hidden even when stale");
        host.set_tray_visible(true, late);
        assert_eq!(
            host.next_deadline(late),
            Some(late),
            "show of a stale tray is due now"
        );
        host.tick(late, fetch);
        assert_eq!(calls.get(), 2, "stale tray refreshes once on show");
        host.tick(late, fetch);
        host.tick(late + Duration::from_secs(1), fetch);
        assert_eq!(calls.get(), 2, "no second refresh from the same show");
    }

    #[test]
    fn refresh_minutes_setting_is_clamped_and_defaults_to_fifteen() {
        let mut host = WeatherHost::new();
        assert_eq!(host.refresh_interval, Duration::from_secs(900));
        host.set_refresh_minutes(Some(1));
        assert_eq!(host.refresh_interval, Duration::from_secs(60));
        host.set_refresh_minutes(Some(500));
        assert_eq!(host.refresh_interval, Duration::from_secs(3600));
        host.set_refresh_minutes(Some(-3));
        assert_eq!(host.refresh_interval, Duration::from_secs(60));
        host.set_refresh_minutes(None);
        assert_eq!(host.refresh_interval, Duration::from_secs(900));
    }

    #[test]
    fn failures_back_off_exponentially_with_a_cap_and_no_idle_wake() {
        fn fail(_: WeatherLocation) -> mpsc::Receiver<WeatherResult> {
            answer(Err(WeatherError::Transport))
        }

        let start = Instant::now();
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        host.set_tray_visible(true, start);
        assert_eq!(
            host.next_deadline(start),
            Some(start),
            "open fetch is immediate"
        );
        host.tick(start, fail);
        host.tick(start, fail);

        let mut at = start;
        let mut delay = WEATHER_RETRY_BASE;
        // 30 s doubling reaches the one hour cap on the eighth failure.
        for _ in 0..8 {
            assert_eq!(host.next_deadline(at), Some(at + delay));
            assert!(!host.fetch_due(
                (at + delay)
                    .checked_sub(Duration::from_secs(1))
                    .expect("retry delay exceeds 1 s")
            ));
            assert!(host.fetch_due(at + delay));
            at += delay;
            host.tick(at, fail);
            assert_eq!(host.next_deadline(at), None, "in flight arms no idle wake");
            host.tick(at, fail);
            delay = (delay * 2).min(WEATHER_RETRY_CAP);
        }
        assert_eq!(delay, WEATHER_RETRY_CAP, "backoff is capped at one hour");
        assert_eq!(host.next_deadline(at), Some(at + WEATHER_RETRY_CAP));

        let recovered = at + WEATHER_RETRY_CAP;
        host.tick(recovered, |_| fixture_rx());
        host.tick(recovered, |_| fixture_rx());
        assert_eq!(
            host.next_deadline(recovered),
            Some(recovered + WEATHER_REFRESH_INTERVAL),
            "a success restores the normal interval"
        );
    }

    #[test]
    fn disabling_drops_the_inflight_fetch_and_stops_refreshing() {
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        let calls = Cell::new(0);
        let start = Instant::now();
        host.request_open_fetch();
        host.tick(start, |_| {
            calls.set(calls.get() + 1);
            fixture_rx()
        });
        host.apply_settings(settings(false, true));
        assert_eq!(host.state, WeatherState::Disabled);
        host.tick(start + WEATHER_REFRESH_INTERVAL * 2, |_| {
            calls.set(calls.get() + 1);
            fixture_rx()
        });
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn unchanged_forecast_is_not_a_visible_change() {
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        let start = Instant::now();
        host.set_tray_visible(true, start);
        assert!(
            !host.tick(start, |_| fixture_rx()),
            "fetch start while Loading is quiet"
        );
        assert!(
            host.tick(start, |_| unreachable!()),
            "first forecast is a change"
        );
        let later = start + WEATHER_REFRESH_INTERVAL;
        assert!(
            !host.tick(later, |_| fixture_rx()),
            "fetch start on Ready is quiet"
        );
        assert!(
            !host.tick(later, |_| unreachable!()),
            "same forecast is quiet"
        );
        assert!(matches!(host.state, WeatherState::Ready(_)));
    }

    #[test]
    fn offline_holds_periodic_fetches_until_the_network_returns() {
        let calls = Cell::new(0);
        let fetch = |_: WeatherLocation| {
            calls.set(calls.get() + 1);
            fixture_rx()
        };
        let start = Instant::now();
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        host.set_tray_visible(true, start);
        host.set_online(false, start);
        host.tick(start, fetch);
        assert_eq!(calls.get(), 0, "offline does not fetch on enable");
        assert_eq!(host.next_deadline(start), None, "offline arms no wake");
        let later = start + WEATHER_REFRESH_INTERVAL;
        host.set_online(false, later);
        host.tick(later, fetch);
        assert_eq!(calls.get(), 0, "offline does not fetch when due");
        host.set_online(true, later);
        assert_eq!(
            host.next_deadline(later),
            Some(later),
            "network back fetches now"
        );
        host.tick(later, fetch);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn network_up_edges_inside_the_spacing_keep_a_pending_retry() {
        fn fail(_: WeatherLocation) -> mpsc::Receiver<WeatherResult> {
            answer(Err(WeatherError::Transport))
        }
        let start = Instant::now();
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        host.set_tray_visible(true, start);
        host.tick(start, fail);
        host.tick(start, fail);
        let retry = start + WEATHER_RETRY_BASE;
        assert_eq!(host.next_deadline(start), Some(retry));

        // A flap inside the spacing leaves the backoff deadline where it was.
        host.set_online(false, start);
        host.set_online(true, start + Duration::from_secs(10));
        assert_eq!(host.next_deadline(start), Some(retry));

        // An edge after the spacing clears the retry and fetches now.
        let later = start + NETWORK_UP_RETRY_SPACING;
        host.set_online(false, later);
        host.set_online(true, later);
        assert_eq!(host.next_deadline(later), Some(later));
    }

    #[test]
    fn feed_mirrors_settings_and_state() {
        let mut host = WeatherHost::new();
        host.apply_settings(settings(true, true));
        let feed = host.feed();
        assert!(feed.settings.enabled);
        assert_eq!(feed.state, WeatherState::Loading);
    }

    #[test]
    fn location_search_ignores_blank_and_applies_results() {
        let mut search = LocationSearch {
            query: "   ".to_owned(),
            ..LocationSearch::default()
        };
        assert!(!search.submit(search_fixture(Ok(Vec::new()))));
        assert_eq!(search.status, SearchStatus::Idle);

        search.query = " Berlin ".to_owned();
        assert!(search.submit(search_fixture(Ok(vec![location()]))));
        assert_eq!(search.status, SearchStatus::Searching);
        assert!(search.poll());
        assert_eq!(search.results, vec![location()]);
        assert_eq!(search.status, SearchStatus::Idle);
        assert!(!search.poll(), "a settled search polls quietly");
    }

    #[test]
    fn location_search_applies_its_result_only_when_polled() {
        let mut search = LocationSearch {
            query: "Berlin".to_owned(),
            ..LocationSearch::default()
        };
        let (tx, rx) = mpsc::channel::<SearchResult>();
        let mut pending = Some(rx);
        assert!(search.submit(|_| pending.take().expect("one search")));
        assert!(!search.poll(), "no result yet");
        tx.send(Ok(vec![location()])).unwrap();
        assert!(search.poll());
        assert_eq!(search.results, vec![location()]);
    }

    #[test]
    fn location_search_reports_empty_and_failed_results() {
        let mut search = LocationSearch {
            query: "zzz".to_owned(),
            ..LocationSearch::default()
        };
        search.submit(search_fixture(Ok(Vec::new())));
        search.poll();
        assert_eq!(search.status, SearchStatus::NoMatches);
        assert_eq!(search.results.len(), 0);

        search.submit(search_fixture(Err(WeatherError::Transport)));
        search.poll();
        assert_eq!(search.status, SearchStatus::Failed);
    }

    #[test]
    fn dropped_search_worker_reports_transport_failure() {
        let mut search = LocationSearch {
            query: "Oslo".to_owned(),
            ..LocationSearch::default()
        };
        search.submit(|_| mpsc::channel().1);
        // The sender was dropped immediately: the worker vanished without a result.
        assert!(search.poll());
        assert_eq!(search.status, SearchStatus::Failed);
    }

    #[test]
    fn reset_clears_the_picker_session() {
        let mut search = LocationSearch {
            query: "Berlin".to_owned(),
            ..LocationSearch::default()
        };
        search.submit(search_fixture(Ok(vec![location()])));
        search.poll();
        search.reset();
        assert_eq!(search.query.len(), 0);
        assert_eq!(search.results.len(), 0);
        assert_eq!(search.status, SearchStatus::Idle);
    }
}

#[cfg(test)]
mod flow_tests {
    use super::test_support::answer;
    use super::*;
    use crate::projection::{project_weather_popup, project_weather_tray};
    use flamewm_ui_x11::test_support::RecordingUiDoc;
    use flamewm_ui_x11::UiColor;
    use flamewm_weather::weather::{
        DayForecast, TemperatureUnit, WeatherCondition, WeatherSnapshot,
    };
    use std::cell::Cell;

    const VEIL: UiColor = UiColor {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };

    fn berlin() -> WeatherLocation {
        WeatherLocation::new("Berlin", 52.52, 13.41, Some("Germany")).unwrap()
    }

    fn enabled_settings() -> WeatherSettings {
        WeatherSettings {
            enabled: true,
            location: Some(berlin()),
            units: TemperatureUnit::Celsius,
        }
    }

    fn week_snapshot() -> WeatherSnapshot {
        WeatherSnapshot {
            location: berlin(),
            temperature_c: 21,
            condition: WeatherCondition::Clear,
            days: (0..7)
                .map(|i| DayForecast {
                    date: format!("2026-10-{:02}", 16 + i),
                    condition: WeatherCondition::Rain,
                    min_c: 3,
                    max_c: 14,
                })
                .collect(),
            is_day: true,
            fetched_at: 1,
        }
    }

    /// Starts one fetch answered by `result`, then polls it on the next tick.
    fn refresh(host: &mut WeatherHost, now: Instant, result: WeatherResult) {
        host.tick(now, |_| answer(result));
        host.tick(now, |_| unreachable!("a fetch is already in flight"));
    }

    fn tray_of(host: &WeatherHost) -> RecordingUiDoc {
        let feed = host.feed();
        let mut doc = RecordingUiDoc::default();
        project_weather_tray(&mut doc, &feed.state, feed.settings.units, true, true).unwrap();
        doc
    }

    fn popup_of(host: &WeatherHost) -> RecordingUiDoc {
        let feed = host.feed();
        let mut doc = RecordingUiDoc::default();
        project_weather_popup(
            &mut doc,
            &feed.state,
            &feed.settings,
            &LocationSearch::default(),
            VEIL,
            true,
        )
        .unwrap();
        doc
    }

    #[test]
    fn no_http_before_a_location_is_chosen() {
        let mut host = WeatherHost::new();
        host.apply_settings(WeatherSettings {
            enabled: true,
            location: None,
            units: TemperatureUnit::Celsius,
        });
        host.request_open_fetch();
        let calls = Cell::new(0);
        host.tick(Instant::now(), |_| {
            calls.set(calls.get() + 1);
            answer(Ok(week_snapshot()))
        });
        assert_eq!(calls.get(), 0);
        assert_eq!(host.state, WeatherState::Unconfigured);
        assert_eq!(tray_of(&host).texts["tray-weather-temp"], "--");
    }

    #[test]
    fn picked_location_fetches_then_shows_tray_text_and_seven_rows() {
        let mut host = WeatherHost::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        host.apply_settings(enabled_settings());
        host.set_tray_visible(true, now);
        host.tick(now, |_| {
            calls.set(calls.get() + 1);
            answer(Ok(week_snapshot()))
        });
        assert_eq!(calls.get(), 1, "enabling with a location fetches once");
        assert_eq!(host.state, WeatherState::Loading);
        host.tick(now, |_| unreachable!("a fetch is already in flight"));
        assert!(matches!(host.state, WeatherState::Ready(_)));
        assert_eq!(calls.get(), 1);

        let tray = tray_of(&host);
        assert_eq!(tray.texts["tray-weather-temp"], "21\u{b0}");
        assert!(tray.visible["tray-weather-clear"]);
        let popup = popup_of(&host);
        assert_eq!(popup.texts["weather-temp"], "21\u{b0}");
        assert!(popup.visible["weather-day-7-name"]);
        assert!(!popup.visible.contains_key("weather-day-8-name"));
    }

    #[test]
    fn failed_refresh_keeps_last_data_offline_and_failed_first_load_shows_error() {
        let mut host = WeatherHost::new();
        let now = Instant::now();
        host.apply_settings(enabled_settings());
        host.set_tray_visible(true, now);
        refresh(&mut host, now, Ok(week_snapshot()));
        host.request_open_fetch();
        refresh(
            &mut host,
            now + WEATHER_REFRESH_INTERVAL,
            Err(WeatherError::Transport),
        );
        assert!(matches!(host.state, WeatherState::Offline(Some(_))));
        assert_eq!(tray_of(&host).texts["tray-weather-temp"], "21\u{b0}");
        assert_eq!(popup_of(&host).texts["weather-state"], "Offline");

        let mut failed = WeatherHost::new();
        failed.apply_settings(enabled_settings());
        failed.set_tray_visible(true, now);
        refresh(&mut failed, now, Err(WeatherError::Transport));
        assert_eq!(failed.state, WeatherState::Error(WeatherError::Transport));
        assert_eq!(tray_of(&failed).texts["tray-weather-temp"], "--");
        assert_eq!(
            popup_of(&failed).texts["weather-state"],
            "Could not load weather"
        );
    }

    #[test]
    fn changing_location_drops_the_previous_city_snapshot() {
        let mut host = WeatherHost::new();
        let now = Instant::now();
        host.apply_settings(enabled_settings());
        refresh(&mut host, now, Ok(week_snapshot()));
        let mut other = enabled_settings();
        other.location = Some(WeatherLocation::new("Paris", 48.85, 2.35, None).unwrap());
        host.apply_settings(other);
        assert_eq!(host.state, WeatherState::Loading);
        assert_eq!(tray_of(&host).texts["tray-weather-temp"], "--");
    }
}
