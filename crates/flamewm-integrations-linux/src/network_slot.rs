//! Fail-soft ownership of the optional `NetworkManager` system-bus provider.
//!
//! An unreachable system bus must not abort the desktop: the slot degrades to
//! `Unavailable`, which publishes the same snapshot as a missing `NetworkManager`.

use std::time::{Duration, Instant};

use flamewm_api::system::{NetworkKind, NetworkSnapshot, ServiceAvailability, SystemAction};
use flamewm_api::{FlameError, FlameResult};
use flamewm_dbus_reactor::{BusWatch, DormantWatch};

use crate::absent_service::capped_doubling;
use crate::network_manager::NetworkManagerProvider;

/// Reconnect schedule for a slot whose system bus or `NetworkManager` is absent: 5 s after the first
/// failure, doubling per failure, capped at 60 s, so a host without `NetworkManager` wakes the
/// reactor about once a minute instead of every 5 s. One attempt per delay rides the existing
/// `on_ready`/`reconcile` cadence and the reactor wake `next_retry_in` exposes; it never spawns a
/// thread or timer of its own.
const RETRY_FLOOR: Duration = Duration::from_secs(5);
const RETRY_CAP: Duration = Duration::from_secs(60);

/// Delay before the next attempt after `failures` consecutive failed connects.
fn retry_delay(failures: u8) -> Duration {
    capped_doubling(failures, RETRY_FLOOR, RETRY_CAP)
}

/// Lead time for a wake whose expiry has already passed. The sweep clears every due entry, so a due
/// deadline after a sweep means a handler failed to clear it; this floor keeps that from spinning
/// the loop, at a cost of at most one wake per second.
const DUE_WAKE_FLOOR: Duration = Duration::from_secs(1);

/// Turns a provider expiry instant into a wake instant. A future expiry stays exact; a due one is
/// pushed out by [`DUE_WAKE_FLOOR`] so it is never a zero-length wait. `None` stays `None`.
fn wake_deadline(next: Option<Instant>, now: Instant) -> Option<Instant> {
    next.map(|at| if at > now { at } else { now + DUE_WAKE_FLOOR })
}

/// `NetworkManager` provider slot. `Unavailable` keeps the reason and a never-ready fd so the
/// reactor registration shape is unchanged without any timer or polling.
pub enum NetworkManagerSlot {
    Connected(NetworkManagerProvider),
    Unavailable(Unavailable),
}

pub struct Unavailable {
    reason: String,
    dormant: DormantWatch,
    connect: Box<dyn FnMut() -> FlameResult<NetworkManagerProvider>>,
    /// Set by `start()`, cleared by `stop()`: a never-started slot stays quiet.
    wanted: bool,
    /// Earliest next reconnect attempt while `wanted`; `None` until `start()` arms it.
    retry_at: Option<Instant>,
    /// Consecutive failed connects since the last success; sets the next delay. A successful
    /// connect replaces this variant, so the count resets with it.
    failures: u8,
}

impl NetworkManagerSlot {
    pub fn connect() -> FlameResult<Self> {
        Self::connect_with(NetworkManagerProvider::connect)
    }

    /// Seam for tests: a failing connector yields `Unavailable` instead of an error.
    /// The connector is retained so the bounded retry can re-run it in-session.
    pub fn connect_with(
        connect: impl FnMut() -> FlameResult<NetworkManagerProvider> + 'static,
    ) -> FlameResult<Self> {
        let mut connect = Box::new(connect);
        match connect() {
            Ok(provider) => Ok(Self::Connected(provider)),
            Err(error) => {
                let dormant = DormantWatch::new()?;
                Ok(Self::Unavailable(Unavailable {
                    reason: error.to_string(),
                    dormant,
                    connect,
                    wanted: false,
                    retry_at: None,
                    // The failed constructor connect is the first failure.
                    failures: 1,
                }))
            }
        }
    }

