//! AI usage card: settings, fetch scheduler tick and card projection.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use flamewm_shell::usage_host::UsageCancellation;
use flamewm_usage::{commandcode_token, ProviderSnapshot, ProviderState, UsageProvider};

use super::*;

/// The open card is re-projected at this period so reset captions stay current (rides the wake).
pub(super) const USAGE_REPROJECT_INTERVAL: Duration = Duration::from_secs(60);

/// The tray widget's credentials probe period (two small local file reads, no network).
pub(super) const USAGE_PROBE_INTERVAL: Duration = Duration::from_secs(30);

/// Longest a cached widget visibility is trusted without a file change. Claude token expiry is
/// judged against the clock, not the file, so an unchanged file is still re-read at this period.
pub(super) const USAGE_PROBE_BACKSTOP: Duration = Duration::from_secs(600);

/// One credential file's `stat`: its change time and byte length. Either one changing means the
/// file was rewritten, so a cheap stat stands in for reading the contents. The time is the Unix
/// ctime, not the mtime: ctime cannot be set back, so a rewrite that preserves the mtime and
/// length (for example `rsync -t` or an editor restoring timestamps) still invalidates the cache
/// instead of serving the old visibility until the backstop. A `touch` or chmod also bumps ctime,
/// which costs one extra probe of at most two small files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileStamp {
    mtime: SystemTime,
    len: u64,
}

/// What the widget probe depends on: the enabled providers, each credential file's stat (`None`
/// only when missing) and whether `COMMAND_CODE_API_KEY` yields a token.
/// Equal keys mean the probe would read the same credentials. The env var is keyed as presence,
/// the only part the probe reads, so the key never holds the secret itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProbeKey {
    providers: Vec<UsageProvider>,
    files: Vec<(PathBuf, Option<FileStamp>)>,
    command_code_token: bool,
}

/// Last widget probe result and the key and instant it was taken at.
#[derive(Debug, Clone)]
pub(super) struct ProbeCache {
    key: ProbeKey,
    at: Instant,
    visible: bool,
}

/// Widget visibility cache. One shell loop owns it, so a process-wide slot is enough.
static PROBE_CACHE: Mutex<Option<ProbeCache>> = Mutex::new(None);

/// Cached visibility when `key` matches and the entry is younger than `USAGE_PROBE_BACKSTOP`.
#[must_use]
pub(super) fn cached_visibility(
    cache: Option<&ProbeCache>,
    key: &ProbeKey,
    now: Instant,
) -> Option<bool> {
    let cache = cache?;
    let fresh = now.saturating_duration_since(cache.at) < USAGE_PROBE_BACKSTOP;
    (cache.key == *key && fresh).then_some(cache.visible)
}

/// Credential files the widget probe reads for `providers`, with the path rules of
/// `flamewm_usage`: `$CODEX_HOME` or `<home>/.codex` for Codex, `$CLAUDE_CONFIG_DIR` or
/// `<home>/.claude` for Claude. Command Code reads an env var, not a file, so it adds none.
#[must_use]
pub(super) fn credential_files(
    home: &Path,
    config_dir: Option<&str>,
    codex_home: Option<&str>,
    providers: &[UsageProvider],
) -> Vec<PathBuf> {
    let dir = |default: PathBuf, value: Option<&str>| {
        value
            .filter(|d| !d.is_empty())
            .map_or(default, PathBuf::from)
    };
    providers
        .iter()
        .filter_map(|provider| match provider {
            UsageProvider::Codex => Some(dir(home.join(".codex"), codex_home).join("auth.json")),
            UsageProvider::Claude => {
                Some(dir(home.join(".claude"), config_dir).join(".credentials.json"))
            }
            _ => None,
        })
        .collect()
}

/// The stamp time of one stat: the Unix ctime where available, else the mtime. `None` only when
/// neither is available; `probe_key` substitutes a pre-epoch sentinel then, so a present file
/// stays distinct from a missing one (`None`) and from a genuine ctime of 0 (`UNIX_EPOCH`).
fn stamp_time(meta: &std::fs::Metadata) -> Option<SystemTime> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (secs, nsecs) = (meta.ctime(), meta.ctime_nsec());
        if secs >= 0 && (0..1_000_000_000).contains(&nsecs) {
            return Some(SystemTime::UNIX_EPOCH + Duration::new(secs as u64, nsecs as u32));
        }
    }
    meta.modified().ok()
}

