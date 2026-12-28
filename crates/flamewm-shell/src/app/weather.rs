//! Weather tick, feed publication.

use super::*;
use std::time::{Duration, Instant};

/// Delays before a refused weather feed is attempted again, in order. The last one repeats, so a
/// popup host that stays stalled costs one wake every two seconds rather than two a second.
const FEED_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

/// Delay before the attempt that follows `refusals` consecutive refusals.
fn feed_retry_delay(refusals: u8) -> Duration {
    FEED_RETRY_DELAYS[usize::from(refusals).min(FEED_RETRY_DELAYS.len() - 1)]
}

/// Delays after a failed tray projection, in order. Once they are spent the tray waits for the
/// next weather change instead of re-projecting on a timer.
const TRAY_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(8),
];

/// Delay before retry `failures` (0-based count of failures already recorded), or `None` once
/// the retry budget is spent.
fn tray_retry_delay(failures: u8) -> Option<Duration> {
    TRAY_RETRY_DELAYS.get(usize::from(failures)).copied()
}

/// Settings the tray projection reads besides the weather data. A change here must reproject
/// even when the data itself did not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TrayPresentation {
    units: flamewm_weather::weather::TemperatureUnit,
    shown: bool,
    tint: bool,
}

/// Bounded retry state for a failed weather tray projection or redraw. A transient pipe-full
/// keeps `weather_feed_pending` instead; this only covers a projection that keeps failing.
/// It also remembers the last attempted projection inputs, so a settings-only change (units,
/// visibility or tint) reprojects once instead of waiting for new weather data.
#[derive(Debug, Default)]
pub(crate) struct WeatherTrayRetry {
    failures: u8,
    due: Option<Instant>,
    projected: Option<TrayPresentation>,
}

impl WeatherTrayRetry {
    /// Next retry deadline, if one is armed.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.due
    }

    /// True when an armed retry has come due.
    pub(crate) fn is_due(&self, now: Instant) -> bool {
        self.due.is_some_and(|due| now >= due)
    }

    /// Clears the budget, any armed retry and the last projection record: on a successful
    /// projection or new weather data.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Drops the budget and any armed retry, keeping the last projection record. Used while
    /// the tray is hidden: a hidden tray has nothing to retry, and keeping the key lets the
    /// hide transition still project once while a later show starts with a fresh budget
    /// instead of inheriting attempts spent while invisible.
    pub(crate) fn disarm(&mut self) {
        self.failures = 0;
        self.due = None;
    }

    /// Inputs of the last attempted projection, if any.
    pub(crate) fn projected(&self) -> Option<TrayPresentation> {
        self.projected
    }

    /// Forgets the last projection record so the next tick projects once more. Used when a panel
    /// document is created from the template: its weather nodes hold template defaults that only
    /// a weather projection rewrites.
    pub(crate) fn forget_projection(&mut self) {
        self.projected = None;
    }

    /// Records the projection inputs just attempted, so an unchanged settings key does not
    /// retrigger a projection on every tick.
    pub(crate) fn mark_projected(&mut self, presentation: TrayPresentation) {
        self.projected = Some(presentation);
    }

    /// Records a failed projection at `now` and arms the next retry, or disarms when the
    /// budget is spent. Returns the armed deadline.
    pub(crate) fn record_failure(&mut self, now: Instant) -> Option<Instant> {
        self.due = tray_retry_delay(self.failures).map(|delay| now + delay);
        self.failures = self.failures.saturating_add(1);
        self.due
    }
}

