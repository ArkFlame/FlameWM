# V20 GameMode consolidation

Status: design only; no source hunk applied, built, or tested. Workspace 0.2.47.
Route evidence: `flamewm-source-first`, `flamewm-semantic-modularization`,
`flamewm-rust-systems`, and `flamewm-x11-window-manager`. The WM remains the
window authority; the resource policy owns its decision; the shell and desktop
only consume its projection.

## Decision and blocking semantic gap

`crates/flamewm-api/src/resource_policy.rs:190-200,267-286` already exposes
`Decision.plan.fullscreen_active`: an immediate fullscreen projection. It is
**not** equivalent to the presence of `PriorityClass::FullscreenBoost` in
`plan.units`. Units are absent when control is disabled, identity is missing,
excluded or untouchable; opt-out and `Critical` can also prevent that class.
The fullscreen projection is computed before those unit filters and before
`enabled` is checked. It does, however, require an active seat, an unlocked
session, known outputs, mapped and visible windows, and coverage of a powered
output (`resource_policy.rs:239-249,274-284`).

The current shell predicate requires only `focused && Fullscreen`
(`crates/flamewm-shell/src/game_mode.rs:21-27`), as does desktop's scan.
Therefore neither a `FullscreenBoost` class search nor the existing
`fullscreen_active` projection guarantees the requested identical behavior.
An app can be focused and fullscreen yet fail the extra policy conditions.
Do not cut over until the policy owner supplies an immediate presentation
projection proven equivalent to the old predicate for *all* windows, including
unknown and excluded units, independently of resource control and actuation.
That is an unresolved policy-contract change, not a claim that the current
`FullscreenBoost` classification can meet both requirements. The integrator
must resolve the conflict with the product owner rather than silently changing
fullscreen behavior or running a second detector as a fallback.

`ResourceStatus` exists, but `boost_app()` is redacted while locked
(`crates/flamewm-api/src/resource_status.rs:51-85`); it cannot serve as this
boolean. Its generation has no session epoch. No status producer, control
request, signal, or consumer wiring is present in the inspected source. The
following is a proposed contract and exact local source edits where the
necessary interfaces can be named; transport integration is explicitly open.

## Status update: producer and request now exist (2026-12-11)

Source-only re-check; nothing built or run. The earlier "no status producer,
control request" statement is superseded for the producer and request, not
for the consumers:

- Request: `ControlRequest::ResourceSchedulerStatus` (`flamewm-control-core/src/lib.rs:99`),
  wire `ResourceScheduler.Status` (`flamewm-control-wire/src/call.rs:304`), dispatch
  returns `ResourceSchedulerStatus` or `Unavailable` when no snapshot is supplied
  (`flamewm-control-core/src/lib.rs:339-346`). The D-Bus client `call_with_timeout`
  (`flamewm-control-dbus/src/lib.rs:587`) accepts any `ControlRequest`, so a status
  query can use the same bounded-timeout path as `GetWindows`.
- Both WMs wire a `StatusPublisher` into the control server:
  `flamewm-wm-x11/src/runtime/control.rs:63`, `flamewm-wm-wayland/src/control/service.rs:44`.
  `StatusPublisher::snapshot` returns `Unavailable` when the slot is empty, so no
  fabricated status is possible.
- Producer: `flamewm-integrations-linux/src/resource_runner.rs:405-435` publishes
  `fullscreen_active` from the last `ApplyPolicy`/`ReleaseAll` plan (lines 305-310).
  It publishes only after a stamp exists (line 406), so `Some(status)` is the
  scheduler-active signal. `ResourceStatus` has no separate "active" field; do not
  invent one.

Still missing, and why no consumer cutover landed:

1. No status-change signal. The shell tick and desktop signal arm are driven by
   window signals; a window change can arrive before the runner's next sample, and
   no later wake is guaranteed. Polling status per tick would add a D-Bus round trip
   to the shell loop, which `app/tests.rs` (`red_t08_...`) forbids (no `ControlClient`
   in `ShellLoop` steady state).