/// Stats each file once; the change time and length are the only things read on a cache check,
/// never the contents. One `metadata` call per credential file (at most two).
fn probe_key(
    providers: &[UsageProvider],
    files: Vec<PathBuf>,
    command_code_token: bool,
    cancellation: &UsageCancellation,
) -> ProbeKey {
    let files = files
        .into_iter()
        .take_while(|_| !cancellation.is_cancelled())
        .map(|path| {
            let stamp = std::fs::metadata(&path).ok().map(|meta| FileStamp {
                mtime: stamp_time(&meta).unwrap_or_else(|| {
                    SystemTime::UNIX_EPOCH
                        .checked_sub(Duration::from_nanos(1))
                        .unwrap_or(SystemTime::UNIX_EPOCH)
                }),
                len: meta.len(),
            });
            (path, stamp)
        })
        .collect();
    ProbeKey {
        providers: providers.to_vec(),
        files,
        command_code_token,
    }
}

/// The probe key the widget probe would take now: the credential paths for `providers` (or the
/// fixture file), each stat taken here, and the Command Code env presence.
#[must_use]
fn current_probe_key(providers: &[UsageProvider], cancellation: &UsageCancellation) -> ProbeKey {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let codex_home = std::env::var("CODEX_HOME").ok();
    let files = std::env::var_os("FLAMEWM_USAGE_FIXTURE").map_or_else(
        || {
            credential_files(
                &home,
                config_dir.as_deref(),
                codex_home.as_deref(),
                providers,
            )
        },
        |fixture| vec![PathBuf::from(fixture)],
    );
    let command_code_token =
        commandcode_token(std::env::var("COMMAND_CODE_API_KEY").ok().as_deref()).is_some();
    probe_key(providers, files, command_code_token, cancellation)
}

/// Visibility from the probe cache, answered on the UI thread with no worker: the key takes two
/// `metadata` calls, and the answer is served only when it matches and the backstop has not
/// expired. `None` means a worker probe is needed.
#[must_use]
fn cached_widget_visible(providers: &[UsageProvider], now: Instant) -> Option<bool> {
    let key = current_probe_key(providers, &UsageCancellation::default());
    let slot = PROBE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cached_visibility(slot.as_ref(), &key, now)
}

/// Widget visibility, re-probed when the key changed, the backstop expired, or `force` is set (a
/// settings change). A hit reads no credential contents; a miss runs the same probe as before and
/// stores its result. The first call has no cache entry, so it always probes.
fn probe_widget_visible_cached(
    providers: &[UsageProvider],
    now: Instant,
    force: bool,
    cancellation: &UsageCancellation,
) -> bool {
    if cancellation.is_cancelled() {
        return false;
    }
    let key = current_probe_key(providers, cancellation);
    if !force {
        let slot = PROBE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(visible) = cached_visibility(slot.as_ref(), &key, now) {
            return visible;
        }
    }
    // The cache lock is not held across the probe's file reads.
    let visible = flamewm_shell::usage_host::probe_widget_visible(providers, cancellation);
    if !cancellation.is_cancelled() {
        let mut slot = PROBE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        *slot = Some(ProbeCache {
            key,
            at: now,
            visible,
        });
    }
    visible
}

/// The text the open card shows: per provider `(shown, percent bits, caption)`, the footer's newest
/// update stamp, and whether any snapshot exists (it picks the title). Equal keys mean a
/// reprojection would write the same document, so the minute tick can skip it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CardTextKey {
    rows: Vec<(bool, Option<u64>, String)>,
    updated: Option<i64>,
    any_snapshot: bool,
}

/// Text key of the last card projection; `None` until the first one.
static CARD_TEXT: Mutex<Option<CardTextKey>> = Mutex::new(None);

