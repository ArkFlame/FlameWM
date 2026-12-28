//! Shell tick scheduler: wake deadlines, OSD and switcher timers.

use flamewm_ui_x11::UiDocumentAccess;

use super::control::active_output_target;
use super::*;

thread_local! {
    /// Clock presentation keyed by `(settings_revision, settings loaded)`.
    /// See `clock_display_cached`.
    static CLOCK_DISPLAY_CACHE: std::cell::Cell<Option<((u64, bool), projection::ClockDisplay)>> =
        const { std::cell::Cell::new(None) };
    /// Minute chain state `(live id, last id issued)`. Live is 0 while the clock is hidden.
    static MINUTE_CHAIN: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
    /// Last `(monotonic instant, wall epoch ms)` tick sample. See `wall_clock_jumped`.
    static CLOCK_WALL_SAMPLE: std::cell::Cell<Option<(Instant, u64)>> =
        const { std::cell::Cell::new(None) };
    /// Last sampled local UTC offset in seconds. See `zone_offset_changed`.
    static CLOCK_ZONE_OFFSET: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    /// First arm instant of the pending zone-settle episode. See `zone_settle_first`.
    static ZONE_SETTLE_FIRST: std::cell::Cell<Option<Instant>> =
        const { std::cell::Cell::new(None) };
}

/// Longest total deferral of the zone-settle re-read: five settle windows from
/// the first arm of an episode. See the settle arm in `tick`.
const ZONE_SETTLE_CAP: std::time::Duration = std::time::Duration::from_millis(5_500);

/// Retry floor for a wake deadline that is already due when published. Re-arming a past
/// instant makes the reactor dispatch with a zero timeout; one floor keeps a stuck owner
/// bounded while still making progress soon.
const OVERDUE_RETRY: std::time::Duration = std::time::Duration::from_millis(50);

/// Drops the revision-keyed clock presentation. A same-revision non-derived settings
/// change (for example `clockFormat` or `taskbarShowSeconds`) keeps `settings_revision`,
/// so without this the cache would keep serving the pre-change display.
pub(crate) fn clear_clock_display_cache() {
    CLOCK_DISPLAY_CACHE.with(|cache| cache.set(None));
}

/// Wall/monotonic divergence that counts as a clock jump rather than drift. Reactor timers run
/// on the monotonic clock, which excludes suspend, so a resume or an NTP step leaves a pending
/// clock deadline stale by the jump size. A resume is therefore forced on purpose: the
/// monotonic deadline is stale by the suspend remainder, not by a false positive. Between
/// samples the clocks diverge only by NTP slew (at most ~500 ppm of the sample gap) plus
/// millisecond sampling skew, so 250 ms stays clear of drift for sample gaps up to minutes,
/// while a long gap that does cross it costs one harmless forced rearm. A step below the
/// threshold is missed, but then the stale text lasts at most that long past the boundary.
const CLOCK_JUMP_THRESHOLD_MS: u64 = 250;

/// Samples `(now, now_epoch_ms)` for the next tick and reports whether the wall clock moved
/// independently of the monotonic clock since the previous sample. A suspend/resume or a wall
/// clock step shows up as a large divergence; ordinary ticks show only microseconds of skew.
fn wall_clock_jumped(now: Instant, now_epoch_ms: u64) -> bool {
    CLOCK_WALL_SAMPLE.with(|sample| {
        let previous = sample.replace(Some((now, now_epoch_ms)));
        let Some((last_now, last_epoch_ms)) = previous else {
            return false;
        };
        let monotonic_ms =
            u64::try_from(now.duration_since(last_now).as_millis()).unwrap_or(u64::MAX);
        now_epoch_ms.abs_diff(last_epoch_ms).abs_diff(monotonic_ms) > CLOCK_JUMP_THRESHOLD_MS
    })
}

/// Samples the local UTC offset and reports whether it differs from the previous tick's
/// sample. A system time-zone change (`timedatectl`, an `/etc/localtime` swap, a tzdata
/// update) moves the offset without moving the wall epoch, so `wall_clock_jumped` cannot
/// see it, and `time_zone_changed` only tracks zones this shell applied itself through
/// `set_auto_time_zone`. An abbreviation-only change (same offset) is intentionally not
/// sampled: no clock or date pattern formats `%Z`, so it cannot alter any displayed
/// string, and the new zone's next offset change (for example its DST transition) is
/// caught here. The first sample never reports a change, matching `wall_clock_jumped`.
fn zone_offset_changed(now: &chrono::DateTime<Local>) -> bool {
    let offset = now.offset().local_minus_utc();
    CLOCK_ZONE_OFFSET.with(|sample| {
        let previous = sample.replace(Some(offset));
        previous.is_some_and(|last| last != offset)
    })
}

/// First arm instant of the pending settle episode, deriving it from a deadline
/// armed outside this tick (`set_auto_time_zone`) when no episode is recorded.
/// A stored arm is dropped once no deadline is pending, so a later change
/// starts a fresh episode at `now`.
fn zone_settle_first(now: Instant, pending: Option<Instant>) -> Instant {
    ZONE_SETTLE_FIRST.with(|cell| {
        let first = cell
            .get()
            .filter(|_| pending.is_some())
            .or_else(|| pending.and_then(|at| at.checked_sub(ZONE_SETTLE)))
            .unwrap_or(now);
        cell.set(Some(first));
        first
    })
}

/// Arms the taskbar minute wake when no chain is live. The chain is a one-shot reactor timer
/// that re-schedules itself from the wall clock, so it fires on each minute boundary and
/// realigns after a suspend jump, like the reactor wall-clock timer it replaces. Only the tick
/// arms it, and only while the clock is shown.
fn minute_chain_arm(
    handle: &flamewm_reactor::ReactorHandle,
    due: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let (live, last) = MINUTE_CHAIN.with(std::cell::Cell::get);
    if live != 0 {
        return;
    }
    // Zero marks "no live chain"; wrapping keeps a long-lived shell from panicking
    // after enough clock show/hide cycles.
    let id = last.wrapping_add(1).max(1);
    MINUTE_CHAIN.with(|chain| chain.set((id, id)));
    minute_chain_schedule(handle, due, id);
}

/// Stops the live chain. Its pending timer, if any, fires once and then does nothing.
fn minute_chain_disarm() {
    MINUTE_CHAIN.with(|chain| {
        let (_, last) = chain.get();
        chain.set((0, last));
    });
}

fn minute_chain_schedule(
    handle: &flamewm_reactor::ReactorHandle,
    due: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    id: u64,
) {
    use flamewm_reactor::{SystemWallClock, WallClockSource};
    let delay_ms = flamewm_reactor::wall_clock_delay_ms(SystemWallClock.now_epoch_ms(), false);
    let next_handle = handle.clone();
    let next_due = std::sync::Arc::clone(due);
    let registered = handle.register_timer(
        std::time::Duration::from_millis(delay_ms.max(1)),
        move || {
            if MINUTE_CHAIN.with(|chain| chain.get().0) != id {
                return;
            }
            next_due.store(true, std::sync::atomic::Ordering::Release);
            minute_chain_schedule(&next_handle, &next_due, id);
        },
    );
    if let Err(error) = registered {
        flamewm_api::diag_eprintln!(
            "flamewm-shell: minute clock chain registration failed (nonfatal, retries next tick): {error:?}"
        );
        // Disarm only this chain (a newer one must survive), so the next tick's
        // `minute_chain_arm` retries; the shell `clock_next_at` deadline guarantees
        // that tick even while registration keeps failing.
        MINUTE_CHAIN.with(|chain| {
            let (live, last) = chain.get();
            if live == id {
                chain.set((0, last));
            }
        });
    }
}