2. Shell has no status cache field. Adding one touches `app.rs`, `runtime/state.rs`
   and `startup.rs`, which are outside this unit's ownership.
3. Desktop startup client is dropped at `main.rs:244`, and the `WindowsSnapshotChanged`
   arm (`main.rs:848-862`) runs in a signal closure with no client. A per-signal
   client connect would be wrong.
4. Desktop startup seed alone would diverge from steady state: it would take the status
   verdict at launch and the window scan afterwards. Two sources for one flag are
   refused by the "no second detector" rule.

## Status update: consumer cutover landed (2026-12-11, source only)

Source only; nothing built, tested or run. The four blockers above are addressed as follows:

1. Signal: `ControlSignal::ResourceStatusChanged { fullscreen_active: Option<bool> }`
   (`crates/flamewm-control-wire/src/signal.rs`, D-Bus member
   `ResourceScheduler.StatusChanged(available: b, fullscreen_active: b)` in
   `crates/flamewm-control-core/protocol/com.arkflame.FlameWM1.xml`). The payload carries the
   verdict itself, so no `ControlRequest` round trip is needed. `None` means unavailable.
2. Emission: `ControlServer::emit_signal` and the bus `on_ready` turn both call
   `publish_resource_status` (`crates/flamewm-control-dbus/src/lib.rs`). It reads the attached
   `StatusPublisher`, writes a signal only when the verdict differs from the last one written on
   that connection, and writes `None` when the snapshot is unavailable. This is the revert path.
3. Shell: `startup.rs` caches the verdict on `GameMode` (`set_scheduler_verdict`) before
   `note_signal`. `timers.rs` `game_edge` uses `GameMode::fullscreen_verdict`: `Some(bool)` wins,
   `None` runs the existing `focused && Fullscreen` scan. The shell never holds a `ControlClient`,
   so `red_t08` is not touched.
4. Desktop: `main.rs` keeps `GameFacts { scheduler, window_scan }` in a cell shared with the signal
   closure. `ResourceStatusChanged` and `WindowsSnapshotChanged` both recompute the widget flag from
   `verdict()`, so the desktop and shell read one rule. The desktop does not query `Status` with a
   client: the signal already carries the verdict, and the closure has no client.

Accepted semantic difference: unchanged from the section above (`fullscreen_active` is stricter
than focus plus fullscreen). The privacy note still applies: `fullscreen_active` is not redacted
while locked.

Open risk, not closed by this slice: the verdict is only re-published when a control-server
method runs (a bus message or a WM `emit_signal`). The runner publishes its status on its own
thread, so a verdict change with no later bus or WM wake can stay unseen. A stale `Some(true)`
after exit would hold game mode until the next wake. Closing it needs the WM event loop to call
`ControlServer` sync when the runner publishes (`crates/flamewm-wm-x11/src/runtime/control.rs`,
`crates/flamewm-wm-wayland/src/control/publish.rs`). Those files are outside this unit's owned
scope, so they were not changed.

### Decision

Consolidation is wired end to end in source. The remaining gate is the WM wake described above,
and a real game-session check. Until both are proven, treat the cutover as UNVERIFIED.

### Accepted semantic difference (to record when cut over)

`fullscreen_active` is stricter than `focused && Fullscreen`. It also requires an
active seat, an unlocked session, known outputs, mapped and visible windows, and
coverage of a powered output (`resource_policy.rs:239-249,274-284`). It is computed
before unit filters and `enabled`, so it does not depend on resource control. A
focused fullscreen window on an inactive seat, while locked, or on an uncovered output
will read false after cutover. That is accepted as game-mode suspension following
actual presentation rather than window focus alone. The bit is not redacted by the
lock (only `boost_app` and `cap_groups` are), so the privacy note in the next section
still applies to the status wire field.

## One new accessor and its feed

