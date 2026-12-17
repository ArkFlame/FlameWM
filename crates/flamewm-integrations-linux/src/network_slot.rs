//! Fail-soft ownership of the optional `NetworkManager` system-bus provider.
//!
//! An unreachable system bus must not abort the desktop: the slot degrades to
//! `Unavailable`, which publishes the same snapshot as a missing `NetworkManager`.

use std::time::{Duration, Instant};

use flamewm_api::system::{NetworkKind, NetworkSnapshot, ServiceAvailability, SystemAction};
use flamewm_api::{FlameError, FlameResult};
use flamewm_dbus_reactor::{BusWatch, DormantWatch};

use crate::network_manager::NetworkManagerProvider;

/// Bounded reconnect interval for a slot whose initial bus connect failed. One
/// attempt per interval rides the existing `on_ready`/`reconcile` cadence (and
/// the reactor wake `next_retry_in` exposes, mirroring the MPRIS provider);
/// it never spawns a thread or timer of its own.
const RETRY_DELAY: Duration = Duration::from_secs(5);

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
                unavailable.retry_at = Some(Instant::now() + RETRY_DELAY);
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
                        unavailable.retry_at = Some(now + RETRY_DELAY);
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
        let _ = provider.start();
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
        if matches!(self, Self::Connected(_)) {
            let Self::Connected(provider) = self else {
                unreachable!("checked connected above")
            };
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
        eprintln!(
            "flamewm: NetworkManager bus failed, reconnecting in {} s: {error}",
            RETRY_DELAY.as_secs()
        );
        *self = Self::Unavailable(Unavailable {
            reason: error.to_string(),
            dormant,
            connect: Box::new(NetworkManagerProvider::connect),
            wanted: true,
            retry_at: Some(Instant::now() + RETRY_DELAY),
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
    use std::process::Command;

    use flamewm_api::ErrorCode;

    use super::*;

    const CHILD_ENV: &str = "FLAMEWM_NM_ABSENT_BUS_CHILD";

    fn failing_connector() -> FlameResult<NetworkManagerProvider> {
        Err(FlameError::unavailable(
            "D-Bus connection failed: Failed to connect to socket /nonexistent/flamewm-test-bus",
        ))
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
}