    pub fn start(&mut self) -> FlameResult<()> {
        match self {
            Self::Connected(provider) => provider.start(),
            Self::Unavailable(unavailable) => {
                // Fail-soft: stay `Unavailable` now, but arm the bounded retry so a
                // system bus that appears later in the same session is picked up
                // without a stop/start cycle.
                unavailable.wanted = true;
                unavailable.retry_at = Some(Instant::now() + retry_delay(unavailable.failures));
                Ok(())
            }
        }
    }

    pub fn stop(&mut self) {
        match self {
            Self::Connected(provider) => provider.stop(),
            Self::Unavailable(unavailable) => {
                unavailable.wanted = false;
                unavailable.retry_at = None;
                // The next start opens a new failure series, so its first reconnect waits the floor
                // instead of the backoff left over from an outage that ended before the stop.
                unavailable.failures = 1;
            }
        }
    }

    /// Reconnects when the armed retry is due. Returns whether a provider is now
    /// connected, so the caller re-registers the reactor watch on the new fd.
    /// A reconnected slot that was started is started immediately (best-effort:
    /// a failed provider start stays fail-soft, and the provider's
    /// owner-appearance path still recovers it once the bus answers).
    pub fn retry_if_due(&mut self, now: Instant) -> bool {
        let outcome = {
            let unavailable = match self {
                Self::Connected(_) => return true,
                Self::Unavailable(unavailable) => unavailable,
            };
            let due =
                unavailable.wanted && unavailable.retry_at.is_some_and(|retry_at| now >= retry_at);
            if due {
                match (unavailable.connect)() {
                    Ok(provider) => Some(provider),
                    Err(error) => {
                        unavailable.reason = error.to_string();
                        unavailable.failures = unavailable.failures.saturating_add(1);
                        unavailable.retry_at = Some(now + retry_delay(unavailable.failures));
                        None
                    }
                }
            } else {
                None
            }
        };
        let Some(mut provider) = outcome else {
            return matches!(self, Self::Connected(_));
        };
        if let Err(error) = provider.start() {
            eprintln!(
                "flamewm: NetworkManager reconnected but its start failed, waiting for the bus to answer: {error}"
            );
        }
        *self = Self::Connected(provider);
        true
    }

    /// Time until the next reconnect attempt. `None` while connected or when
    /// `start()` was never requested. The caller arms this as a reactor wake
    /// and calls [`Self::retry_if_due`] when it fires.
    #[must_use]
    pub fn next_retry_in(&self, now: Instant) -> Option<Duration> {
        match self {
            Self::Connected(_) => None,
            Self::Unavailable(unavailable) if unavailable.wanted => unavailable
                .retry_at
                .map(|retry_at| retry_at.saturating_duration_since(now)),
            Self::Unavailable(_) => None,
        }
    }