/// Builds the card text key the projection renders at `now`, using the same row rules.
#[must_use]
pub(super) fn card_text_key(snapshots: &[ProviderSnapshot], now: i64) -> CardTextKey {
    let rows = UsageProvider::ALL
        .into_iter()
        .map(|provider| {
            let state = snapshots
                .iter()
                .find(|snapshot| snapshot.provider == provider)
                .map(|snapshot| &snapshot.state);
            let shown = matches!(state, Some(s) if !matches!(s, ProviderState::NotConfigured));
            let (percent, caption) = projection::row_values(state, now);
            (shown, percent.map(f64::to_bits), caption)
        })
        .collect();
    CardTextKey {
        rows,
        updated: snapshots
            .iter()
            .filter_map(|snapshot| snapshot.updated_at)
            .max(),
        any_snapshot: !snapshots.is_empty(),
    }
}

/// True when the popup already shows exactly the text `snapshots` render at `now`.
fn card_text_unchanged(snapshots: &[ProviderSnapshot], now: i64) -> bool {
    let key = card_text_key(snapshots, now);
    let slot = CARD_TEXT.lock().unwrap_or_else(PoisonError::into_inner);
    slot.as_ref() == Some(&key)
}

/// Credentials-probe period for the current state: the short interval normally, the long backstop
/// while a focused fullscreen window (game mode) is active, since the widget is not on screen then.
#[must_use]
pub(super) const fn usage_probe_period(game_active: bool) -> Duration {
    if game_active {
        USAGE_PROBE_BACKSTOP
    } else {
        USAGE_PROBE_INTERVAL
    }
}

/// Next credentials-probe deadline. Armed only while the widget is visible: a hidden widget gets no
/// timer and re-probes at the backstop on whichever tick runs next. A settings change re-probes on
/// the next tick without any timer.
#[must_use]
pub(super) fn usage_probe_deadline(
    probed_at: Option<Instant>,
    visible: bool,
    period: Duration,
) -> Option<Instant> {
    if !visible {
        return None;
    }
    probed_at?.checked_add(period)
}

/// Taskbar usage item state seen on the previous tick; `None` until the first tick.
static LAST_USAGE_ITEM_ON: Mutex<Option<bool>> = Mutex::new(None);

/// Whether a settings revision must force a credentials re-probe. The probe reads only the enabled
/// providers (never the refresh interval), so an interval-only change must not re-probe; turning
/// the taskbar item on still forces one, as its first tick may precede the probe period.
#[must_use]
pub(super) fn usage_probe_forced(
    previous: &[UsageProvider],
    next: &[UsageProvider],
    previous_item_on: Option<bool>,
    item_on: bool,
) -> bool {
    previous != next || (previous_item_on == Some(false) && item_on)
}

/// Whether a credentials probe starts this tick. The taskbar usage setting (`item_enabled`) is the
/// gate: the probe's own result cannot be, since only a probe writes it and a fresh shell starts
/// hidden. `dropped_stale` keeps the one respawn after a discarded result; `due` or `forced` picks the moment.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)] // four separate gates read at one call site
pub(super) fn usage_probe_should_start(
    item_enabled: bool,
    dropped_stale: bool,
    due: bool,
    forced: bool,
) -> bool {
    (item_enabled || dropped_stale) && (due || forced)
}

/// True when the open card is due a reprojection: never projected, or one reproject interval since
/// the last stamp. This is the same instant `timers.rs` arms as the deadline
/// (`stamp + USAGE_REPROJECT_INTERVAL`), so a due card never has a deadline in the past.
#[must_use]
fn reproject_due(projected_at: Option<Instant>, now: Instant) -> bool {
    projected_at.is_none_or(|at| now.duration_since(at) >= USAGE_REPROJECT_INTERVAL)
}

impl ShellLoop {
    /// Invalidate work on snapshot acceptance, even if re-enabled before the next tick.
    pub(super) fn disable_usage(&mut self) {
        // Cancels the widget probe only. The in-flight fetch is cancelled by `self.usage.disable()`.
        if let Some(cancellation) = self.usage_cancellation.take() {
            cancellation.cancel();
        }
        crate::entry::settings_projection::set_usage_widget_visible(false);
        self.usage.disable();
        self.usage_settings_key = None;
        self.usage_probe_inflight = None;
        self.usage_probed_at = None;
        self.usage_projected_at = None;
        self.usage_close_pending |= self.surfaces.is_usage_open();
    }

