//! AI usage card: settings, fetch scheduler tick and card projection.

use std::time::{Duration, Instant};

use super::*;

/// The open card is re-projected at this period so reset captions stay current (rides the wake).
pub(super) const USAGE_REPROJECT_INTERVAL: Duration = Duration::from_secs(60);

/// The tray widget's credentials probe period (two small local file reads, no network).
pub(super) const USAGE_PROBE_INTERVAL: Duration = Duration::from_secs(30);

/// Next credentials-probe deadline. Armed only while the widget is visible: a hidden widget has
/// nothing to refresh, and a settings change re-probes on the next tick without any timer.
#[must_use]
pub(super) fn usage_probe_deadline(probed_at: Option<Instant>, visible: bool) -> Option<Instant> {
    if !visible {
        return None;
    }
    probed_at?.checked_add(USAGE_PROBE_INTERVAL)
}

impl ShellLoop {
    /// Usage tick: applies settings, polls the fetch worker, starts a due fetch, and reprojects the
    /// open card on fresh snapshots or once a minute.
    pub(super) fn tick_usage(&mut self, runtime: &mut SurfaceRuntime) {
        // The provider list and interval change only with a settings snapshot; rebuilding the
        // provider Vec on every pointer-motion wake is wasted work.
        let settings_key = (self.settings_revision, self.settings_cache.is_some());
        let settings_changed = self.usage_settings_key != Some(settings_key);
        if settings_changed {
            let (providers, interval) = crate::entry::settings_projection::usage::usage_settings(
                self.settings_cache.as_ref(),
            );
            self.usage.configure(providers, interval);
            self.usage_settings_key = Some(settings_key);
        }
        let now = Instant::now();
        self.probe_usage_widget(runtime, now, settings_changed);
        // Clone the wake writer only when a fetch actually starts, not on every tick:
        // the usage card is usually closed and most ticks start no worker.
        let wake = &self.result_wake;
        // Credentials are read only by a fetch, and a fetch starts only while the popup is open.
        self.usage.set_needed(self.surfaces.is_usage_open());
        let changed = self.usage.tick(now, |providers| {
            flamewm_shell::usage_host::spawn_usage_fetch(providers, wake.waker())
        });
        if !self.surfaces.is_usage_open() {
            self.usage_projected_at = None;
            self.usage_focus = None;
            return;
        }
        let minute_due = self
            .usage_projected_at
            .is_none_or(|at| now.duration_since(at) >= USAGE_REPROJECT_INTERVAL);
        if changed || minute_due {
            if let Err(error) = self.project_usage_card(runtime) {
                eprintln!("flamewm-shell: usage card projection failed (nonfatal): {error:?}");
            }
        }
    }

    /// Wake for the next credentials probe, or `None` while the usage widget is hidden (no timer,
    /// no wakeup). Visibility is the probe's last result, read from the taskbar settings.
    pub(super) fn usage_probe_wake(&self) -> Option<Instant> {
        let visible = self.usage_probed_at.is_some()
            && crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref()).usage;
        usage_probe_deadline(self.usage_probed_at, visible)
    }

    /// Credentials probe for the tray widget: local file reads only, run on a settings change and
    /// every `USAGE_PROBE_INTERVAL`. A changed result reprojects the panel tray at once.
    fn probe_usage_widget(
        &mut self,
        runtime: &mut SurfaceRuntime,
        now: Instant,
        settings_changed: bool,
    ) {
        let due = self
            .usage_probed_at
            .is_none_or(|at| now.duration_since(at) >= USAGE_PROBE_INTERVAL);
        if !(due || settings_changed) {
            return;
        }
        self.usage_probed_at = Some(now);
        let (providers, _) =
            crate::entry::settings_projection::usage::usage_settings(self.settings_cache.as_ref());
        let visible = flamewm_shell::usage_host::probe_widget_visible(&providers);
        if !crate::entry::settings_projection::set_usage_widget_visible(visible) {
            return;
        }
        let snapshot = self.shell.snapshot_rc();
        let tray = flamewm_shell::runtime::ChangedDomains {
            system: true,
            ..Default::default()
        };
        let _ = self.project_panels_partial(runtime, &snapshot, tray, "usage-widget");
    }

    /// Projects the current snapshots into the usage popup and redraws it.
    pub(crate) fn project_usage_card(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        let now = chrono::Utc::now().timestamp();
        let snapshots = &self.usage.snapshots;
        let focused = self.usage_focus.is_some();
        runtime.with_document(self.surfaces.usage, |document| {
            projection::project_usage(document, snapshots, now)?;
            projection::project_usage_focus(document, focused)
        })?;
        runtime.redraw(self.surfaces.usage)?;
        self.usage_projected_at = Some(Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_usage_widget_arms_no_probe_deadline() {
        let probed = Instant::now();
        assert_eq!(usage_probe_deadline(Some(probed), false), None);
        assert_eq!(usage_probe_deadline(None, false), None);
    }

    #[test]
    fn visible_usage_widget_probes_one_interval_after_the_last_probe() {
        let probed = Instant::now();
        let wake = usage_probe_deadline(Some(probed), true).expect("probe deadline");
        assert_eq!(wake.duration_since(probed), USAGE_PROBE_INTERVAL);
    }

    #[test]
    fn visible_usage_widget_without_a_probe_yet_arms_nothing() {
        assert_eq!(usage_probe_deadline(None, true), None);
    }
}