impl ShellLoop {
    /// Hands the application-catalog inotify descriptor to the reactor once it exists. The callback
    /// reads the queued events on the reactor turn, and the tick that follows publishes the refreshed
    /// catalog to the dock. A descriptor the reactor refuses leaves the watch inactive, so the dock
    /// falls back to its polled revalidation instead of waiting on events nobody reads.
    fn register_catalog_watch(reactor: &flamewm_reactor::ReactorHandle) {
        let Some(fd) = flamewm_applications::claim_catalog_watch_fd() else {
            return;
        };
        let registered =
            reactor.register_raw_fd_with_action(fd, calloop::Interest::READ, |_, _| {
                if flamewm_applications::drain_catalog_watch() {
                    flamewm_reactor::FdAction::Continue
                } else {
                    flamewm_reactor::FdAction::Remove
                }
            });
        if let Err(error) = registered {
            flamewm_applications::deactivate_catalog_watch();
            flamewm_api::diag_eprintln!("flamewm-shell: catalog watch not registered: {error}");
        }
    }

    /// Makes the reactor return from dispatch immediately so the next tick runs.
    pub(super) fn request_tick(&self) {
        if let Some(wake) = &self.wake {
            let now = std::time::Instant::now();
            // An already-due slot already guarantees the immediate turn; rewriting it would
            // dirty the reactor cache (and re-arm the same past instant) for no gain.
            if wake.get().is_none_or(|at| at > now) {
                wake.set(Some(now));
            }
        }
    }