    /// Usage tick: applies settings, polls the fetch worker, starts a due fetch, and reprojects the
    /// open card on fresh snapshots or once a minute.
    pub(super) fn tick_usage(
        &mut self,
        runtime: &mut SurfaceRuntime,
        now: Instant,
    ) -> Result<(), UiBackendError> {
        if self.usage_close_pending && self.surfaces.is_usage_open() {
            self.close_transients(runtime)?;
        }
        self.usage_close_pending = false;
        if !crate::entry::settings_projection::usage::usage_enabled(self.settings_cache.as_ref()) {
            return Ok(());
        }
        if self.game_mode.active() {
            return Ok(());
        }
        // The provider list and interval change only with a settings snapshot; rebuilding the
        // provider Vec on every pointer-motion wake is wasted work.
        let settings_key = (self.settings_revision, self.settings_cache.is_some());
        let settings_changed = self.usage_settings_key != Some(settings_key);
        // The setting, not the probe-derived visibility: a hidden widget must still turn on its probe.
        let item_enabled =
            crate::entry::settings_projection::usage_item_enabled(self.settings_cache.as_ref());
        let previous_item_on = {
            let mut slot = LAST_USAGE_ITEM_ON
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let previous = *slot;
            *slot = Some(item_enabled);
            previous
        };
        let probe_forced = if settings_changed {
            let (providers, interval) = crate::entry::settings_projection::usage::usage_settings(
                self.settings_cache.as_ref(),
            );
            let forced = self.usage_probed_at.is_none()
                || usage_probe_forced(
                    &self.usage.enabled,
                    &providers,
                    previous_item_on,
                    item_enabled,
                );
            self.usage.configure(providers, interval);
            self.usage_settings_key = Some(settings_key);
            forced
        } else {
            false
        };
        self.probe_usage_widget(runtime, now, probe_forced);
        // Clone the wake writer only when a fetch actually starts, not on every tick:
        // the usage card is usually closed and most ticks start no worker.
        let wake = &self.result_wake;
        // Credentials are read only by a fetch, and a fetch starts only while the popup is open and
        // the taskbar usage item is on. A hidden item keeps the network and credential reads off.
        let item_visible =
            crate::entry::settings_projection::taskbar_usage_item(self.settings_cache.as_ref());
        self.usage
            .set_needed(self.surfaces.is_usage_open() && item_visible);
        // The host hands each fetch its own token, cancelled when that fetch is dropped. It is never
        // the widget probe's token: a cancelled probe reports "hidden".
        let changed = self.usage.tick(now, |providers, cancellation| {
            flamewm_shell::usage_host::spawn_usage_fetch(providers, wake.waker(), cancellation)
        });
        if !self.surfaces.is_usage_open() {
            self.usage_projected_at = None;
            return Ok(());
        }
        // The minute cadence exists for reset captions. A minute with unchanged rendered text only
        // advances the cadence; the card is written on a fetch change, on the first projection
        // after opening, or when the minute changed what is shown.
        let first = self.usage_projected_at.is_none();
        let minute_due = reproject_due(self.usage_projected_at, now);
        let text_changed = minute_due
            && !card_text_unchanged(&self.usage.snapshots, chrono::Utc::now().timestamp());
        if changed || first || text_changed {
            if let Err(error) = self.project_usage_card(runtime, true) {
                // project_usage_card returns before its own stamp on error. Stamp the attempt here:
                // timers.rs arms `usage_projected_at + USAGE_REPROJECT_INTERVAL`, so a stale stamp
                // would leave a past deadline that spins the loop. The stamp also means the retry waits
                // for the next minute (or a fetch change), which caps this log line at about one per minute.
                // Fresh sample on purpose: the retry interval is measured from the failed
                // projection, not from the tick entry that started it.
                self.usage_projected_at = Some(Instant::now());
                flamewm_api::diag_eprintln!(
                    "flamewm-shell: usage card projection failed (nonfatal): {error:?}"
                );
            }
        } else if minute_due {
            self.usage_projected_at = Some(now);
        }
        Ok(())
    }