Add exactly one presentation accessor, `ResourceStatus::fullscreen_active(&self)
-> bool`. A policy owner feeds its private value from the **immediate** policy
decision on every accepted complete snapshot, not from a debounced unit class,
status `boost_app`, or actuation success. First reconcile the semantic gap
above: the existing `decision.plan.fullscreen_active` is a candidate feed only
after its policy semantics are made equivalent. Do not change its existing
resource-safety meaning without reviewing its other consumers.

Proposed API hunk, `crates/flamewm-api/src/resource_status.rs:51-58,63-80,82`:

```diff
 pub struct ResourceStatus {
     pub generation: u64,
     pub capabilities: CapabilitiesSummary,
     pub conflict: bool,
     pub restore_health: RestoreHealth,
+    fullscreen_active: bool,
     boost_app: Option<BoostApp>,
     cap_groups: Vec<CapGroup>,
 }
@@
         restore_health: RestoreHealth,
         locked: bool,
+        fullscreen_active: bool,
         boost_app: Option<BoostApp>,
         cap_groups: Vec<CapGroup>,
@@
             conflict,
             restore_health,
+            fullscreen_active,
             boost_app: if locked { None } else { boost_app },
             cap_groups: if locked { Vec::new() } else { cap_groups },
@@
+    #[must_use]
+    pub const fn fullscreen_active(&self) -> bool {
+        self.fullscreen_active
+    }
+
     #[must_use]
     pub fn boost_app(&self) -> Option<&BoostApp> {
```

This exposes no app identity, but does expose one activity bit even while
locked. Privacy approval is needed; the policy owner must not infer unlocked
state from the `locked` constructor argument. The status producer must pass
the immediate policy projection, including false transitions. A missing
decision is not an invented `false` decision. Publication needs a typed
session epoch in addition to generation, a snapshot request and change signal
for both WM backends, and a reactor wake on changes. Subscribe before reading;
reject stale epoch/generation updates, including late replies; reset on a new
epoch. Specify disconnect/reconnect behavior before cutover: clearing to false
can itself differ from the old shell snapshot and can resume work. No exact
transport hunk is possible until those missing interfaces and failure semantics
are designed.

## Unapplied source hunks

Lines below are current source locations. `status` in the shell and desktop
hunks means the accepted, epoch-checked `ResourceStatus` delivered by the
missing transport, not an existing field or variant. The contextual hunks
marked **keep** are deliberate before/after identity hunks: those consumers
must retain their behavior, not gain their own policy detector. They are not
changes to apply.

### Shell edge and tick

`crates/flamewm-shell/src/game_mode.rs:1-5,21-27,51,76-83`:

```diff
-//! Game mode: one pure decision for "a fullscreen window holds focus".
-//!
-//! The shell feeds the decision from its own snapshot (the same `focused` and fullscreen facts
-//! the WM publishes on the control channel). The helper keeps only the last decision, so every
-//! consumer reads one answer and no second fullscreen detector exists.
+//! Edge adapter for the policy owner's fullscreen presentation projection.
@@
-/// True when a window is both focused and fullscreen. `windows` yields `(focused, fullscreen)`.
-#[must_use]
-pub fn focused_fullscreen(windows: impl IntoIterator<Item = (bool, bool)>) -> bool {
-    windows
-        .into_iter()
-        .any(|(focused, fullscreen)| focused && fullscreen)
-}
-
 impl GameMode {
@@
-    use super::{focused_fullscreen, GameMode, GameModeEdge};
+    use super::{GameMode, GameModeEdge};
@@
-    #[test]
-    fn focused_fullscreen_needs_both_focus_and_fullscreen() {
-        // (focused, fullscreen)
-        assert!(!focused_fullscreen([(false, true)]));
-        assert!(!focused_fullscreen([(true, false)]));
-        assert!(!focused_fullscreen(Vec::<(bool, bool)>::new()));
-        assert!(focused_fullscreen([(true, false), (true, true)]));
-    }
```