    pub(crate) fn tick(
        &mut self,
        runtime: &mut SurfaceRuntime,
        clock_due: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        reactor: &flamewm_reactor::ReactorHandle,
    ) -> Result<(), UiBackendError> {
        Self::register_catalog_watch(reactor);
        self.drain_raw_press_observations(runtime);
        self.drain_shortcut_results();
        if self.quick_kind_open.is_none() {
            runtime.disarm_raw_press_observer();
        }
        // Startup panel projection runs with no loader (main.rs
        // project_panel_critical), so task-slot icons were recorded as empty
        // placeholders with no request. Re-project task slots once with the
        // loader now that it exists so the requests are actually submitted.
        // Stays armed while the snapshot has no task states (the first tick
        // often precedes any managed window), and disarms only after a run
        // with task states and a loader projected successfully.
        if self.task_icon_prime_armed {
            self.ensure_loader();
            let snapshot = self.shell.snapshot();
            let task_state_count = flamewm_shell_core::task_slot_count_on_output_and_workspace(
                &snapshot.panels,
                &snapshot.windows,
                None,
                snapshot
                    .workspaces
                    .as_ref()
                    .map(|workspaces| workspaces.active_index),
            );
            let loader_present = self.icon_loader.is_some();
            if async_projection::task_icon_prime_should_run(
                self.task_icon_prime_armed,
                task_state_count,
                loader_present,
            ) {
                let mut loader = self.icon_loader.as_mut();
                let icon_caches = &mut self.task_icon_caches;
                let changed = flamewm_shell::runtime::ChangedDomains {
                    windows: true,
                    ..Default::default()
                };
                let items =
                    crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref());
                let result = projection::for_each_panel_record(
                    snapshot,
                    self.surfaces.panel_outputs(),
                    |handle, view| {
                        runtime.with_document(handle, |document| {
                            async_projection::project_panel_for_changed(
                                document,
                                view.with_items(items)
                                    .with_task_progress(&self.task_progress),
                                loader.as_deref_mut(),
                                icon_caches.entry(handle).or_default(),
                                changed,
                            )
                        })
                    },
                );
                if let Err(error) = &result {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: task icon prime projection failed (stage=task-slots, states={task_state_count}): {error:?}"
                    );
                }
                let projection_ok = result.is_ok();
                self.task_icon_prime_armed = async_projection::task_icon_prime_still_armed(
                    self.task_icon_prime_armed,
                    task_state_count,
                    loader_present,
                    projection_ok,
                );
            }
        }
        self.drain_icons(runtime);
        self.apply_clipboard_outcomes(runtime)?;
        // J07: nonblocking helper poll; restart is bounded, failures are
        // nonfatal diagnostics, the shell loop always survives.
        flamewm_shell::quick_controls::host::poll_supervisor_nonfatal(&mut self.quick_control);
        match self.quick_control.take_open_results() {
            Ok(results) => {
                for result in results {
                    match apply_quick_open_result(&mut self.popup_session, result) {
                        QuickOpenResolution::Presented | QuickOpenResolution::Stale => {}
                        QuickOpenResolution::Failed | QuickOpenResolution::ClosedByHelper => {
                            self.quick_audio_open = false;
                            self.quick_kind_open = None;
                        }
                    }
                }
            }
            Err(error) => crate::log_limit::emit(
                "quick-control result poll failed",
                format_args!("flamewm-shell: quick-control result poll failed: {error}"),
            ),
        }
        // A host that exits takes its presented popup with it. OPEN results only cover requests
        // still unacknowledged, so release the lease of an already-visible popup here.
        if self.quick_control.take_host_exit() {
            self.release_quick_popup_after_host_exit();
        }
        // Game mode: one decision per tick, before the polling schedulers below so the entry
        // tick already pauses them. The WM's resource-status verdict wins when cached; the
        // focused-fullscreen window scan decides only while the status is unavailable. An edge
        // forces one clock re-arm and repaint (seconds off while active, back on at exit).
        let game_edge = {
            let verdict = self.game_mode.fullscreen_verdict(|| {
                let snapshot = self.shell.snapshot();
                flamewm_shell::game_mode::focused_fullscreen(
                    snapshot
                        .windows
                        .iter()
                        .filter(|window| !self.game_mode_excludes(window.app_id.as_str()))
                        .map(|window| {
                            (
                                window.focused,
                                window.state == flamewm_api::window::WindowState::Fullscreen,
                            )
                        }),
                )
            });
            // Notifications read the raw verdict for automatic Do Not Disturb; it is not gated
            // by the game-mode switch below.
            self.game_mode.note_fullscreen(verdict);
            // The Performance "Fullscreen game mode" switch gates every shell consumer, which
            // all read `GameMode::active`.
            let enabled = self.fullscreen_gamemode_enabled();
            self.game_mode.observe(verdict && enabled)
        };
        if game_edge != flamewm_shell::game_mode::GameModeEdge::Unchanged {
            self.clock_settings_key = None;
            flamewm_ui_x11::set_live_backdrop_paused(self.game_mode.active());
            if game_edge == flamewm_shell::game_mode::GameModeEdge::Exited {
                // Game mode paused live capture while windows moved, leaving every window
                // backdrop stale but its surface clean; `redraw_if_dirty` would skip them, so
                // latch one Full frame per stale backdrop before this tick's `redraw_dirty`.
                runtime.resume_stale_backdrops();
            }
            // Close an already-open tray menu here, on the edge tick itself (E354):
            // a `?` return below (or the startup tick's `?`) would otherwise skip
            // `tick_tray`'s gated close, and the edge also gates off the clock,
            // weather and usage wake candidates, so no later tick is guaranteed
            // to retry it. A failed close leaves the kind `TrayItem`, so
            // `tick_tray` (run after this tick and the sync steps in
            // `startup.rs`) retries once while game mode stays active;
            // its gated failure clears
            // `context_menu`, bounding this to the edge attempt plus one
            // retry with no per-tick spam. If this tick fails after the
            // edge (skipping `tick_tray`) and game mode exits before a
            // retry, both gates stay inactive and the menu simply remains
            // as an ordinary desktop menu: still only the one attempt.
            // Targeted close only (E370): entering game mode gives no reason
            // to dismiss Start (and its search query), the launcher, the
            // clipboard, media/usage or a non-quick popup session that happen
            // to be open alongside the tray menu, so `close_transients`'s
            // sweep is wrong here. Hiding the context-menu surface plus
            // clearing `context_menu` removes exactly the tray popup; other
            // context menus (desktop, task, ...) were never in scope.
            let stale_open = self.game_mode.active()
                && matches!(
                    self.context_menu.as_ref().map(|state| &state.kind),
                    Some(flamewm_shell::ContextMenuKind::TrayItem { .. })
                );
            if stale_open {
                match self.surfaces.close_context_menu(runtime) {
                    Ok(()) => self.context_menu = None,
                    Err(error) => {
                        flamewm_api::diag_eprintln!(
                            "flamewm-shell: tray menu close over game failed: {error:?}"
                        );
                    }
                }
            }
        }
        // Auto-location is weather polling: pause it while game mode is active so no lookup
        // worker, zone-file write or clock repaint runs behind a fullscreen game. Its deadline
        // is filtered from the shared wake below. Exit re-reads that same stored deadline; if
        // it passed during the game the first tick afterwards catches up with one lookup.
        if !self.game_mode.active() {
            self.tick_auto_location();
        }
        // One sample pair per tick, taken here at tick entry: the zone-offset check
        // below, the clock projection and `rearm_clock`'s deadline all reuse it instead
        // of each sampling again, so they cannot straddle a boundary. The local sample
        // comes first and the instant second, so the rearm deadline never lands before
        // the boundary it targets. `publish_wake` clamps against the later of this
        // sample and its own, taken at publish time.
        //
        // The pair still straddles when a boundary falls between the two samples:
        // the local side is pre-boundary while the instant is post, so `rearm_clock`
        // arms from the post-boundary instant with the pre-boundary epoch (delay
        // <= the sample gap + 1 ms, floored by `clock_boundary_delay`) while the
        // projection of this tick shows the old minute. That next deadline is
        // 1 ms..=gap+1 ms ahead, so the following tick is due, resamples both
        // clocks, and corrects the text: one extra tick, never a stuck minute.
        // Bracketing the instant with a second local read and resampling only
        // when the bracket crossed a millisecond removes that stale tick in the
        // ordinary (microsecond-gap) case. The resampled pair is itself
        // bracketed once more (bounded loop, no retry): a preemption between
        // the resample's local and instant reads would otherwise leave that
        // pair unverified and straddled the same way. Only a third preemption,
        // between the second bracket's resample reads, keeps the bounded
        // one-extra-tick behaviour above; the 1 ms delay floor still
        // guarantees the following tick resamples and corrects, so the final
        // pair can delay the text by one tick but can never stick it. Every
        // consumer below (zone check, clock projection, both rearms) reuses
        // this final pair, so they all act on the same sample.
        let mut local_now = Local::now();
        let mut now_instant = Instant::now();
        for _ in 0..2 {
            let bracket = Local::now();
            // DST audit (E347): `timestamp_millis` is the absolute epoch and is
            // offset-independent, so a spring-forward/fall-back between the two
            // reads does NOT move it by the offset delta — both reads in the
            // same epoch millisecond compare equal even though the local fields
            // and offset jumped by an hour. Comparing only millis would keep
            // the pre-transition local (stale projection, missed
            // `zone_offset_changed`) paired with a post-transition instant;
            // the epoch-derived delay stays correct, but the correction would
            // wait for the next deadline. The offset comparison makes the
            // bracket resample across the transition instead. At the loop cap
            // (preemption in both resamples) the midnight audit's bounded
            // one-stale-tick behaviour applies unchanged. E348 audit: both
            // offsets come from `Local::now()` samples (`FixedOffset` at
            // second granularity, which is the granularity `zone_offset_changed`
            // tracks), so a transition straddling the first pair resamples
            // even in the same millisecond bucket; the resampled `local_now`
            // is the pair `zone_offset_changed` consumes below, so the forced
            // clock fires with the new offset on this tick.
            if bracket.timestamp_millis() == local_now.timestamp_millis()
                && bracket.offset().local_minus_utc() == local_now.offset().local_minus_utc()
            {
                break;
            }
            local_now = bracket;
            now_instant = Instant::now();
        }
        // Midnight audit (E345): a bracket crossing 23:59:59.999 -> day2
        // 00:00:00.000 differs by a full day of milliseconds, never aliases
        // to equal, so the resample pair carries day2 consistently into the
        // zone check, projection and rearm. At the loop cap (preemption in
        // both resamples) the final local sample is still day1 while
        // `now_instant` is post-midnight: this tick projects day1 (correct
        // for its sample) and `clock_boundary_delay` floors the deadline
        // to `now_instant` + >= 1 ms, which `publish_wake` keeps as an
        // earliest candidate. That following tick resamples day2,
        // `date_tracker` (unchanged by the day1 sample) fires once, and
        // the date and time correct together — one stale tick, never a
        // stuck date. A hidden or game-mode clock stores no deadline and
        // projects nothing; becoming visible forces a projection that
        // re-reads the date the same way.
        let now_epoch_ms = u64::try_from(local_now.timestamp_millis()).unwrap_or(0);
        // Monotonic timers do not run during suspend, so a pending clock deadline is stale by
        // the suspend duration after a resume; a wall clock step does the same. Sampling both
        // clocks here turns either into one forced rearm and projection on this tick.
        let wall_jumped = {
            use flamewm_reactor::{SystemWallClock, WallClockSource};
            wall_clock_jumped(now_instant, SystemWallClock.now_epoch_ms())
        };
        // Cap expiry settles even when an external arm (`set_auto_time_zone`)
        // overwrote the capped deadline with a fresh future one between
        // ticks: checking only `zone_settle_at` would let repeated external
        // arms defer the settle past the cap forever. `ZONE_SETTLE_FIRST` is
        // only touched from this tick, which runs on the single reactor
        // thread that owns the shell state, so the thread-local is shared.
        let cap_due = self.zone_settle_at.is_some()
            && ZONE_SETTLE_FIRST.with(|first| {
                first.get().is_some_and(|first| {
                    first
                        .checked_add(ZONE_SETTLE_CAP)
                        .is_some_and(|cap| now_instant >= cap)
                })
            });
        let settled = cap_due || self.zone_settle_at.is_some_and(|at| now_instant >= at);
        if settled {
            self.zone_settle_at = None;
            ZONE_SETTLE_FIRST.with(|first| first.set(None));
        }
        // An externally changed system zone forces this tick and re-arms the settle
        // re-read; repeated changes extend the deadline, mirroring
        // `set_auto_time_zone`, but never past `ZONE_SETTLE_CAP` from the first
        // arm. An offset flapping on every tick (an NTP/tz race) would otherwise
        // overwrite the deadline forever and the settle would never fire. Each
        // change already forces the clock, so the cap only bounds deferral of
        // this final re-read; at the cap it fires, clears, and samples the
        // then-current offset. `publish_wake` already carries `zone_settle_at`.
        // On a cap-fire tick that sample is terminal: `zone_offset_changed`
        // has just stored the current offset and this tick is already forced,
        // so re-arming a fresh episode for a change sampled on the same tick
        // would re-force the clock one settle window later (and chain under
        // repeated flapping). A later change starts a new episode normally.
        let zone_changed = zone_offset_changed(&local_now);
        if zone_changed {
            if !cap_due {
                let first = zone_settle_first(now_instant, self.zone_settle_at);
                self.zone_settle_at =
                    Some((now_instant + ZONE_SETTLE).min(first + ZONE_SETTLE_CAP));
            }
        } else if let Some(at) = self.zone_settle_at {
            // An arm from `set_auto_time_zone` between ticks obeys the same cap.
            let first = zone_settle_first(now_instant, Some(at));
            self.zone_settle_at = Some(at.min(first + ZONE_SETTLE_CAP));
        }
        let clock_key = (self.settings_revision, self.settings_cache.is_some());
        let clock_settings_changed = self.clock_settings_key != Some(clock_key);
        if clock_settings_changed {
            self.clock_settings_key = Some(clock_key);
            self.rearm_clock(now_instant, now_epoch_ms);
        }
        // The minute chain covers minute boundaries and realigns after a suspend once it fires;
        // the shell deadline covers seconds mode and a hidden clock (it is `None` then). A
        // detected wall jump also forces one rearm, so a resume is exact on this tick.
        let clock_visible = self.clock_next_at.is_some();
        let clock_boundary_due = self.clock_next_at.is_some_and(|at| now_instant >= at);
        let clock_forced = wall_jumped
            | std::mem::take(&mut self.time_zone_changed)
            | settled
            | zone_changed
            | clock_settings_changed;
        // A hidden clock has no visible text: a bare minute flag must not drive a rearm scan.
        // Forced content/settings changes still realign so becoming visible is exact.
        // The flag is consumed on every tick. At a minute edge the monotonic deadline and the
        // minute flag can both fire. Every projection runs after a rearm, so a second that is
        // already projected means the rearm already targets the next boundary. The flag then
        // adds nothing: the same boundary, no text write, no heap trim. It counts only for a
        // second not yet projected (a suspend jump or a late wake).
        let minute_flag = clock_due.swap(false, Ordering::Acquire) & clock_visible;
        let minute_fresh = minute_flag && self.clock_projected_sec != Some(local_now.timestamp());
        let clock_fired = minute_fresh | clock_boundary_due | clock_forced;
        if clock_fired {
            // A settings change already rearmed from this same sample and settings
            // state above (`clock_settings_changed`), so that call computed the
            // identical deadline from identical inputs. Rearming again here would
            // repeat `taskbar_items`, the display lookup and the boundary delay.
            if !clock_settings_changed {
                self.rearm_clock(now_instant, now_epoch_ms);
            }
            // A hidden clock consumes the tick without formatting or repainting a panel.
            if self.clock_next_at.is_some() {
                let now = local_now;
                let epoch_sec = now.timestamp();
                if clock_forced || self.clock_projected_sec != Some(epoch_sec) {
                    self.clock_projected_sec = Some(epoch_sec);
                    let clock = self.clock_display_cached();
                    let date = (now.year(), now.month() as u8, now.day() as u8);
                    let date_changed = self.date_tracker.date_changed(date);
                    // The date text changes at midnight, and a forced tick re-applies the
                    // configured date visibility; every other tick writes only the time, so
                    // seconds mode does not format the unchanged date string once per second.
                    let write_date = date_changed || clock_forced;
                    // One format for every panel: the clock setting is global, so a
                    // multi-monitor tick formats the same String once, not once per panel.
                    let time_text = projection::clock_time_text(clock, now);
                    // The shared TextCache holds one value, so it answers "changed" once, for
                    // the first panel. Later panels reuse that answer: a changed time is written
                    // to them too (the cache would otherwise skip them), and an unchanged time
                    // repaints nothing.
                    // The dock carries the same clock while the taskbar (and its panels) is off;
                    // one shared cadence updates whichever surface shows it. No extra timer.
                    let taskbar_on = self.settings_cache.as_ref().is_none_or(taskbar_enabled);
                    let dock_clock = !taskbar_on
                        && flamewm_shell::dock::dock_enabled(self.settings_cache.as_ref())
                        && crate::entry::settings_projection::taskbar_items(
                            self.settings_cache.as_ref(),
                        )
                        .clock;
                    let dock_handle = if dock_clock { self.dock_surface } else { None };
                    let mut time_changed: Option<bool> = None;
                    for handle in self
                        .surfaces
                        .panel_handles()
                        .filter(|_| taskbar_on)
                        .chain(dock_handle)
                    {
                        let changed =
                            runtime.with_document(handle, |document| -> Result<bool, String> {
                                if write_date {
                                    self.clock_text_cache.set(
                                        document,
                                        "clock-time",
                                        &time_text,
                                    )?;
                                    return projection::project_clock_at(document, now, clock)
                                        .map(|()| true);
                                }
                                match time_changed {
                                    None => {
                                        let fresh = self.clock_text_cache.set(
                                            document,
                                            "clock-time",
                                            &time_text,
                                        )?;
                                        time_changed = Some(fresh);
                                        Ok(fresh)
                                    }
                                    Some(known) => {
                                        if known {
                                            document.text_ref("clock-time", &time_text)?;
                                        }
                                        Ok(known)
                                    }
                                }
                            })?;
                        if changed {
                            runtime.redraw(handle)?;
                        }
                    }
                    // Heap trim runs only on a tick that actually projected the clock, and
                    // is gated to once per CLOCK_HEAP_TRIM_INTERVAL, so a seconds-mode
                    // clock does not release the free heap every second and a duplicate
                    // boundary tick does not consult the gate at all. Forced ticks enter
                    // this block too, but the gate still applies to them unchanged.
                    LAST_CLOCK_HEAP_TRIM.with(|last| {
                        let due = last.get().is_none_or(|at| {
                            now_instant.duration_since(at) >= CLOCK_HEAP_TRIM_INTERVAL
                        });
                        if due {
                            last.set(Some(now_instant));
                            flamewm_ui_x11::release_free_heap();
                        }
                    });
                }
            }
        }
        // The minute chain runs only while the clock is shown: a hidden clock arms no wake.
        if self.clock_next_at.is_some() {
            minute_chain_arm(reactor, clock_due);
        } else {
            minute_chain_disarm();
        }
        // Steady state never polls: reconcile signal-flagged domains at most
        // once per tick, after the clock projection above.
        // Start launch results arrive via the mutation result drain; apply
        // them here so a failed launch shows its error on this turn.
        self.apply_start_launch_outcomes(runtime)?;
        let changed = self.refresh_dynamic(runtime, now_instant);
        self.project_settings(runtime)?;
        self.sync_dock(runtime, changed, false);
        // Game mode suspends weather. Usage also suspends, but still applies the master switch.
        if !self.game_mode.active() {
            self.tick_weather(runtime, now_instant);
        }
        self.tick_usage(runtime, now_instant)?;
        // Signal-queued controls (StartMenuToggleRequested -> ToggleStart) arrive
        // on the control-signal fd, not an X event, so no event route drains
        // them. Drain through the same apply_controls the click path uses, then
        // flush damage: the reactor only redraws dirty surfaces when X events
        // were pumped on this turn. A pending switcher snapshot counts too: the
        // reactor wakes on the control fd, and tick_switcher below paints it.
        if self.shell.has_pending_controls() || self.shell.has_pending_switcher() {
            self.apply_controls(runtime)?;
            runtime.redraw_dirty()?;
        }
        // The subticks below compare against stored deadlines, so the tick-entry
        // sample goes stale across the settings projection and scheduler work
        // above: a deadline that passed during that work would be missed until
        // the clamped publish below forced one spurious immediate wake. Resample
        // once here (`max` keeps the sample monotonic); `publish_wake` then
        // receives this same fresh sample.
        let now_instant = now_instant.max(Instant::now());
        self.tick_osd(runtime, changed, now_instant);
        self.tick_switcher(runtime, now_instant);
        self.tick_dock_bounce(runtime, now_instant);
        self.tick_dock_preview(runtime, now_instant);
        self.tick_taskbar_tip(runtime, now_instant);
        self.tick_quick_close_retry(now_instant);
        self.tick_drag_hover(now_instant);
        // A bluetooth prompt past its timeout is rejected only by `expire_due`, which the bus
        // pump and the card routes call. Nothing else consumes its deadline, so a due deadline
        // would stay in the wake slot and zero-timeout every dispatch. Sync the card here.
        if self.bluetooth_prompt_due(now_instant) {
            self.sync_bluetooth(runtime)?;
        }
        self.publish_wake(now_instant);
        Ok(())
    }

    /// True when a bluetooth prompt's timeout has passed and only `expire_due` can retire it.
    fn bluetooth_prompt_due(&self, now: Instant) -> bool {
        self.bluetooth_agent
            .as_ref()
            .is_some_and(|agent| agent.borrow().next_deadline().is_some_and(|at| at <= now))
    }

    /// Wires the reactor wake slot. OSD, weather, clock and auto-location share it, so the tick
    /// publishes the earliest of their deadlines in one place (a per-owner set would clobber the
    /// other).
    pub(crate) fn attach_wake(&mut self, wake: flamewm_reactor::WakeDeadline) {
        self.wake = Some(wake);
    }

    /// The clock presentation for the current settings. The value only changes with the settings
    /// revision (the same key `tick_usage` and the dock use), so it is computed once per revision
    /// instead of once per seconds-mode tick. `taskbar_items` is not cached: its usage-widget
    /// bit is a live atomic outside the settings revision.
    fn clock_display_cached(&self) -> projection::ClockDisplay {
        let key = (self.settings_revision, self.settings_cache.is_some());
        CLOCK_DISPLAY_CACHE.with(|cache| {
            if let Some((cached_key, display)) = cache.get() {
                if cached_key == key {
                    return display;
                }
            }
            let display = self
                .settings_cache
                .as_ref()
                .map(crate::entry::settings_projection::clock_display)
                .unwrap_or_default();
            cache.set(Some((key, display)));
            display
        })
    }

    /// Re-arms the panel clock cadence from the current settings: every second when
    /// `taskbarShowSeconds` is on, otherwise every minute. A hidden taskbar clock re-arms to
    /// `None`, so it costs neither wakeups nor panel repaints.
    pub(super) fn rearm_clock(&mut self, now: Instant, now_epoch_ms: u64) {
        let display = self.clock_display_cached();
        // A disabled taskbar hides every panel surface (`apply_taskbar_enabled`), so the dock
        // carries the clock instead. `taskbar.enabled` and `dock.enabled` are settings keys, so
        // toggling either bumps `settings_revision` and re-arms on the next tick.
        let taskbar_on = self.settings_cache.as_ref().is_none_or(taskbar_enabled);
        let items = crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref());
        let dock_on =
            !taskbar_on && flamewm_shell::dock::dock_enabled(self.settings_cache.as_ref());
        let shown = (taskbar_on || dock_on) && items.clock;
        // Anchor the monotonic deadline on the tick-entry sample pair: `now` was taken
        // after `now_epoch_ms`, so the deadline never lands before the boundary the
        // same tick's projection displays. A hidden clock still re-arms to `None`:
        // no wakeup or panel repaint.
        // Game mode has no visible shell clock updates; entering and leaving it forces a
        // settings-key rearm, so exit immediately projects the current time.
        // A locked session hides the panel clock the same way: the lock edge also
        // invalidates the settings key (`note_signal`), so unlock re-arms once and
        // repaints the current time instead of ticking behind the lock screen.
        self.clock_next_at = clock_deadline(
            shown,
            self.shell.session_locked(),
            self.game_mode.active(),
            now,
            now_epoch_ms,
            display.show_seconds,
        );
    }

    /// Publishes one shared reactor deadline for every shell-owned wake. `attach_wake`, the
    /// toast/badge `shared_wake`, polkit and bluetooth handles all alias the reactor's single
    /// wake slot, so equal-second periods coalesce into one wake instead of separate timers.
    /// Idle wakeups per second: the minute-aligned clock is 1/60 Hz with seconds hidden and 1 Hz
    /// with seconds shown; every other owner is deadline-driven and contributes 0/s while idle.
    /// `clock_boundary_delay` reuses the reactor wall-clock boundary rule so the visible "%H:%M"
    /// text changes exactly on the minute (visual-identical alignment).
    pub(crate) fn publish_wake(&self, now: std::time::Instant) {
        let Some(wake) = &self.wake else { return };
        let windows_now = self.shell.snapshot().windows.len();
        // This slot is the shell's own: the tray, badge and notification hosts each
        // own a separate `WakeDeadline`, and the one-shot owners (image, polkit,
        // bluetooth) no longer publish a deadline at all. A value still here is a
        // previous shell deadline or a transient `request_tick`, so it is a
        // candidate below. A past value is dropped: dispatch already woke for it,
        // and re-arming it at `now` would keep the reactor at a zero timeout
        // forever. An owner that still needs a wake republishes a future deadline
        // from its own tick.
        //
        // Per-candidate clamp audit (E301): the reactor saturates any past
        // deadline to a zero timeout, so a past candidate is harmless only
        // when the owner's tick clears or advances it on that wake; otherwise
        // every wake would republish the same past value and spin. Checked
        // against each owner tick, which runs before this publish in `tick`
        // unless noted:
        // - `switcher`: `tick_switcher` runs `advance_show`, clearing
        //   `show_at` when due (or `apply` resets on close). Cannot stay past.
        // - `zone_settle_at`: cleared above when due.
        // - `drag_hover_at`: `tick_drag_hover` polls when due; a fired hold
        //   reports no wait, so the deadline clears instead of re-arming past.
        // - `clock_next_at`: clamped to `now` like `osd` (E337), so there is no
        //   unclamped candidate left to audit. The final retry floor below also
        //   keeps any candidate that is still due from becoming a zero timeout.
        //   Clamping is behavior-identical: the reactor saturates a past
        //   deadline to a zero timeout, and `now` is that same zero timeout.
        //   A past value arises when a boundary is crossed during the
        //   scheduler work after the clock check (the rearm from the entry
        //   sample then targets the just-crossed boundary), or when a
        //   non-tick publisher (`dock_pointer`, `arm_drag_hover`) runs
        //   between ticks with a boundary already due. Either way the
        //   immediate wake runs a tick whose entry sample makes
        //   `clock_boundary_due` fire and `rearm_clock` arm 1 ms..=interval
        //   ahead (`clock_boundary_delay` floor) — one extra tick, never a
        //   stuck old minute until the next boundary, and never a spin
        //   because that rearm is always in the future.
        // - `weather` / `auto_lookup` / `usage`: a past deadline makes the
        //   scheduler due, and its tick starts a fetch (in-flight => no
        //   deadline) or drops the arm while offline/hidden/disabled.
        // - `usage_probe_wake`: a due probe spawns in `tick_usage`
        //   (in-flight => `None`); hidden => `None`.
        // - `usage_projected_at`: `tick_usage` stamps `now` when the minute
        //   reprojection is due, fails, or the card closes.
        // - `weather_feed_retry_at`: due retries re-arm in the future on
        //   refusal and clear on success/failure; the arm implies pending.
        // - `weather_tray_retry`: due retries reset on success/new data or
        //   re-arm a bounded future backoff, disarming when spent.
        // - dock catalog refresh: `tick` runs `sync_dock` before this publish, and a due
        //   deadline makes that gated revalidation stamp `catalog_checked = now` (before the
        //   scan, so even a scan error advances it), so the next candidate is a full interval
        //   ahead — never a spin. A non-tick publish can clamp once to `now`; the wake it
        //   forces runs that same stamping sync.
        // - `autohide` / `dock_bounce_deadline`: constructors only return
        //   `now + frame` or `None`, never a past instant; an arrived bounce
        //   returns `now` once and `tick_dock_bounce` clears it.
        // - `bluetooth_agent`: when due, `sync_bluetooth` runs before this
        //   publish and `expire_due` removes expired prompts before flushing.
        // - `tray`: `tick_tray` runs after `tick` in `startup.rs`, so a due
        //   layout request can be republished once; `take_menu_ready` then
        //   clears it on reply, expiry, or a vanished entry, so the next
        //   publish excludes it. Bounded to one extra wake, never a spin.
        // Game-mode-filtered candidates above stay excluded while their
        // ticks are suspended, so none sits past-due behind a game.
        // Callers sample `now` before their turn's work (tick entry, pointer
        // sync), so clamp against publish time too, never backwards: a stale
        // sample would let `now`-derived candidates land in the past and
        // force a spurious immediate wake. One resample per publish.
        //
        // Fresh-sample cost audit (E330): this resample stays unconditional.
        // `publish_wake` has exactly three call sites, none on the global
        // pointer-motion path: `tick` (once per reactor turn, and its caller
        // already resampled at the subtick boundary above), `dock_pointer`
        // (Hover phase only, routed solely while the pointer is over the
        // dock bar or its reveal strip), and `arm_drag_hover` (only when the
        // hovered slot or output actually changes). A vDSO
        // `clock_gettime(CLOCK_MONOTONIC)` costs ~20 ns, so even a burst of
        // hover repeats inside the dock is ~20 us/s, against the
        // `snapshot()` this publish already takes above. Reusing the caller
        // sample when it looks fresh (<1 ms) cannot save the call: testing
        // freshness itself requires a fresh `Instant::now`, and trusting the
        // caller sample unconditionally would drop the clamp that keeps a
        // sample taken before a long `sync_dock` from landing in the past.
        let now = now.max(std::time::Instant::now());
        let shared_deadline = wake.get().filter(|at| *at > now);
        let next = earliest_wake([
            shared_deadline,
            self.osd.deadline().map(|at| at.max(now)),
            self.switcher.deadline(),
            self.zone_settle_at,
            self.drag_hover_at,
            self.taskbar_tip.wake_at(),
            self.quick_close_retry_at.map(|at| at.max(now)),
            self.clock_next_at.map(|at| at.max(now)),
            // Game mode suspends the weather and usage schedulers (their ticks do not run), so a
            // deadline they report would sit in the past and busy-spin the loop until exit.
            self.weather
                .next_deadline(now)
                .filter(|_| !self.game_mode.active()),
            // Auto-location shares the weather pause: no wake while game mode is active. The
            // exit tick re-reads the same stored deadline and catches up if it elapsed.
            self.auto_lookup
                .next_deadline()
                .filter(|_| !self.game_mode.active()),
            self.dock_stage
                .autohide
                .and_then(|model| model.deadline(now)),
            // Idle dock freshness: without this candidate the gated catalog revalidation in
            // `sync_dock` waits for the next unrelated tick, so pinned icons can stay stale
            // indefinitely on an idle desktop. One wake per revalidation interval while
            // enabled+ready (300 s with the inotify watch, 30 s without it).
            // Game mode suspends it like the weather and usage schedulers: no per-interval
            // wake (and dir stat pass) behind a fullscreen game. The exit tick runs `sync_dock`
            // before this publish, so a stale `catalog_checked` revalidates on that turn.
            self.dock_stage
                .next_deadline(flamewm_shell::dock::dock_enabled(
                    self.settings_cache.as_ref(),
                ))
                .map(|at| at.max(now))
                // Locked: nothing shows the dock, so no wake (and stat pass). The unlock turn
                // runs `sync_dock` with `catalog_checked` already past its interval, which
                // revalidates before the dock is drawn again.
                .filter(|_| !self.game_mode.active() && !self.shell.session_locked()),
            dock_bounce_deadline(
                self.dock_bounce.map(|(_, bounce)| bounce),
                self.dock_stage
                    .autohide
                    .as_ref()
                    .is_some_and(flamewm_shell_core::autohide::AutoHide::is_hidden),
                windows_now,
                now,
            ),
            self.dock_bounce
                .filter(|(_, bounce)| !bounce.arrived(windows_now))
                .filter(|_| {
                    self.dock_stage
                        .autohide
                        .as_ref()
                        .is_some_and(flamewm_shell_core::autohide::AutoHide::is_hidden)
                })
                .map(|(_, bounce)| bounce.expires_at().max(now)),
            self.dock_stage
                .preview_hover
                .deadline()
                .map(|at| at.max(now))
                .filter(|_| !self.game_mode.active() && !self.shell.session_locked()),
            self.dock_stage
                .label_deadline()
                .map(|at| at.max(now))
                .filter(|_| !self.game_mode.active() && !self.shell.session_locked()),
            self.bluetooth_agent
                .as_ref()
                .and_then(|agent| agent.borrow().next_deadline()),
            // A tray right-click waiting on a silent item's `GetLayout` reply expires
            // only via `take_menu_ready_gated` in the tick, and no D-Bus event follows a
            // silent item, so without this candidate the fallback wakes at the next
            // unrelated event instead of just after `MENU_LAYOUT_DEADLINE`. During game
            // mode no expiry wake is armed and the pending request is dropped instead.
            self.tray
                .as_ref()
                .and_then(|tray| tray.borrow().next_deadline_gated(self.game_mode.active())),
            self.usage
                .next_deadline()
                .filter(|_| !self.game_mode.active()),
            self.usage_probe_wake(),
            self.usage_projected_at
                .filter(|_| self.surfaces.is_usage_open() && !self.game_mode.active())
                .map(|at| at + super::usage::USAGE_REPROJECT_INTERVAL),
            // A feed the pipe refused keeps the pending flag set and nothing else wakes the loop
            // for it: the deadline is stored when the refusal happens, so wakes never push it out.
            // Game mode defers it to exit.
            self.weather_feed_retry_at
                .filter(|_| !self.game_mode.active()),
            // A tray projection that keeps failing retries on a bounded backoff, then waits
            // for the next weather change. Game mode defers it to exit.
            self.weather_tray_retry
                .next_deadline()
                .filter(|_| !self.game_mode.active()),
            // A panel sync that failed retries on a bounded backoff; only future deadlines.
            self.surfaces
                .panel_sync_retry_at(now)
                .filter(|_| !self.game_mode.active()),
        ]);
        // An already-due candidate would become a zero dispatch timeout. Its tick
        // just ran and did not service it, so retry after one floor instead of
        // spinning the loop at full CPU.
        wake.set(next.map(|at| if at > now { at } else { now + OVERDUE_RETRY }));
    }

    /// Volume and brightness OSD: shows a kind's snapshot level when it changes and
    /// hides at the single deadline. Nonfatal: a failure never stops the loop.
    pub(super) fn tick_osd(
        &mut self,
        runtime: &mut SurfaceRuntime,
        changed: flamewm_shell::runtime::ChangedDomains,
        now: Instant,
    ) {
        let snapshot = self.shell.snapshot();
        let system = &snapshot.system;
        // The live "raise maximum volume" cap, the same value the mixer slider uses.
        let max = self.audio_settings.max_percent();
        // Same output source as the panel scale: the shown panel's placement output. The lookup is
        // lazy: the controller calls it only when the card shows, so idle ticks allocate nothing.
        let target = || active_output_target(&self.surfaces, snapshot);
        let settings = self.settings_cache.as_ref();
        let active = snapshot
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.active_index);
        let names: &[String] = snapshot
            .workspaces
            .as_ref()
            .map_or(&[], |workspaces| workspaces.names.as_slice());
        if let Err(error) = self
            .osd
            .update_workspace(runtime, active, names, target, settings, now)
        {
            flamewm_api::diag_eprintln!(
                "flamewm-shell: workspace OSD failed (nonfatal): {error:?}"
            );
        }
        if changed.workspaces {
            if let Some(index) = active {
                let name = names.get(index).map_or("", String::as_str);
                if let Err(error) = self.osd.workspace_renamed(index, name, runtime) {
                    flamewm_api::diag_eprintln!(
                        "flamewm-shell: workspace OSD rename failed (nonfatal): {error:?}"
                    );
                }
            }
        }
        // The two levels only move with a system snapshot change, and the hide deadline owns
        // expiry. Once the baseline observation has run, an idle or pointer-motion turn (no
        // system change, no deadline) can skip the sink/brightness reads and the card update.
        let sample = !self.osd_primed || changed.system || self.osd.deadline().is_some();
        if !sample {
            return;
        }
        // Raw reading only: building a row's owned id/label strings per turn would allocate on
        // every shell wake for two fields the card needs.
        // The sink is named before its level so a switch re-baselines it. A missing default sink
        // (session drop, VT switch, server restart) clears the baseline too, so its return is not
        // shown as a change.
        let sink = flamewm_shell::taskbar::status::audio::default_sink_level(&system.audio);
        self.osd.observe_volume_sink(sink.map(|(name, _, _)| name));
        let volume =
            sink.map(|(_, volume, muted)| flamewm_shell::osd::Level::new(volume, muted, max));
        // A software-dimmed output under the pointer shows its own level; the panel shows the
        // backlight. The source is named first so a crossing onto another output re-baselines.
        let external = system
            .output_brightness
            .pointer_connector
            .as_deref()
            .and_then(|connector| {
                system
                    .output_brightness
                    .levels
                    .iter()
                    .find(|level| level.connector == connector)
            });
        let brightness = if let Some(level) = external {
            self.osd.observe_brightness_source(&level.connector);
            Some(flamewm_shell::osd::Level::brightness(level.percent))
        } else {
            self.osd.observe_brightness_source("");
            (system.brightness.availability == flamewm_api::system::ServiceAvailability::Available)
                .then(|| flamewm_shell::osd::Level::brightness(system.brightness.percent))
        };
        // The default input's mute flag, from the same live-server gate as the sink. A different
        // default source is named first, so it re-baselines and its first reading never shows.
        let input = flamewm_shell::taskbar::status::audio::default_source_mute(&system.audio);
        self.osd
            .observe_input_source(input.map(|(name, _)| name));
        let microphone = input.map(|(_, muted)| flamewm_shell::osd::Level::microphone(muted));
        let feed = flamewm_shell::osd::Feed {
            volume,
            brightness,
            microphone,
        };
        match self.osd.update(runtime, feed, target, settings, now) {
            Ok(()) => self.osd_primed = true,
            Err(error) => {
                flamewm_api::diag_eprintln!("flamewm-shell: OSD failed (nonfatal): {error:?}");
            }
        }
    }

    /// Alt+Tab overlay: renders the WM's latest switcher snapshot after its hold delay. Nonfatal:
    /// a failed card leaves the WM switch untouched. Idle ticks (no snapshot, no deadline) return
    /// before any output lookup.
    pub(super) fn tick_switcher(&mut self, runtime: &mut SurfaceRuntime, now: Instant) {
        let frame = self.shell.take_switcher_frame();
        let due = self.switcher.deadline().is_some_and(|at| now >= at);
        let visible = self.switcher.visible();
        if frame.is_none() && !due && !visible {
            return;
        }
        // The card is shown on every active output with a positive size. Outputs may hotplug
        // while the card is open, so a visible card is checked against the current output set.
        self.ensure_loader();
        let snapshot = self.shell.snapshot();
        let targets = match crate::switcher::output_targets(snapshot) {
            targets if targets.is_empty() => {
                vec![active_output_target(&self.surfaces, snapshot)]
            }
            targets => targets,
        };
        let changed = visible && self.switcher.targets_changed(&targets);
        if frame.is_none() && !due && !changed {
            return;
        }
        let settings = self.settings_cache.as_ref();
        // Row icons: appId -> desktop icon name, resolved on the shell icon loader.
        let icons = crate::switcher::SwitcherIcons {
            applications: snapshot.applications.as_slice(),
            loader: self.icon_loader.as_mut(),
        };
        if let Err(error) = self
            .switcher
            .update(runtime, frame, || targets, settings, icons, now)
        {
            crate::log_limit::emit(
                "window switcher failed",
                format_args!("flamewm-shell: window switcher failed (nonfatal): {error:?}"),
            );
        }
    }
}

