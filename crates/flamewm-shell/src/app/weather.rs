//! Weather tick, feed publication.

use super::*;

impl ShellLoop {
    /// Weather tick: no timers and no fetch while disabled or while the tray item is hidden.
    /// Projects the tray and pushes the feed only when the scheduler changed or a settings
    /// snapshot arrived.
    pub(super) fn tick_weather(&mut self, runtime: &mut SurfaceRuntime) {
        let shown =
            crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref()).weather;
        let now = std::time::Instant::now();
        // Visibility first: a hidden tray suppresses periodic fetches, and showing a stale
        // tray refreshes once inside the same tick.
        self.weather.set_tray_visible(shown, now);
        // Offline holds periodic and retry fetches; the network-up edge fetches once. Read from
        // the borrowed snapshot, so this costs no clone.
        let online = self.shell.snapshot().system.network.availability
            != flamewm_api::system::ServiceAvailability::Unavailable;
        self.weather.set_online(online, now);
        // Clone the wake writer only when a fetch actually starts: an idle tick with no
        // due fetch previously paid an Arc clone for a waker it never used.
        let wake = &self.result_wake;
        let changed = self.weather.tick(now, |location| {
            flamewm_shell::weather_host::spawn_weather_fetch(location, wake.waker())
        });
        if !(changed || self.weather_feed_pending) {
            return;
        }
        let feed = self.weather.feed();
        let units = feed.settings.units;
        let tint = flamewm_weather::weather_tint::tint_enabled(self.settings_cache.as_ref());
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
        self.publish_weather_feed(&feed);
        self.push_weather_feed_value(feed);
        if !tray_ok {
            self.weather_feed_pending = true;
        }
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
            Ok(()) => self.weather_feed_pending = false,
            Err(flamewm_shell::quick_controls::SupervisorError::WouldBlock) => {
                self.weather_feed_pending = true;
            }
            Err(error) => crate::log_limit::emit(
                "weather feed not sent",
                format_args!("flamewm-shell: weather feed not sent (nonfatal): {error}"),
            ),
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