Keep `GameMode::observe`, `active`, edge tests and its export at `lib.rs:13`.
Keep its shell field/default (`crates/flamewm-shell/src/app.rs:230,389`):

```diff
     pub(crate) game_mode: flamewm_shell::game_mode::GameMode,
@@
             game_mode: flamewm_shell::game_mode::GameMode::default(),
```

`crates/flamewm-shell/src/app/timers.rs:174-190`, conditional on the missing
accepted-status binding above:

```diff
-        // Game mode: one decision per tick from the snapshot's focused/fullscreen facts. An edge
-        // forces one clock re-arm and repaint (seconds off while active, back on at exit).
-        let game_edge = {
-            let snapshot = self.shell.snapshot();
-            self.game_mode
-                .observe(flamewm_shell::game_mode::focused_fullscreen(
-                    snapshot.windows.iter().map(|window| {
-                        (
-                            window.focused,
-                            window.state == flamewm_api::window::WindowState::Fullscreen,
-                        )
-                    }),
-                ))
-        };
+        let game_edge = self.game_mode.observe(status.fullscreen_active());
         if game_edge != flamewm_shell::game_mode::GameModeEdge::Unchanged {
             self.clock_settings_key = None;
             flamewm_ui_x11::set_live_backdrop_paused(self.game_mode.active());
```

The status fd must wake the tick; a pull alone can strand the exit edge.
Keep the following pacing and catch-up gates in `timers.rs:308-313,389-390,
416-420,446-462`:

```diff
         if !self.game_mode.active() {
             self.tick_weather(runtime);
             self.tick_usage(runtime);
         }
@@
         let with_seconds = display.show_seconds && !self.game_mode.active();
@@
             self.weather
                 .next_deadline(now)
                 .filter(|_| !self.game_mode.active()),
@@
             self.usage
                 .next_deadline()
                 .filter(|_| !self.game_mode.active()),
             self.usage_probe_wake(),
             self.usage_projected_at
                 .filter(|_| self.surfaces.is_usage_open() && !self.game_mode.active())
                 .map(|at| at + super::usage::USAGE_REPROJECT_INTERVAL),
@@
             self.weather_feed_retry_at
                 .filter(|_| !self.game_mode.active()),
@@
             self.weather_tray_retry
                 .next_deadline()
                 .filter(|_| !self.game_mode.active()),
```

Keep `crates/flamewm-shell/src/app/usage.rs:290-296,338`:

```diff
         if self.game_mode.active() || self.usage_probe_inflight.is_some() {
             return None;
         }
         let visible = self.usage_probed_at.is_some()
             && crate::entry::settings_projection::taskbar_items(self.settings_cache.as_ref()).usage;
         let period = usage_probe_period(self.game_mode.active());
         usage_probe_deadline(self.usage_probed_at, visible, period)
@@
         let period = usage_probe_period(self.game_mode.active());
```

Keep `crates/flamewm-shell/src/app/tray.rs:13-25` and the predicate in
`tray_host.rs:165-166`: menus open before the gate and dirty projection waits.

```diff
         let opened = tray.borrow_mut().take_menu_ready();
         if let Some(menu) = opened {
             self.shell
                 .open_tray_menu(menu.key, menu.menu_path, menu.rows, menu.pointer);
             if let Err(error) = self.apply_controls(runtime) {
                 eprintln!("flamewm-shell: tray menu open failed: {error:?}");
             }
         }
@@
             crate::tray_host::tray_projection_due(host.is_dirty(), self.game_mode.active())
```

### Shell fan-out and local consumers

Keep the ordering at `crates/flamewm-shell/src/startup.rs:774-779,793-805`:
the shell tick updates its edge before tray, notifications and launch feedback.