impl ShellLoop {
    /// Weather tick: no timers and no fetch while disabled or while the tray item is hidden.
    /// Projects the tray and pushes the feed only when the scheduler changed, a settings
    /// snapshot arrived, or a bounded tray retry came due.
    pub(super) fn tick_weather(&mut self, runtime: &mut SurfaceRuntime, now: Instant) {
        let shown =
            crate::entry::settings_projection::taskbar_weather_item(self.settings_cache.as_ref());
        // A settings change that moves the weather location is already authoritative in
        // `self.weather.settings` before this tick. Drop the supervisor's replay cache so a
        // host restarted in the gap cannot resurrect the pre-pick feed; the push below
        // repopulates it from the new location. Only the weather location is compared, so an
        // unrelated settings snapshot never clears a still-valid cache.
        if self
            .quick_control
            .cached_weather()
            .is_some_and(|feed| feed.settings.location != self.weather.settings.location)
        {
            self.quick_control.clear_weather();
        }
        // Visibility first: a hidden tray suppresses periodic fetches, and showing a stale
        // tray refreshes once inside the same tick.
        self.weather.set_tray_visible(shown, now);
        // Offline holds periodic and retry fetches; the network-up edge fetches once. Read from
        // the borrowed snapshot, so this costs no clone.
        let online = flamewm_shell::weather_host::network_may_fetch(
            self.shell.snapshot().system.network.availability,
        );
        self.weather.set_online(online, now);
        // Clone the wake writer only when a fetch actually starts: an idle tick with no
        // due fetch previously paid an Arc clone for a waker it never used.
        let wake = &self.result_wake;
        let changed = self.weather.tick(now, |location| {
            flamewm_shell::weather_host::spawn_weather_fetch(location, wake.waker())
        });
        // New data gets a fresh tray retry budget.
        if changed {
            self.weather_tray_retry.reset();
        }
        // A hidden tray is never retried: keep its last key so the hide transition still
        // projects once, but drop the armed deadline and spent budget so showing it again
        // starts fresh instead of inheriting attempts burned while invisible.
        if !shown {
            self.weather_tray_retry.disarm();
        }
        let retry_due = shown && self.weather_tray_retry.is_due(now);
        // Inputs the tray projection reads besides the weather data. Units, visibility or tint
        // can change with no new data, so `changed` alone would leave the tray stale. `None`
        // means nothing was projected yet: the first projection uses current settings.
        let presentation = TrayPresentation {
            units: self.weather.settings.units,
            shown,
            tint: flamewm_weather::weather_tint::tint_enabled(self.settings_cache.as_ref()),
        };
        // `None` means no panel document has been projected since the last reset or panel
        // creation, so the tray must be written once from the current state.
        let tray_unprojected = self.weather_tray_retry.projected().is_none();
        let presentation_changed = self
            .weather_tray_retry
            .projected()
            .is_some_and(|projected| projected != presentation);
        // A refused feed is attempted once its stored deadline passes. Wakes that arrive before
        // it do not re-attempt, so they cannot push that deadline forward.
        let feed_due =
            self.weather_feed_pending && self.weather_feed_retry_at.is_none_or(|at| now >= at);
        let tray_due = changed || retry_due || presentation_changed || tray_unprojected;
        if !(tray_due || feed_due) {
            return;
        }
        let feed = self.weather.feed();
        // A feed-only retry leaves the tray alone: its last projection already matches the data.
        if tray_due {
            let units = presentation.units;
            let tint = presentation.tint;
            // All native monitor panels own independent retained documents. A weather
            // tick must update every panel, not just the primary surface (a stale
            // second monitor otherwise keeps the previous condition/temperature).
            let mut tray_ok = true;
            for panel in self.surfaces.panel_handles() {
                let projected = runtime.with_document(panel, |document| {
                    projection::project_weather_tray(document, &feed.state, units, shown, tint)
                });
                if let Err(error) = &projected {
                    crate::log_limit::emit(
                        "weather tray projection failed",
                        format_args!("flamewm-shell: weather tray projection failed: {error:?}"),
                    );
                    tray_ok = false;
                }
                if let Err(error) = runtime.redraw(panel) {
                    crate::log_limit::emit(
                        "weather tray redraw failed",
                        format_args!("flamewm-shell: weather tray redraw failed: {error:?}"),
                    );
                    tray_ok = false;
                }
            }
            if tray_ok {
                self.weather_tray_retry.reset();
            } else if shown && self.weather_tray_retry.record_failure(now).is_none() {
                crate::log_limit::emit(
                    "weather tray retries exhausted",
                    format_args!(
                        "flamewm-shell: weather tray still failing after retries; waiting for the next weather change"
                    ),
                );
            }
            // Mark even a failed attempt: the bounded retry, not the settings key, drives the
            // next try, so a persistent failure cannot reproject on every tick.
            self.weather_tray_retry.mark_projected(presentation);
        }
        self.publish_weather_feed(&feed);
        self.push_weather_feed_value(feed);
    }

    /// Publishes the same encoded feed to the control host, which caches it for the desktop
    /// widget. Nonblocking submit; the host bumps its revision only when the payload changes.
    pub(super) fn publish_weather_feed(&self, feed: &flamewm_weather::weather::WeatherFeed) {
        self.submit(flamewm_control_core::ControlRequest::PublishWeatherFeed {
            payload: feed.encode(),
        });
    }