/// Panel clock deadline for one tick. A hidden clock, an active game or a locked session
/// arms nothing: no wakeup and no panel repaint. The lock edge invalidates the clock
/// settings key, so unlock re-enters here once with the deadline restored.
fn clock_deadline(
    shown: bool,
    locked: bool,
    game_active: bool,
    now: Instant,
    now_epoch_ms: u64,
    with_seconds: bool,
) -> Option<Instant> {
    let clock_active = shown && !locked && !game_active;
    clock_active.then(|| now + clock_boundary_delay(now_epoch_ms, with_seconds))
}

/// Delay to the next wall-clock second or minute boundary, measured from `now_epoch_ms` so
/// repeated calls never drift. Uses the shell-core clock owner's alignment rule — the same one
/// the reactor wall-clock timer uses — so the shared wake deadline and the panel text compute
/// one boundary; taking the epoch read as an argument makes the next-deadline rule testable.
fn clock_boundary_delay(now_epoch_ms: u64, with_seconds: bool) -> std::time::Duration {
    // Epoch milliseconds, not local fields: a DST spring-forward skipped local
    // minute simply never displays, and a fall-back repeated minute occurs
    // twice at distinct epoch seconds. The core rule already returns
    // 1..=interval ms (remainder 0 yields the full interval, otherwise
    // interval - remainder), and `now_epoch_ms` is floored by `as_millis()`,
    // so sub-millisecond time past a boundary still yields the full interval
    // rather than 0. The floor and cap keep `rearm_clock`'s
    // `now + delay` within 1..=interval even if that rule changes,
    // so a rearm can neither arm a past deadline and busy-refire on the next
    // tick nor skip a boundary by arming past the following one.
    let interval_ms = if with_seconds { 1_000 } else { 60_000 };
    std::time::Duration::from_millis(flamewm_shell_core::clock::wall_clock_delay_ms(
        now_epoch_ms,
        with_seconds,
    ))
    .max(std::time::Duration::from_millis(1))
    .min(std::time::Duration::from_millis(interval_ms))
}