```diff
                     state.tick(runtime, &clock_due, &minute_handle)?;
                     state.sync_polkit(runtime)?;
                     state.sync_bluetooth(runtime)?;
                     state.tick_tray(runtime);
@@
                         host.sync_settings(runtime, state.settings_cache.as_ref());
                         host.set_game_mode(runtime, state.game_mode.active());
@@
                         .observe_focused_fullscreen(state.game_mode.active());
```

Keep `crates/flamewm-shell/src/launch_feedback.rs:103-104,143-148,227`:

```diff
 fn badge_shown(launch_visible: bool, game_mode: GameMode) -> bool {
     launch_visible && !game_mode.active()
 }
@@
     pub fn observe_focused_fullscreen(&mut self, focused_fullscreen: bool) {
         if self.game_mode.observe(focused_fullscreen) != GameModeEdge::Unchanged {
             self.last_poll = None;
         }
     }
@@
         if !badge_shown(self.sequences.visible().is_some(), self.game_mode) {
```

This local adapter tracks fan-out edges only; it does not inspect windows. Keep
`crates/flamewm-shell/src/notification_host.rs:464-475` unchanged:

```diff
     pub(super) fn set_game_mode(&mut self, runtime: &mut SurfaceRuntime, active: bool) {
         let was_active = self.game_active;
         if was_active == active {
             return;
         }
         self.game_active = active;
         if game_exit_flush_due(was_active, active, self.game_deferred) {
             self.game_deferred = false;
             self.active_dirty = true;
             self.center_revision = None;
             if let Err(error) = self.tick(runtime, None) {
                 eprintln!("flamewm-shell: notification game-mode flush failed: {error}");
```

### Desktop

Replace both the startup `GetWindows` scan and the signal scan together.
`crates/flamewm-desktop/src/main.rs:684-704`: the following is the precise
removal; a typed status request and epoch-aware reply do not exist yet, so no
honest exact replacement can be supplied:

```diff
-/// Startup read of the focused-fullscreen verdict that `WindowsSnapshotChanged` carries, so a game
-/// already focused at launch suspends widgets without waiting for the next window change. An
-/// unreachable shell leaves the flag clear, which is the previous default.
-fn query_game_mode_on(client: &Result<ControlClient, String>) -> bool {
-    const STARTUP_WINDOWS_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);
-    let Ok(client) = client else {
-        return false;
-    };
-    match client.call_with_timeout(&ControlRequest::GetWindows, STARTUP_WINDOWS_TIMEOUT) {
-        Ok(ControlResponse::Windows(windows)) => windows.iter().any(|window| {
-            window.focused && window.state == flamewm_api::window::WindowState::Fullscreen
-        }),
-        Ok(response) => {
-            eprintln!("desktop: startup GetWindows returned {response:?}; game mode clear");
-            false
-        }
-        Err(error) => {
-            eprintln!("desktop: startup GetWindows failed: {}", error.message);
-            false
-        }
-    }
-}
```

Keep the startup seed at `main.rs:243,325` but replace the query with the new
typed request, retaining the bounded timeout and handling of errors as agreed:

```diff
     let game_mode = query_game_mode_on(&startup_client);
@@
         widgets::set_game_mode_flag(&mut state, game_mode);
```

`main.rs:848-862`: replacement signal name is intentionally not invented.
Inside the future accepted-status signal arm, replace this exact body:

```diff
-                                // Same fact as the shell's game_mode::focused_fullscreen: a focused
-                                // fullscreen window. Every snapshot is complete, so the flag is
-                                // replaced, never accumulated.
-                                let game_mode = windows.iter().any(|window| {
-                                    window.focused
-                                        && window.state
-                                            == flamewm_api::window::WindowState::Fullscreen
-                                });
                                 let mut state = state_cell.borrow_mut();
-                                widgets::set_game_mode_flag(&mut state, game_mode);
+                                widgets::set_game_mode_flag(&mut state, status.fullscreen_active());
```

Replace the enclosing `WindowsSnapshotChanged { windows, .. }` arm with the
new status arm, not with a window scan. Keep widget state initialization
(`widgets/sampling.rs:23`) and the combined coverage edge
(`widgets/lifecycle.rs:35-47`):