    /// Nonblocking feed push of an already-built feed (one build per changed tick).
    pub(super) fn push_weather_feed_value(&mut self, feed: flamewm_weather::weather::WeatherFeed) {
        match self.quick_control.push_weather(feed) {
            Ok(()) => {
                self.weather_feed_pending = false;
                self.weather_feed_retry_at = None;
                self.weather_feed_refusals = 0;
            }
            Err(flamewm_shell::quick_controls::SupervisorError::WouldBlock) => {
                // The first refusal and every refused retry re-arm the one-shot deadline, spaced
                // by the number of refusals so far. Sampled here rather than threaded from the
                // tick: the delay is measured from the refusal that follows this push attempt,
                // not from the tick entry.
                self.weather_feed_pending = true;
                self.weather_feed_retry_at =
                    Some(Instant::now() + feed_retry_delay(self.weather_feed_refusals));
                self.weather_feed_refusals = self.weather_feed_refusals.saturating_add(1);
            }
            Err(error) => {
                // A non-transient failure must not keep the retry armed: clear the flag
                // so the loop stops waking for a feed that cannot be sent.
                self.weather_feed_pending = false;
                self.weather_feed_retry_at = None;
                self.weather_feed_refusals = 0;
                crate::log_limit::emit(
                    "weather feed not sent",
                    format_args!("flamewm-shell: weather feed not sent (nonfatal): {error}"),
                );
            }
        }
    }

    /// Nonblocking feed push for callers that have not built the feed yet. A full pipe re-arms
    /// the pending flag for the next tick; no running popup host is not an error (its first OPEN
    /// carries the feed).
    pub(super) fn push_weather_feed(&mut self) {
        let feed = self.weather.feed();
        self.push_weather_feed_value(feed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_retry_delays_back_off_then_stop() {
        assert_eq!(tray_retry_delay(0), Some(Duration::from_millis(500)));
        assert_eq!(tray_retry_delay(1), Some(Duration::from_secs(2)));
        assert_eq!(tray_retry_delay(2), Some(Duration::from_secs(8)));
        assert_eq!(tray_retry_delay(3), None);
        assert_eq!(tray_retry_delay(u8::MAX), None);
    }

    #[test]
    fn feed_retry_backs_off_then_stays_at_the_cap() {
        assert_eq!(feed_retry_delay(0), Duration::from_millis(500));
        assert_eq!(feed_retry_delay(1), Duration::from_secs(1));
        assert_eq!(feed_retry_delay(2), Duration::from_secs(2));
        assert_eq!(feed_retry_delay(3), Duration::from_secs(2));
        assert_eq!(feed_retry_delay(u8::MAX), Duration::from_secs(2));
    }

    #[test]
    fn forget_projection_makes_the_tray_unprojected_until_marked_again() {
        let presentation = TrayPresentation {
            units: flamewm_weather::weather::TemperatureUnit::Celsius,
            shown: true,
            tint: false,
        };
        let mut retry = WeatherTrayRetry::default();
        assert!(retry.projected().is_none());
        retry.mark_projected(presentation);
        assert_eq!(retry.projected(), Some(presentation));
        retry.forget_projection();
        assert!(retry.projected().is_none());
    }

    #[test]
    fn tray_retry_arms_three_times_then_disarms_until_reset() {
        let base = Instant::now();
        let mut retry = WeatherTrayRetry::default();
        assert_eq!(retry.next_deadline(), None);
        assert_eq!(
            retry.record_failure(base),
            Some(base + Duration::from_millis(500))
        );
        assert!(!retry.is_due(base));
        assert!(retry.is_due(base + Duration::from_millis(500)));
        assert_eq!(
            retry.record_failure(base),
            Some(base + Duration::from_secs(2))
        );
        assert_eq!(
            retry.record_failure(base),
            Some(base + Duration::from_secs(8))
        );
        assert_eq!(retry.record_failure(base), None);
        assert_eq!(retry.next_deadline(), None);
        assert!(!retry.is_due(base + Duration::from_secs(3600)));
        retry.reset();
        assert_eq!(
            retry.record_failure(base),
            Some(base + Duration::from_millis(500))
        );
    }
}