/// Animation gate for a pending launch hop. `tick_dock_bounce` writes no icon position while the
/// dock is hidden, so a hidden hop must not keep the reactor waking every frame. Re-showing the
/// dock republishes this deadline from `dock_pointer`/`publish_wake`, so the rest of the hop still
/// paints at the same times and the visible result is unchanged.
/// A window that arrived during the hop must settle the icon back to rest. That settle write runs
/// only inside `tick_dock_bounce`, so an arrived hop returns an immediate one-shot deadline (even
/// while hidden): the wake runs the tick, which clears `dock_bounce`, and then nothing is armed.
fn dock_bounce_deadline(
    bounce: Option<flamewm_shell_core::dock::LaunchBounce>,
    hidden: bool,
    windows_now: usize,
    now: Instant,
) -> Option<Instant> {
    let bounce = bounce?;
    if bounce.arrived(windows_now) {
        return Some(now);
    }
    if hidden {
        return None;
    }
    bounce.deadline(now, windows_now)
}

#[cfg(test)]
mod tests {
    #[test]
    fn clock_next_deadline_lands_on_the_minute_or_second_boundary() {
        use std::time::Duration;
        // Exactly on a minute boundary: advance a full cadence so two consecutive wakes
        // never share the same displayed "%H:%M" (Vela lock/main.cpp redraws only on change).
        assert_eq!(
            super::clock_boundary_delay(120_000, false),
            Duration::from_secs(60)
        );
        // Mid-minute: the next deadline is the remaining milliseconds, never past a minute.
        assert_eq!(
            super::clock_boundary_delay(120_001, false),
            Duration::from_millis(59_999)
        );
        // Seconds shown: cadence is one second, still aligned to the wall-clock second.
        assert_eq!(
            super::clock_boundary_delay(90_001, true),
            Duration::from_millis(999)
        );
        assert_eq!(
            super::clock_boundary_delay(90_000, true),
            Duration::from_secs(1)
        );
        // Every arm advances: an idle clock never requests a zero-delay wake.
        assert!(!super::clock_boundary_delay(90_001, true).is_zero());
        assert!(!super::clock_boundary_delay(90_001, false).is_zero());
    }