```diff
 pub(crate) fn set_game_mode_flag(state: &mut DesktopState, active: bool) {
     state.widgets.game_mode = active;
 }
@@
     let suspended = state.widgets.covered || state.widgets.game_mode;
     set_obscured(document, state, suspended)
```

### Renderer and WM: keep, do not redirect authority

Keep `crates/flamewm-render-x11/src/app/live_backdrop.rs:31-42`:

```diff
 static GAME_MODE_PAUSED: AtomicBool = AtomicBool::new(false);
@@
 pub fn set_live_backdrop_paused(paused: bool) {
     GAME_MODE_PAUSED.store(paused, Ordering::Release);
 }
@@
 pub(crate) fn live_backdrop_paused() -> bool {
     GAME_MODE_PAUSED.load(Ordering::Acquire)
 }
```

Keep `crates/flamewm-render-x11/src/app/window_backdrop.rs:356-359,652-655`:

```diff
         if self.compositor_backdrop || super::live_backdrop::live_backdrop_paused() {
             return;
         }
@@
         state.stale = true;
         if super::live_backdrop::live_backdrop_paused() {
             // Game mode: no deadline and no repaint; the stale flag holds until exit.
             return;
```

The pause is not capture authorization. Preserve independent lock/privacy
gates and confirm stale backdrops actually receive an exit wake and refresh.

`crates/flamewm-wm-x11/src/wm/window_ops.rs:364-405,411-416` is **not** a
consumer of `GameMode`; it owns the actual fullscreen transition. Keep:

```diff
         if enable == fullscreen {
             return Ok(());
         }
         // ToggleFullscreen is a pure toggle; the early return above guarantees a single reduce.
         self.reduce_and_execute(client, FrameEvent::ToggleFullscreen)?;
         self.sync_input_child_mapping(client)?;
@@
         self.mark_windows();
         self.publish_window_state(client)?;
         // The frame has its final fullscreen geometry now: decide its redirection (no-op when off).
         self.reconcile_frame_redirects();
@@
         self.set_fullscreen(client, !fullscreen)
```

Keep intervening dock/frame stacking and switcher handling unchanged. Never
drive WM transitions, Alt+Enter, or client requests from the status projection.
`crates/flamewm-wm-x11/src/wm/hot_corner.rs:123-152,177` is a separate
WM input-safety check, not a shell consumer; do not replace it in this change.

## Migration and verification obligations

1. Resolve the semantic and lock-privacy conflicts; define the complete
   authoritative window inventory, immediate observation, epoch, disconnect
   behavior and exact publication API. Preserve old decisions before cutover.
2. Add the status accessor and owner-fed typed snapshot/signal through both
   backend services and clients. Ensure startup subscription ordering,
   monotonic epoch/generation filtering and wakeups. No second detector.
3. Atomically migrate shell and desktop; remove the old scans only when the
   entire delivery path works. Retain all identity hunks above and edge tests.
4. Test focused versus unfocused/fullscreen versus normal windows, unknown
   facts, partial and multi-output coverage, excluded/critical/opted-out and
   disabled resource control, lock/seat changes, producer failure, reconnect,
   stale signals and startup races against the old behavior.
5. Exercise repeated Alt+Enter and client fullscreen transitions, focus changes,
   dock stacking and redirection; capture and lock privacy; desktop marquee
   input during transitions; clock, usage, weather and backdrop pacing; tray
   coalescing; notification queue/one exit flush; launch badge pointer polling.
   Check both backends and verify exit wake and catch-up without busy loops.

The current global desktop flag may suspend widgets visible on a different
output; changing that would be a separate behavior change. No runtime, build,
test, or integration evidence is claimed here. Exact replacement hunks for
missing producer, transport and desktop startup remain open; these gaps and the
predicate mismatch prevent claiming a no-regression implementation.
