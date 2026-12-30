//! Settings snapshot application, auto time zone and location fixes.

use super::popups::quick_kind_shown;
use super::*;

/// True when `incoming` has settings the cache has not applied yet. A derived-only snapshot keeps
/// its revision while changing a value, so equality, not revision order, decides whether to apply.
///
/// The revision test runs first and is O(1). Reordering is exact: both operands are pure reads of
/// `current` and `incoming`, so `A && B` and `B && A` return the same bool. A stale revision
/// (`incoming.revision < cached.revision`) short-circuits before the deep `!=`, which returns
/// `false` either way. A missing cache gives `true` for the revision test and, since `None !=
/// Some(_)`, the deep test is also `true`, so the result is unchanged.
fn snapshot_needs_apply(current: Option<&SettingsSnapshot>, incoming: &SettingsSnapshot) -> bool {
    current.is_none_or(|cached| incoming.revision >= cached.revision) && current != Some(incoming)
}

/// True when `incoming` is byte-for-byte the snapshot already applied. A rejected settings
/// write is answered by re-delivering the unchanged snapshot, so the first such duplicate
/// is not a no-op: a slider may still show its optimistic (unaccepted) value, and only a
/// reprojection from the authoritative cache overwrites it. Later identical rebroadcasts
/// are no-ops until a differing snapshot is applied. A stale, different snapshot is not
/// a duplicate.
fn snapshot_is_duplicate(current: Option<&SettingsSnapshot>, incoming: &SettingsSnapshot) -> bool {
    current == Some(incoming)
}

/// Only a real revision bump advances the key other subsystems use to gate their caches.
fn next_revision(current: u64, incoming: u64) -> u64 {
    current.max(incoming)
}

/// Keys a writer may change while keeping the revision. Only the derived
/// wallpaper mean colour qualifies today; every other same-revision change is a
/// real settings change that revision-keyed caches (dock, clock, auto-location,
/// usage) must not mistake for a no-op.
const DERIVED_ONLY_KEYS: &[&str] = &["wallpaperMeanRgb"];

/// Settings that the surface projection never reads: each one is applied by its own handler in
/// [`ShellLoop::apply_settings_snapshot`] (cursor owners, render backend, weather feed, automatic
/// location/time zone). A snapshot that changes only these needs no surface reprojection. Every
/// other key defaults to relevant, so a newly added setting never silently skips its projection.
const PROJECTION_IRRELEVANT_KEYS: &[&str] = &[
    "autoLocationEnabled",
    "autoTimeZone",
    "autoTimeZoneEnabled",
    "cursorTheme",
    "renderAcceleration",
    "renderBackend",
    "weatherEnabled",
    "weatherLocation",
    "weatherRefreshMinutes",
    "weatherUnits",
];

/// True when at least one changed key can reach a projected surface document. Compares the
/// cached snapshot with `incoming` in both directions so a removed key counts too. A missing
/// cache is always a full projection.
fn projection_relevant_change(
    cached: Option<&SettingsSnapshot>,
    incoming: &SettingsSnapshot,
) -> bool {
    let Some(cached) = cached else {
        return true;
    };
    let relevant = |key: &str| !PROJECTION_IRRELEVANT_KEYS.contains(&key);
    cached
        .values
        .iter()
        .any(|(key, value)| relevant(key.as_str()) && incoming.values.get(key) != Some(value))
        || incoming
            .values
            .iter()
            .any(|(key, value)| relevant(key.as_str()) && cached.values.get(key) != Some(value))
}

/// True when both snapshots share a revision but differ outside
/// [`DERIVED_ONLY_KEYS`]. Such a snapshot keeps `settings_revision`, so the
/// revision-keyed caches must be invalidated explicitly or they wedge (the
/// dock stays idle on its old key and never restamps).
fn has_non_derived_same_revision_change(
    cached: &SettingsSnapshot,
    incoming: &SettingsSnapshot,
) -> bool {
    if incoming.revision != cached.revision {
        return false;
    }
    incoming.values.iter().any(|(key, value)| {
        !DERIVED_ONLY_KEYS.contains(&key.as_str()) && cached.values.get(key) != Some(value)
    }) || cached.values.iter().any(|(key, _)| {
        !DERIVED_ONLY_KEYS.contains(&key.as_str()) && !incoming.values.contains_key(key)
    })
}