    /// Wake for the next credentials probe, or `None` while the usage widget is hidden (no timer,
    /// no wakeup). Visibility is the probe's last result, read from the taskbar settings.
    pub(super) fn usage_probe_wake(&self) -> Option<Instant> {
        // The probe is started from tick_usage, which game mode skips, and an in-flight probe wakes
        // the loop through its result fd. Neither needs a deadline; a past one would busy-spin.
        if self.game_mode.active() || self.usage_probe_inflight.is_some() {
            return None;
        }
        let visible = self.usage_probed_at.is_some()
            && crate::entry::settings_projection::taskbar_usage_item(self.settings_cache.as_ref());
        let period = usage_probe_period(self.game_mode.active());
        usage_probe_deadline(self.usage_probed_at, visible, period)
    }

    /// Credentials probe for the tray widget: local file reads only, run when forced (a provider
    /// or taskbar-item change; an interval-only change is not) and otherwise every
    /// `usage_probe_period` (the backstop while hidden). A period that comes due is answered
    /// inline from the probe cache when the credential stats still match, with no worker; only a
    /// miss, a forced probe, or an expired backstop starts a worker. A changed result reprojects
    /// the panel tray at once. While the taskbar usage item is off there is no probe at all;
    /// turning it on forces one, so the first tick after it probes at once and the deadline
    /// re-arms from that probe.
    fn probe_usage_widget(&mut self, runtime: &mut SurfaceRuntime, now: Instant, forced: bool) {
        // Apply a finished probe first. The worker sends its result before the wake, so it is queued.
        let mut dropped_stale = false;
        if let Some(rx) = self.usage_probe_inflight.as_ref() {
            match rx.try_recv() {
                Ok(visible) => {
                    self.usage_probe_inflight = None;
                    // Measure the period from completion, not spawn: a probe that took most
                    // of the period would otherwise retrigger at once and run back-to-back.
                    // A forced change during the probe cleared the stamp to request an
                    // immediate re-probe, so only restamp while it is still set.
                    // A forced change during the probe (cleared stamp, or `forced` on this
                    // tick, whether the settings key was consumed before or after the
                    // result queued) makes this result stale: it was probed with the old
                    // providers. Drop it instead of flashing the old visibility; the
                    // respawn below (due via the cleared stamp, or forced) reprobes with
                    // the new settings. An interval-only change is not forced and the
                    // providers are unchanged, so its result still applies.
                    let stale = forced || self.usage_probed_at.is_none();
                    if self.usage_probed_at.is_some() {
                        self.usage_probed_at = Some(now);
                    }
                    if stale {
                        dropped_stale = true;
                    } else {
                        self.apply_usage_widget_visible(runtime, visible);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    // Worker panic or thread-spawn failure: `spawn_worker` owns a wake guard
                    // dropped on both paths, so this tick was woken and the sender is gone.
                    // Clearing inflight is enough: the spawn-time `usage_probed_at` stamp
                    // arms the next deadline in `usage_probe_wake`, so the retry waits one
                    // probe period instead of spinning or freezing on the last visibility.
                    // Restamp a long-running failure too, for the same completion-to-next
                    // spacing as a successful probe; skipped when a forced change cleared
                    // the stamp and wants an immediate retry. That retry is a dropped
                    // result like a stale one: bypass the applied-result gate once below
                    // (via `forced` now or the cleared stamp), never on later ticks.
                    dropped_stale = forced || self.usage_probed_at.is_none();
                    self.usage_probe_inflight = None;
                    if self.usage_probed_at.is_some() {
                        self.usage_probed_at = Some(now);
                    }
                }
            }
        }
        // One probe at a time. `usage_probed_at` is set when a probe spawns. A forced change that
        // lands while a probe runs clears it, so the first call after that result probes again with
        // the new settings.
        if self.usage_probe_inflight.is_some() {
            if forced {
                self.usage_probed_at = None;
            }
            return;
        }
        // Setting off: no credential read. Setting on starts a probe even while the widget is hidden,
        // because the probe is what makes it visible. A dropped stale result (or a forced probe lost
        // to a disconnect) also respawns once with the new settings; an empty provider list simply
        // applies visibility off.
        let item_enabled =
            crate::entry::settings_projection::usage_item_enabled(self.settings_cache.as_ref());
        // A hidden widget (no login found) re-probes at the cache backstop, not the probe interval,
        // so a login that appears while hidden is noticed within one backstop.
        let shown =
            crate::entry::settings_projection::taskbar_usage_item(self.settings_cache.as_ref());
        let period = if shown {
            usage_probe_period(self.game_mode.active())
        } else {
            USAGE_PROBE_BACKSTOP
        };
        let due = self
            .usage_probed_at
            .is_none_or(|at| now.duration_since(at) >= period);
        if !usage_probe_should_start(item_enabled, dropped_stale, due, forced) {
            return;
        }
        self.usage_probed_at = Some(now);
        // An unforced probe whose credential stats match the cache is answered here, with no worker.
        // A forced probe always re-reads the credentials on the worker.
        if !forced {
            if let Some(visible) = cached_widget_visible(&self.usage.enabled, now) {
                self.apply_usage_widget_visible(runtime, visible);
                return;
            }
        }
        let providers = self.usage.enabled.clone();
        // A cache miss reads the credentials on a worker; the UI thread only applies the answer.
        let waker = self.result_wake.waker();
        let cancellation = self
            .usage_cancellation
            .get_or_insert_with(UsageCancellation::default)
            .clone();
        self.usage_probe_inflight = Some(flamewm_shell::weather_host::spawn_worker(
            "flamewm-usage-probe",
            waker,
            move || probe_widget_visible_cached(&providers, now, forced, &cancellation),
        ));
    }

    /// Stores the widget visibility and reprojects the panel tray when it changed.
    fn apply_usage_widget_visible(&mut self, runtime: &mut SurfaceRuntime, visible: bool) {
        if !crate::entry::settings_projection::set_usage_widget_visible(visible) {
            return;
        }
        if visible {
            // The widget came back: drop any failure backoff so the next fetch is not held by a cap.
            self.usage.reset_backoff();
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
        live: bool,
    ) -> Result<(), UiBackendError> {
        let now = chrono::Utc::now().timestamp();
        let snapshots = &self.usage.snapshots;
        let key = card_text_key(snapshots, now);
        runtime.with_document(self.surfaces.usage, |document| {
            projection::project_usage(document, snapshots, now)
        })?;
        if live {
            self.surfaces.resize_usage(runtime)?;
            runtime.redraw(self.surfaces.usage)?;
        }
        *CARD_TEXT.lock().unwrap_or_else(PoisonError::into_inner) = Some(key);
        // Fresh sample on purpose: the next reproject interval is measured from when the
        // projection completed, not from the tick entry.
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
        assert_eq!(
            usage_probe_deadline(Some(probed), false, USAGE_PROBE_INTERVAL),
            None
        );
        assert_eq!(
            usage_probe_deadline(None, false, USAGE_PROBE_INTERVAL),
            None
        );
    }

    #[test]
    fn visible_usage_widget_probes_one_interval_after_the_last_probe() {
        let probed = Instant::now();
        let wake = usage_probe_deadline(Some(probed), true, usage_probe_period(false))
            .expect("probe deadline");
        assert_eq!(wake.duration_since(probed), USAGE_PROBE_INTERVAL);
    }

    #[test]
    fn game_mode_stretches_the_probe_period_to_the_backstop() {
        assert_eq!(usage_probe_period(false), USAGE_PROBE_INTERVAL);
        assert_eq!(usage_probe_period(true), USAGE_PROBE_BACKSTOP);
        let probed = Instant::now();
        let wake = usage_probe_deadline(Some(probed), true, usage_probe_period(true))
            .expect("probe deadline");
        assert_eq!(wake.duration_since(probed), USAGE_PROBE_BACKSTOP);
    }

    #[test]
    fn visible_usage_widget_without_a_probe_yet_arms_nothing() {
        assert_eq!(usage_probe_deadline(None, true, USAGE_PROBE_INTERVAL), None);
    }

    #[test]
    fn cold_start_with_the_setting_on_spawns_the_first_probe() {
        // Fresh shell: no probe has run, so the widget is hidden. Monitoring and the item must both be on.
        let snapshot = {
            let mut snapshot = flamewm_api::settings::SettingsSnapshot::new(1);
            snapshot.values.insert(
                "taskbarShowUsage".to_owned(),
                flamewm_api::settings::SettingValue::Boolean(true),
            );
            snapshot.values.insert(
                "usage.enabled".to_owned(),
                flamewm_api::settings::SettingValue::Boolean(true),
            );
            snapshot
        };
        let item_enabled = crate::entry::settings_projection::usage_item_enabled(Some(&snapshot));
        assert!(item_enabled);
        assert!(usage_probe_should_start(item_enabled, false, true, false));
        assert!(usage_probe_should_start(item_enabled, false, false, true));
    }

    #[test]
    fn master_off_overrides_the_taskbar_setting_and_cancelled_probe_skips_stats() {
        use flamewm_api::settings::{SettingValue, SettingsSnapshot};

        let mut snapshot = SettingsSnapshot::new(1);
        snapshot
            .values
            .insert("taskbarShowUsage".to_owned(), SettingValue::Boolean(true));
        snapshot
            .values
            .insert("usage.enabled".to_owned(), SettingValue::Boolean(false));
        let projection = crate::entry::settings_projection::usage_item_enabled;
        assert!(!crate::entry::settings_projection::usage::usage_enabled(
            None
        ));
        assert!(!projection(Some(&snapshot)));
        snapshot
            .values
            .insert("usage.enabled".to_owned(), SettingValue::Boolean(true));
        assert!(projection(Some(&snapshot)));

        let cancellation = UsageCancellation::default();
        cancellation.cancel();
        let key = probe_key(
            &[UsageProvider::Codex],
            vec![PathBuf::from("auth.json")],
            false,
            &cancellation,
        );
        assert_eq!(key.files.len(), 0);
    }

    #[test]
    fn probe_gate_stays_closed_when_the_setting_is_off_or_nothing_is_due() {
        assert!(!usage_probe_should_start(false, false, true, true));
        assert!(!usage_probe_should_start(true, false, false, false));
        assert!(!usage_probe_should_start(false, false, false, false));
        // One respawn after a discarded result still runs while the setting is off.
        assert!(usage_probe_should_start(false, true, true, false));
    }

    fn key(providers: &[UsageProvider], mtime: Option<SystemTime>) -> ProbeKey {
        ProbeKey {
            providers: providers.to_vec(),
            files: vec![(
                PathBuf::from("/h/.claude/.credentials.json"),
                mtime.map(|mtime| FileStamp { mtime, len: 0 }),
            )],
            command_code_token: false,
        }
    }

    #[test]
    fn same_mtime_with_a_new_length_forces_a_reprobe() {
        let providers = [UsageProvider::Claude];
        let now = Instant::now();
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let cache = ProbeCache {
            key: key(&providers, Some(mtime)),
            at: now,
            visible: true,
        };
        let mut resized = key(&providers, Some(mtime));
        resized.files[0].1 = Some(FileStamp { mtime, len: 9 });
        assert_eq!(cached_visibility(Some(&cache), &resized, now), None);
    }

    fn ready_claude(used_percent: f64, updated_at: i64) -> ProviderSnapshot {
        ProviderSnapshot {
            provider: UsageProvider::Claude,
            state: ProviderState::Ready(vec![flamewm_usage::UsageWindow {
                used_percent,
                window_seconds: Some(5 * 3600),
                resets_at: Some(10_000),
            }]),
            updated_at: Some(updated_at),
        }
    }

    #[test]
    fn card_text_key_changes_only_when_the_rendered_text_does() {
        let base = vec![ready_claude(40.0, 100)];
        assert_eq!(card_text_key(&base, 1_000), card_text_key(&base, 1_000));
        // A countdown step changes the reset caption; a percent or a new fetch does too.
        assert_ne!(card_text_key(&base, 1_000), card_text_key(&base, 9_000));
        assert_ne!(
            card_text_key(&base, 1_000),
            card_text_key(&[ready_claude(41.0, 100)], 1_000)
        );
        assert_ne!(
            card_text_key(&base, 1_000),
            card_text_key(&[ready_claude(40.0, 200)], 1_000)
        );
        assert_ne!(card_text_key(&base, 1_000), card_text_key(&[], 1_000));
    }

    #[test]
    fn card_text_key_ignores_now_when_no_caption_depends_on_it() {
        let failed = vec![ProviderSnapshot {
            provider: UsageProvider::Claude,
            state: ProviderState::Failed("HTTP 500"),
            updated_at: Some(100),
        }];
        assert_eq!(
            card_text_key(&failed, 1_000),
            card_text_key(&failed, 99_000)
        );
    }

    #[test]
    fn command_code_env_change_forces_a_reprobe() {
        let providers = [UsageProvider::CommandCode];
        let now = Instant::now();
        let without = ProbeKey {
            providers: providers.to_vec(),
            files: Vec::new(),
            command_code_token: false,
        };
        let cache = ProbeCache {
            key: without.clone(),
            at: now,
            visible: false,
        };
        let later = now + USAGE_PROBE_INTERVAL;
        assert_eq!(
            cached_visibility(Some(&cache), &without, later),
            Some(false)
        );
        let with = ProbeKey {
            command_code_token: true,
            ..without
        };
        assert_eq!(cached_visibility(Some(&cache), &with, later), None);
    }

    #[test]
    fn unchanged_credentials_reuse_the_cached_visibility() {
        let providers = [UsageProvider::Claude];
        let now = Instant::now();
        let cache = ProbeCache {
            key: key(&providers, None),
            at: now,
            visible: true,
        };
        let later = now + USAGE_PROBE_INTERVAL;
        assert_eq!(
            cached_visibility(Some(&cache), &key(&providers, None), later),
            Some(true)
        );
    }

    #[test]
    fn changed_mtime_or_settings_forces_a_reprobe() {
        let providers = [UsageProvider::Claude];
        let now = Instant::now();
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let cache = ProbeCache {
            key: key(&providers, Some(mtime)),
            at: now,
            visible: true,
        };
        let later = now + USAGE_PROBE_INTERVAL;
        let touched = key(&providers, Some(mtime + Duration::from_secs(1)));
        assert_eq!(cached_visibility(Some(&cache), &touched, later), None);
        let other_settings = key(&[UsageProvider::Codex], Some(mtime));
        assert_eq!(
            cached_visibility(Some(&cache), &other_settings, later),
            None
        );
        assert_eq!(cached_visibility(None, &touched, later), None);
    }

    #[test]
    fn expired_backstop_reprobes_even_when_unchanged() {
        let providers = [UsageProvider::Claude];
        let now = Instant::now();
        let cache = ProbeCache {
            key: key(&providers, None),
            at: now,
            visible: false,
        };
        let expired = now + USAGE_PROBE_BACKSTOP;
        assert_eq!(
            cached_visibility(Some(&cache), &key(&providers, None), expired),
            None
        );
    }

    #[test]
    fn credential_paths_follow_the_flamewm_usage_rules() {
        let home = Path::new("/h");
        let all = [
            UsageProvider::Codex,
            UsageProvider::Claude,
            UsageProvider::CommandCode,
        ];
        assert_eq!(
            credential_files(home, None, None, &all),
            vec![
                PathBuf::from("/h/.codex/auth.json"),
                PathBuf::from("/h/.claude/.credentials.json"),
            ]
        );
        assert_eq!(
            credential_files(
                home,
                Some("/cfg"),
                Some("/codex"),
                &[UsageProvider::Claude, UsageProvider::Codex],
            ),
            vec![
                PathBuf::from("/cfg/.credentials.json"),
                PathBuf::from("/codex/auth.json"),
            ]
        );
        assert_eq!(
            credential_files(home, Some(""), Some(""), &[UsageProvider::Claude]),
            vec![PathBuf::from("/h/.claude/.credentials.json")]
        );
    }

    #[test]
    fn failed_projection_stamp_arms_a_future_retry() {
        let stamp = Instant::now();
        // Never projected: due at once.
        assert!(reproject_due(None, stamp));
        // A failed attempt stamps `now` (the error path in tick_usage): not due for a full interval,
        // and the timers.rs deadline `stamp + USAGE_REPROJECT_INTERVAL` is strictly after `now`.
        assert!(!reproject_due(Some(stamp), stamp + Duration::from_secs(1)));
        assert!(stamp + USAGE_REPROJECT_INTERVAL > stamp + Duration::from_secs(1));
        // At the deadline the retry is due, so the loop wakes once per interval, not per tick.
        assert!(reproject_due(Some(stamp), stamp + USAGE_REPROJECT_INTERVAL));
    }
}