    #[test]
    fn shared_wake_slot_takes_the_earliest_owner_deadline() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let soon = t0 + Duration::from_millis(100);
        assert_eq!(
            super::earliest_wake([None, None, None, None, None, None]),
            None,
            "idle loop"
        );
        assert_eq!(
            super::earliest_wake([Some(t0), None, Some(soon), None, None, None]),
            Some(t0)
        );
        assert_eq!(
            super::earliest_wake([None, Some(soon), None, None, None, None]),
            Some(soon)
        );
        assert_eq!(
            super::earliest_wake([None, None, None, Some(soon), None, None]),
            Some(soon)
        );
    }

    #[test]
    fn dock_bounce_frames_stop_while_the_dock_is_hidden() {
        use flamewm_shell_core::dock::{LaunchBounce, BOUNCE_FRAME, BOUNCE_PERIOD};
        use std::time::Instant;

        let t0 = Instant::now();
        let bounce = LaunchBounce::start(t0, 0);
        // A visible hop keeps its frame cadence; a hidden one is not painting, so it is idle.
        assert_eq!(
            super::dock_bounce_deadline(Some(bounce), false, 0, t0),
            Some(t0 + BOUNCE_FRAME)
        );
        assert_eq!(super::dock_bounce_deadline(Some(bounce), true, 0, t0), None);
        // The hop's own end and an absent bounce still arm nothing, even when visible.
        assert_eq!(
            super::dock_bounce_deadline(Some(bounce), false, 0, t0 + BOUNCE_PERIOD),
            None
        );
        assert_eq!(super::dock_bounce_deadline(None, false, 0, t0), None);
    }

    #[test]
    fn dock_bounce_frames_stop_once_the_window_arrives() {
        use flamewm_shell_core::dock::{LaunchBounce, BOUNCE_FRAME};
        use std::time::Instant;

        let t0 = Instant::now();
        let bounce = LaunchBounce::start(t0, 1);
        // Visible and mid-hop, no window yet: normal frame cadence.
        assert_eq!(
            super::dock_bounce_deadline(Some(bounce), false, 1, t0),
            Some(t0 + BOUNCE_FRAME)
        );
        // The launched window arrived: one immediate wake so the settle write runs once.
        let mid = t0 + BOUNCE_FRAME * 3;
        assert_eq!(
            super::dock_bounce_deadline(Some(bounce), false, 2, mid),
            Some(mid)
        );
        // The same settle wake applies while hidden, so the state cannot stay lifted.
        assert_eq!(
            super::dock_bounce_deadline(Some(bounce), true, 2, mid),
            Some(mid)
        );
        // Hidden and not arrived stays idle.
        assert_eq!(
            super::dock_bounce_deadline(Some(bounce), true, 1, mid),
            None
        );
    }
}