    /// Wake instant for the connected provider's oldest request or secret prompt expiry (see
    /// [`wake_deadline`]). `None` while unconnected or when nothing is pending.
    #[must_use]
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        wake_deadline(
            self.provider()
                .and_then(NetworkManagerProvider::next_deadline),
            now,
        )
    }

    #[must_use]
    pub fn provider(&self) -> Option<&NetworkManagerProvider> {
        match self {
            Self::Connected(provider) => Some(provider),
            Self::Unavailable(_) => None,
        }
    }

    /// Revision of the published snapshot. `Unavailable` never changes, so it stays `0`.
    #[must_use]
    pub fn revision(&self) -> u64 {
        match self {
            Self::Connected(provider) => provider.revision(),
            Self::Unavailable(_) => 0,
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> NetworkSnapshot {
        match self {
            Self::Connected(provider) => provider.snapshot(),
            Self::Unavailable(_) => NetworkSnapshot {
                availability: ServiceAvailability::Unavailable,
                kind: NetworkKind::Unavailable,
                ..NetworkSnapshot::default()
            },
        }
    }

    #[must_use]
    pub fn watch(&self) -> BusWatch {
        match self {
            Self::Connected(provider) => provider.watch(),
            Self::Unavailable(unavailable) => unavailable.dormant.watch(None),
        }
    }

    pub fn on_ready(&mut self) -> FlameResult<usize> {
        if let Self::Connected(provider) = self {
            let result = provider.on_ready();
            return self.degrade_on_failure(result, 0);
        }
        // The dormant fd never fires, so this rides other sources' turns plus
        // the wake `next_retry_in` arms; a due retry may swap in a Connected
        // provider whose watch the caller then re-registers.
        self.retry_if_due(Instant::now());
        Ok(0)
    }

    pub fn reconcile(&mut self) -> FlameResult<bool> {
        if !matches!(self, Self::Connected(_)) {
            self.retry_if_due(Instant::now());
        }
        let result = match self {
            Self::Connected(provider) => provider.reconcile(),
            Self::Unavailable(_) => return Ok(false),
        };
        // A demotion changes the published snapshot, so it reports a change.
        self.degrade_on_failure(result, true)
    }

    /// A bus failure on a connected provider (system-bus restart, EOF) must not end the WM turn:
    /// the dead fd would stay readable forever and an `Err` is session-fatal upstream. The provider
    /// is dropped, `watch()` falls back to the dormant fd, the slot publishes `Unavailable`, and the
    /// bounded retry reconnects it. Only a failure to build the dormant fd is still an error.
    fn degrade_on_failure<T>(&mut self, result: FlameResult<T>, fallback: T) -> FlameResult<T> {
        let error = match result {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let Ok(dormant) = DormantWatch::new() else {
            return Err(error);
        };
        // A live failure starts a new failure series, so the first reconnect waits the floor.
        let delay = retry_delay(1);
        eprintln!(
            "flamewm: NetworkManager bus failed, reconnecting in {} s: {error}",
            delay.as_secs()
        );
        *self = Self::Unavailable(Unavailable {
            reason: error.to_string(),
            dormant,
            connect: Box::new(NetworkManagerProvider::connect),
            wanted: true,
            retry_at: Some(Instant::now() + delay),
            failures: 1,
        });
        Ok(fallback)
    }

    pub fn perform_action(
        &mut self,
        action: SystemAction,
        snapshot: &NetworkSnapshot,
    ) -> FlameResult<()> {
        match self {
            Self::Connected(provider) => provider.perform_action(action, snapshot),
            Self::Unavailable(unavailable) => Err(FlameError::unavailable(format!(
                "NetworkManager unavailable: {}",
                unavailable.reason
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use flamewm_api::ports::FdEvents;
    use std::cell::Cell;
    use std::process::Command;
    use std::rc::Rc;

    use flamewm_api::ErrorCode;

    use super::*;

    const CHILD_ENV: &str = "FLAMEWM_NM_ABSENT_BUS_CHILD";

    fn failing_connector() -> FlameResult<NetworkManagerProvider> {
        Err(FlameError::unavailable(
            "D-Bus connection failed: Failed to connect to socket /nonexistent/flamewm-test-bus",
        ))
    }

    // OBSERVABLE: an absent bus is retried on a doubling schedule capped at 60 s, not every 5 s.
    // MUTATION: a fixed interval gives 5 s waits forever; a missing failure count stays at 5 s.
    #[test]
    fn absent_bus_retries_back_off_to_a_sixty_second_cap() {
        let attempts = Rc::new(Cell::new(0_u32));
        let counter = Rc::clone(&attempts);
        let mut slot = NetworkManagerSlot::connect_with(move || {
            counter.set(counter.get() + 1);
            failing_connector()
        })
        .expect("unreachable system bus must not fail the constructor");
        assert_eq!(attempts.get(), 1, "the constructor makes the first attempt");

        let mut now = Instant::now();
        slot.start().expect("start arms the first retry");
        let mut waits = Vec::new();
        for _ in 0..7 {
            let wait = slot.next_retry_in(now).expect("armed while wanted");
            waits.push(wait.as_secs());
            now += wait;
            assert!(!slot.retry_if_due(now), "the bus is still absent");
        }
        assert_eq!(attempts.get(), 8);
        assert_eq!(waits, [5, 10, 20, 40, 60, 60, 60]);
    }

    // OBSERVABLE: a restart after stop waits the 5 s floor, not the backoff of the earlier outage.
    // MUTATION: keeping the failure count across stop makes the first wait 40 s or more.
    #[test]
    fn restart_after_stop_begins_a_new_failure_series() {
        let mut slot = NetworkManagerSlot::connect_with(failing_connector)
            .expect("unreachable system bus must not fail the constructor");
        slot.start().expect("start arms the first retry");
        let mut now = Instant::now();
        for _ in 0..4 {
            now += slot.next_retry_in(now).expect("armed while wanted");
            assert!(!slot.retry_if_due(now), "the bus is still absent");
        }
        slot.stop();
        slot.start().expect("restart arms the first retry");
        let wait = slot
            .next_retry_in(Instant::now())
            .expect("armed after restart");
        assert!(
            wait > Duration::from_secs(4) && wait <= Duration::from_secs(5),
            "restart waited {wait:?}, expected the 5 s floor"
        );
    }

    #[test]
    fn failing_connector_yields_unavailable_without_error_or_panic() {
        let mut slot = NetworkManagerSlot::connect_with(failing_connector)
            .expect("unreachable system bus must not fail the constructor");

        assert!(slot.provider().is_none());
        assert_eq!(
            slot.snapshot().availability,
            ServiceAvailability::Unavailable
        );
        assert_eq!(slot.snapshot().kind, NetworkKind::Unavailable);
        slot.start().expect("start is a no-op when unavailable");
        assert!(!slot.reconcile().expect("reconcile is a no-op"));
        assert_eq!(slot.on_ready().expect("on_ready is a no-op"), 0);
        slot.stop();
    }

    #[test]
    fn unavailable_slot_rejects_network_actions_with_unavailable_code() {
        let mut slot = NetworkManagerSlot::connect_with(failing_connector).unwrap();
        let snapshot = slot.snapshot();

        let error = slot
            .perform_action(SystemAction::Scan, &snapshot)
            .expect_err("actions must not silently succeed without NetworkManager");

        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(error.message.contains("D-Bus connection failed"));
    }

    #[test]
    fn unavailable_slot_watch_is_a_valid_never_ready_fd() {
        let slot = NetworkManagerSlot::connect_with(failing_connector).unwrap();
        let watch = slot.watch();

        assert!(watch.fd >= 0, "reactor registration needs a real fd");
        assert_eq!(watch.events, FdEvents::READABLE);
    }

    #[test]
    fn absent_system_bus_degrades_to_unavailable() {
        if std::env::var_os(CHILD_ENV).is_some() {
            let mut slot = NetworkManagerSlot::connect()
                .expect("absent system bus must not fail the constructor");
            assert_eq!(
                slot.snapshot().availability,
                ServiceAvailability::Unavailable
            );
            slot.start().expect("start degrades");
            assert_eq!(slot.on_ready().expect("on_ready degrades"), 0);
            return;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let status = Command::new(exe)
            .args([
                "--exact",
                "network_slot::tests::absent_system_bus_degrades_to_unavailable",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, "1")
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                "unix:path=/nonexistent/flamewm-test-bus",
            )
            .status()
            .expect("spawn child test process");
        assert!(status.success(), "child exited with {status}");
    }

    // OBSERVABLE: a pending expiry wakes the loop at its own instant while it is ahead, and a due
    // expiry is pushed out by the floor instead of being returned in the past (a zero-length wait
    // that would spin the loop until the sweep clears it).
    // MUTATION: returning the raw instant makes a due entry a zero wait on every turn; dropping the
    // floor's `now +` term returns the past instant itself.
    #[test]
    fn wake_deadline_keeps_future_expiry_and_floors_due_expiry() {
        let now = Instant::now();
        let past = now
            .checked_sub(Duration::from_secs(3))
            .expect("monotonic clock has run for 3 s");
        let later = now + Duration::from_secs(7);

        assert_eq!(wake_deadline(None, now), None);
        assert_eq!(wake_deadline(Some(later), now), Some(later));
        assert_eq!(wake_deadline(Some(now), now), Some(now + DUE_WAKE_FLOOR));
        assert_eq!(wake_deadline(Some(past), now), Some(now + DUE_WAKE_FLOOR));
    }
}