impl ShellLoop {
    /// The Performance "Fullscreen game mode" switch. Defaults on, as `ProductSettings` does, so
    /// the shell keeps its fullscreen suppression until a snapshot says otherwise.
    pub(crate) fn fullscreen_gamemode_enabled(&self) -> bool {
        self.settings_cache.as_ref().is_none_or(|snapshot| {
            flamewm_api::settings::setting_bool(snapshot, "fullscreenGameModeEnabled", true)
        })
    }

    /// Automatic Do Not Disturb: a fullscreen focused window or an application `Inhibit` silences
    /// normal popups (critical ones still show). Defaults on.
    pub(crate) fn notification_auto_dnd_enabled(&self) -> bool {
        self.settings_cache.as_ref().is_none_or(|snapshot| {
            flamewm_api::settings::setting_bool(snapshot, "notificationAutoDnd", true)
        })
    }

    /// Whether `app_id` is exempt from game mode by the `gameModeExclusions` list.
    pub(crate) fn game_mode_excludes(&self, app_id: &str) -> bool {
        self.settings_cache
            .as_ref()
            .is_some_and(|snapshot| flamewm_api::settings::game_mode_excluded(snapshot, app_id))
    }

    /// Applies a settings snapshot. Borrowed so a repeated or older snapshot costs no deep clone
    /// before the equality guard rejects it.
    pub(crate) fn apply_settings_snapshot(&mut self, snapshot: &SettingsSnapshot) {
        if !snapshot_needs_apply(self.settings_cache.as_ref(), snapshot) {
            // Exact duplicate (a rejected write's re-delivered snapshot, or an ack echo):
            // values did not change, but optimistic display state may have. Reproject
            // fully from the cache so the accepted value wins; stale revisions just return.
            // Only the first duplicate since the last applied (differing) snapshot
            // reprojects: frequent verbatim rebroadcasts must not each trigger a full
            // reprojection. A rejected-write ack echo still gets its single reproject.
            if snapshot_is_duplicate(self.settings_cache.as_ref(), snapshot)
                && !self.settings_duplicate_reprojected.get()
            {
                self.settings_duplicate_reprojected.set(true);
                self.settings_projection_pending = true;
                self.settings_full_reprojection = true;
                self.request_tick();
            }
            return;
        }
        // Derived-only snapshots keep the revision; other subsystems key their cache on it.
        // A same-revision change outside the derived whitelist is real: the revision
        // does not move, so drop the revision-keyed caches here or the dock, the clock,
        // the auto-location flag and the usage providers would keep serving the
        // pre-change settings forever (usage likewise re-probes its widget on the
        // next tick, driven by the cleared key).
        // The authoritative revision stays untouched, so write expectations hold.
        let non_derived = self
            .settings_cache
            .as_ref()
            .is_some_and(|cached| has_non_derived_same_revision_change(cached, snapshot));
        if non_derived {
            self.dock_settings_key = None;
            self.auto_location_key = None;
            self.clock_settings_key = None;
            self.usage_settings_key = None;
            super::timers::clear_clock_display_cache();
        }
        self.settings_revision = next_revision(self.settings_revision, snapshot.revision);
        flamewm_ui_x11::apply_render_acceleration(snapshot);
        self.cursor_theme.sync_snapshot(snapshot);
        let next_weather = flamewm_weather::weather::WeatherSettings::from_snapshot(snapshot);
        // A location change invalidates the supervisor's replay cache: a host spawned or
        // restarted later must not replay the previous city's feed. Drop it before the
        // authoritative settings move, so the next tick's push repopulates it from the
        // new location. Units or enabled-only changes keep the still-valid cache.
        if self.weather.settings.location != next_weather.location {
            self.quick_control.clear_weather();
        }
        self.weather.apply_settings(next_weather);
        self.weather
            .set_refresh_minutes(match snapshot.values.get("weatherRefreshMinutes") {
                Some(flamewm_api::settings::SettingValue::Integer(minutes)) => Some(*minutes),
                _ => None,
            });
        self.weather_feed_pending = true;
        // A fresh settings push is attempted on the next tick, not after a stale retry deadline.
        self.weather_feed_retry_at = None;
        let theme = crate::entry::settings_projection::icon_theme_name(Some(snapshot));
        let theme_changed = self
            .icon_loader
            .as_mut()
            .is_some_and(|loader| loader.set_theme(&theme));
        if theme_changed {
            // A theme switch keeps tray records: the named path re-resolves by name
            // and its key/generation already moved.
            self.reprime_icons_after_source_change(false);
        }
        if let Some(SettingValue::Boolean(raise)) = snapshot.values.get(AudioSettings::SETTINGS_KEY)
        {
            self.audio_settings.raise_maximum = *raise;
        }
        self.start_model.show_all_by_default =
            crate::settings_projection::start_show_all_by_default(Some(snapshot));
        self.start_show_all_programs_button =
            crate::settings_projection::start_show_all_programs_button(Some(snapshot));
        self.start_in_all_programs =
            crate::settings_projection::start_in_all_programs(Some(snapshot));
        self.start_show_search_box =
            crate::settings_projection::start_show_search_box(Some(snapshot));
        self.start_confirm_session_actions =
            crate::settings_projection::start_confirm_session_actions(Some(snapshot));
        // A hidden taskbar item closes its open quick-control popup.
        let items = crate::entry::settings_projection::taskbar_items(Some(snapshot));
        if self
            .quick_kind_open
            .is_some_and(|kind| !quick_kind_shown(kind, items))
        {
            self.close_quick_control_nonfatal();
        }
        let desired_zone = flamewm_shell::weather_auto::desired_time_zone(snapshot);
        self.start_model
            .set_favorites(crate::entry::settings_projection::start_favorites(Some(
                snapshot,
            )));
        self.leave_empty_favorites_category();
        // Only a change that can reach a projected document needs the full surface
        // reprojection; a cursor/render/weather/auto-zone change is applied by its own
        // handler above. A pending full reprojection is kept: a later irrelevant-only
        // snapshot must not cancel an earlier relevant one that has not run yet.
        let full_reprojection = projection_relevant_change(self.settings_cache.as_ref(), snapshot);
        if !crate::entry::settings_projection::usage::usage_enabled(Some(snapshot)) {
            self.disable_usage();
        }
        self.settings_cache = Some(snapshot.clone());
        // A differing snapshot re-arms the one-shot duplicate reprojection.
        self.settings_duplicate_reprojected.set(false);
        self.settings_projection_pending = true;
        self.settings_full_reprojection |= full_reprojection;
        self.set_auto_time_zone(desired_zone);
        // This runs on the settings signal, not an X event: wake the loop so the tick
        // projects the change now instead of at the next pointer or clock event.
        self.request_tick();
    }

    /// Makes `desired` the process zone when it differs from what this shell applied. `None`
    /// restores the system zone. A failed zone file leaves the current zone unchanged.
    pub(super) fn set_auto_time_zone(&mut self, desired: Option<String>) {
        if desired == self.auto_time_zone_applied {
            return;
        }
        if let Some(zone) = desired {
            if !flamewm_shell::weather_auto::apply_time_zone(&zone) {
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: time zone not applied (zone file missing or invalid)"
                );
                return;
            }
            self.auto_time_zone_applied = Some(zone);
        } else {
            flamewm_shell::weather_auto::restore_system_time_zone();
            self.auto_time_zone_applied = None;
        }
        self.time_zone_changed = true;
        // Arm-time sample is intentional: this runs on a settings signal (or from
        // `apply_auto_fix`), not on the tick thread that owns the tick-entry sample, and
        // `zone_settle_at` is compared against a later tick instant. A stale sample would
        // shorten the settle window, so keep reading the clock here.
        self.zone_settle_at = Some(std::time::Instant::now() + ZONE_SETTLE);
    }

    /// Automatic location tick: one lookup on the cadence, then the fix is written as the
    /// weather location and cached zone. Failures keep the last values and are not fatal.
    pub(super) fn tick_auto_location(&mut self) {
        // The setting only moves with a settings snapshot. Cache it, and while it is off skip the
        // whole turn (no hash lookups, no clock read, no waker clone on every pointer event). The
        // change turn still runs once so a disabled host drops any in-flight lookup.
        let key = (self.settings_revision, self.settings_cache.is_some());
        if self.auto_location_key != Some(key) {
            self.auto_location_key = Some(key);
            self.auto_location_enabled = self.settings_cache.as_ref().is_some_and(|snapshot| {
                flamewm_shell::weather_auto::flag(
                    snapshot,
                    flamewm_shell::weather_auto::AUTO_LOCATION_KEY,
                )
            });
        } else if !self.auto_location_enabled {
            return;
        }
        let online = flamewm_shell::weather_host::network_may_fetch(
            self.shell.snapshot().system.network.availability,
        );
        // Only clone the wake writer when a lookup actually starts; an enabled-but-not-due
        // tick used to pay for a waker it never handed to a worker.
        let wake = &self.result_wake;
        // Fresh sample is intentional: this runs before `tick` takes its entry sample
        // (timers.rs), so no tick instant exists yet, and `AutoLookup` stamps
        // `last_started` with it. A later sample would admit a lookup that came due
        // during the preceding work on this turn, changing the cadence.
        let Some(result) = self.auto_lookup.tick(
            std::time::Instant::now(),
            self.auto_location_enabled,
            online,
            || flamewm_shell::weather_auto::spawn_ip_lookup(wake.waker()),
        ) else {
            return;
        };
        match result {
            Ok(fix) => self.apply_auto_fix(fix),
            Err(error) => flamewm_api::diag_eprintln!(
                "flamewm-shell: automatic location unavailable: {error:?}"
            ),
        }
    }

    pub(super) fn apply_auto_fix(&mut self, fix: flamewm_shell::weather_auto::IpFix) {
        use flamewm_shell::weather_auto as auto;
        // Borrow the cache: cloning the whole settings snapshot just to read two flags
        // and the current weather settings is pure waste. The borrow ends before the
        // submit/zone calls that need `&mut self`.
        let (changes, zone_to_apply) = {
            let Some(snapshot) = self.settings_cache.as_ref() else {
                return;
            };
            // Re-check: a manual city pick may have turned automatic location off meanwhile.
            if !auto::flag(snapshot, auto::AUTO_LOCATION_KEY) {
                return;
            }
            let current = flamewm_weather::weather::WeatherSettings::from_snapshot(snapshot);
            let mut changes: Vec<flamewm_api::settings::SettingsChange> =
                auto::location_change(&current, &fix).into_iter().collect();
            if let Some(zone) = fix.time_zone.as_ref() {
                if snapshot.values.get(auto::AUTO_TIME_ZONE_KEY)
                    != Some(&SettingValue::Text(zone.clone()))
                {
                    changes.push(flamewm_api::settings::SettingsChange {
                        key: auto::AUTO_TIME_ZONE_KEY.to_owned(),
                        value: Some(SettingValue::Text(zone.clone())),
                    });
                }
            }
            let zone_to_apply = fix
                .time_zone
                .filter(|_| auto::flag(snapshot, auto::AUTO_TIME_ZONE_ENABLED_KEY));
            (changes, zone_to_apply)
        };
        if !changes.is_empty() {
            // As in control.rs: a rejected write's unchanged-snapshot echo must
            // reproject even if an earlier duplicate already consumed the one-shot.
            self.settings_duplicate_reprojected.set(false);
            self.submit(ControlRequest::ApplySettings(SettingsTransaction {
                expected_revision: self.settings_revision,
                changes,
                reset_section: None,
            }));
        }
        if let Some(zone) = zone_to_apply {
            self.set_auto_time_zone(Some(zone));
        }
    }

    pub(super) fn project_settings(
        &mut self,
        runtime: &mut SurfaceRuntime,
    ) -> Result<(), UiBackendError> {
        if !self.settings_projection_pending {
            return Ok(());
        }
        // A domain refresh only needs the style pass: it reprojected the task slots itself from
        // the unchanged settings. Only a real settings snapshot changed the accent those slots
        // render with, so only then do they need a full reprojection.
        let full_reprojection = std::mem::take(&mut self.settings_full_reprojection);
        let Some(snapshot) = self.settings_cache.as_ref() else {
            self.settings_projection_pending = false;
            return Ok(());
        };
        // Borrowed, not cloned: the snapshot is last used before any `&mut self` call below.
        // Every monitor has an independent native panel document. Project the same
        // surfaceOpacity/surfaceColor settings into all of them.
        if full_reprojection {
            for panel in self.surfaces.panel_handles() {
                runtime.with_document(panel, |document| {
                    crate::entry::settings_projection::project(
                        document,
                        snapshot,
                        crate::entry::settings_projection::SurfaceKind::Panel,
                    )
                })?;
            }
            for (surface, kind) in [
                (
                    self.surfaces.launcher,
                    crate::entry::settings_projection::SurfaceKind::Launcher,
                ),
                (
                    self.surfaces.start,
                    crate::entry::settings_projection::SurfaceKind::Start,
                ),
                (
                    self.surfaces.start_flyout,
                    crate::entry::settings_projection::SurfaceKind::StartFlyout,
                ),
                (
                    self.surfaces.task_menu,
                    crate::entry::settings_projection::SurfaceKind::TaskMenu,
                ),
                (
                    self.surfaces.media,
                    crate::entry::settings_projection::SurfaceKind::Media,
                ),
                (
                    self.surfaces.usage,
                    crate::entry::settings_projection::SurfaceKind::Usage,
                ),
            ] {
                runtime.with_document(surface, |document| {
                    crate::entry::settings_projection::project(document, snapshot, kind)
                })?;
            }
            // The Dock follows the taskbar material and outline: a settings change re-projects it too.
            if let Some(dock) = self.dock_surface {
                runtime.with_document(dock, |document| {
                    crate::entry::settings_projection::project(
                        document,
                        snapshot,
                        crate::entry::settings_projection::SurfaceKind::Dock,
                    )
                })?;
            }
        }
        // The focused task underline takes its colour from the settings accent; re-project the task slots
        // now so a settings change (or a first settings arrival after the last task update) cannot leave it stale.
        // A domain refresh already projected the slots, so it skips this whole block.
        if full_reprojection {
            self.clock_text_cache.clear();
            // Pager cell rects move with the one-row setting.
            self.pager_cells_published = false;
            let shell_snapshot = self.shell.snapshot();
            // Taskbar item settings (tray, clock, pager visibility) follow the same reprojection.
            let task_changed = flamewm_shell::runtime::ChangedDomains {
                windows: true,
                workspaces: true,
                system: true,
                ..Default::default()
            };
            let loader = &mut self.icon_loader;
            let items =
                crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref());
            let icon_caches = &mut self.task_icon_caches;
            let _ = projection::for_each_panel_record(
                shell_snapshot,
                self.surfaces.panel_outputs(),
                |handle, view| {
                    runtime.with_document(handle, |document| {
                        async_projection::project_panel_for_changed(
                            document,
                            view.with_items(items)
                                .with_task_progress(&self.task_progress),
                            loader.as_mut(),
                            icon_caches.entry(handle).or_default(),
                            task_changed,
                        )
                    })
                },
            );
        }
        self.apply_start_backdrop(runtime);
        self.apply_start_slide(runtime);
        self.apply_taskbar_backdrop(runtime);
        for panel in self.surfaces.panel_handles() {
            let _ = runtime.redraw(panel);
        }
        if self.surfaces.is_start_group_open() {
            let _ = runtime.redraw(self.surfaces.start);
            if self.surfaces.is_start_flyout_shown() {
                let _ = runtime.redraw(self.surfaces.start_flyout);
            }
        }
        if self.context_menu.is_some() {
            let _ = runtime.redraw(self.surfaces.task_menu);
        }
        if self.surfaces.is_media_open() {
            let _ = runtime.redraw(self.surfaces.media);
        }
        self.settings_projection_pending = false;
        // Favorites live in the Start model, so an open Start menu reprojects them now.
        // Only a settings snapshot can change them; a domain refresh already projected Start.
        if full_reprojection && self.start_open {
            self.project_start(runtime)?;
        }
        self.apply_taskbar_frame(runtime);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_only_wallpaper_mean_rgb_with_same_revision_is_applied() {
        let mut cached = SettingsSnapshot::new(7);
        cached.values.insert(
            "wallpaperMeanRgb".to_owned(),
            SettingValue::Integer(0x00a0_b1c2),
        );
        let mut incoming = cached.clone();
        incoming.values.insert(
            "wallpaperMeanRgb".to_owned(),
            SettingValue::Integer(0x00d3_2f2f),
        );

        assert_eq!(incoming.revision, cached.revision);
        assert_ne!(incoming, cached);
        assert!(snapshot_needs_apply(Some(&cached), &incoming));
        assert_eq!(next_revision(7, incoming.revision), 7);
        assert_eq!(next_revision(7, 8), 8);
        assert!(!snapshot_needs_apply(Some(&incoming), &incoming));
    }

    #[test]
    fn strictly_older_revision_is_still_rejected() {
        let cached = SettingsSnapshot::new(7);
        let stale = SettingsSnapshot::new(6);
        assert!(!snapshot_needs_apply(Some(&cached), &stale));
    }
}
