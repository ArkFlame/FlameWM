# V20 GameMode consumer consolidation

Status: source-only proposal, not applied, built, or tested. Workspace version
0.2.47. Route: source-first, semantic modularization, Rust systems. The WM
owns window facts; `flamewm-api` owns the proposed pure policy; presentation
consumers own their existing local edge and deferred work.

## Decision and integration gate

Use the proposed immediate `ResourcePlan::fullscreen_active` in
`docs/fusion/V20-design-policy.md:233` and `:306-321`, not a search for a
`FullscreenBoost` unit in the plan. The latter is a resource classification:
an opt-out or an untouchable/shared unit can prevent the class even while the
fullscreen presentation fact is true. The projection is independent of
resource enablement and opt-out, but requires a known active seat, unlocked
session, known outputs, and a mapped, visible, focused, explicitly fullscreen
window covering a powered output (`V20-design-policy.md:275-287`). Unknown
facts yield false. This deliberately differs from the old focused/fullscreen
predicate; do not describe it as behavior-identical.

The V20 wiring scout calls the old mechanism separate; this proposal supersedes
that recommendation for the **decision**, retaining only the shell's edge
adapter. The policy proposal is not a current API: the current Rust tree has no
`resource_policy` module, `ResourcePlan`, or `PolicyStatus`. A class named
`FullscreenBoost` is not a substitute for the proposed boolean. Publish that
boolean as a typed, session-epoch and generation keyed status from the single
policy owner through control-core, wire, D-Bus and both WM services. Do not send
process identities or capture data to presentation clients. Existing window
snapshots do not contain enough facts to reconstruct this decision.

The owner must publish the immediate projection, not a debounced resource
class, including explicit false on lock, seat loss, output loss and service
teardown as appropriate; unlock requires a fresh snapshot. Reject stale epoch/generation updates; a new
epoch resets the sequence. Status delivery must wake the shell and desktop on
every changed value, including exit, even if the resource worker is unavailable
or settings are off. The fact producer must be independent of successful
resource actuation, and must include windows of unknown/untouchable units;
otherwise the proposed `apps.iter().flat_map(...)` loses presentation facts.
If the policy worker or control service cannot supply that guarantee, retain
the old edge until the new publication is ready; never run two detectors in
parallel as a fallback. On disconnect, explicitly clear the cached fact and
run the exit edge, resubscribe and obtain a fresh snapshot before accepting
signals for a new epoch. On startup subscribe before requesting the snapshot,
and apply only the newest generation, so a late reply cannot overwrite a newer
signal. Default clear when status is unavailable, as the desktop already does.

## Exhaustive existing edge inventory

Lines refer to current source, not future code. “Keep” means keep the local
consumer fed by the single new projection, not keep its detector.

| Location | Current behavior and disposition |
| --- | --- |
| `crates/flamewm-shell/src/game_mode.rs:9-46`, `lib.rs:13` | `GameMode` stores a bool and reports entered/exited/unchanged; `focused_fullscreen` detects any focused fullscreen window. Keep the public edge adapter/export and its tests, delete the detector and its detector-specific tests only after cutover. |
| `crates/flamewm-shell/src/app.rs:230,389` | Shell owns and initializes the adapter. Keep; feed published status, not window scans. |
| `crates/flamewm-shell/src/app/timers.rs:175-191` | Detects on each tick; on an edge invalidates clock settings and pauses/unpauses live backdrop. Replace only the input; preserve both edge effects. |
| `crates/flamewm-shell/src/app/timers.rs:310-313,390,417-420,446-462` | Suspends weather/usage ticks, removes seconds cadence, filters weather/usage, reprojection and retry deadlines. Keep all gates and catch-up on exit; unrelated wake sources stay live. |
| `crates/flamewm-shell/src/app/tray.rs:18-30`, `tray_host.rs:165-166,832` | Defers dirty tray projection and coalesces it until exit; menu opening occurs before the gate. Keep the gate and menu behavior. |
| `crates/flamewm-shell/src/app/usage.rs:290-295,338` | Suppresses usage probe while active/in flight and uses the mode-dependent probe period for scheduling. Keep both checks and completion handling; do not invent a new sampler. |
| `crates/flamewm-shell/src/startup.rs:795,805` | Passes shell state to notifications and launch feedback every turn. Keep this fan-out and order. |
| `crates/flamewm-shell/src/notification_host.rs:83-87,464-475,1011-1014` | Suppresses expiry, icon poll, projection and deadline publication; provider updates queue and a real exit flushes deferred work once. Keep; notification delivery is deferred, not discarded. |
| `crates/flamewm-shell/src/launch_feedback.rs:71,103-104,145-148,227` | A local edge adapter suppresses launch badge and associated pointer polling, invalidating the last poll on transition. Keep this adapter, fed by startup fan-out; it does not detect fullscreen itself. |
| `crates/flamewm-desktop/src/main.rs:243,325,687-704,849-862` | Startup `GetWindows` and each window signal independently scan focused/fullscreen and set the widget flag. Replace **both** with the published status snapshot/signal; preserve startup seeding, disconnect clearing, and ordering. |
| `crates/flamewm-desktop/src/widgets/mod.rs:242-248`, `sampling.rs:21-23`, `lifecycle.rs:36-47` | Initializes and combines `covered || game_mode`; edge suspends widget sampling/document synchronization and resumes only when both clear. Keep combination and coverage source; replace only the input. |
| `crates/flamewm-render-x11/src/app/live_backdrop.rs:31-42`, `window_backdrop.rs:357-358,653-655` | Process-local atomic receives shell edge; backdrop capture/refresh and deadline are gated, with stale work held for exit. Keep the atomic and gates, not another fullscreen check. |
| `crates/flamewm-wm-x11/src/wm/window_ops.rs:364-405,411-416` | Not a consumer of the shell edge: owns the actual fullscreen transition, dock/frame stacking, publication and redirect reconciliation. Keep unchanged; never drive WM transitions from policy status. |

`crates/flamewm-wm-x11/src/wm/hot_corner.rs:123-152,177` has its own
fullscreen check for hot-corner input, not a consumer of this shell edge.
Do not silently replace this WM-specific safety behavior with a resource
classification. It needs a separate ownership review; it is not a second
detector introduced by this consolidation.

## Exact local hunks for the integrator

These are unapplied source hunks. The first two use the **proposed** local
contract `self.shell.snapshot().policy_status.fullscreen_active`: integration
must actually add and maintain that typed field before applying them. It does
not exist today. Do not replace it with a guessed current API.

`crates/flamewm-shell/src/app/timers.rs:175-186`:

```diff
-        // Game mode: one decision per tick from the snapshot's focused/fullscreen facts. An edge
-        // forces one clock re-arm and repaint (seconds off while active, back on at exit).
+        // The policy status is the authoritative presentation fact.
         let game_edge = {
             let snapshot = self.shell.snapshot();
-            self.game_mode
-                .observe(flamewm_shell::game_mode::focused_fullscreen(
-                    snapshot.windows.iter().map(|window| {
-                        (
-                            window.focused,
-                            window.state == flamewm_api::window::WindowState::Fullscreen,
-                        )
-                    }),
-                ))
+            self.game_mode.observe(snapshot.policy_status.fullscreen_active)
         };
```

Leave the immediately following `game_edge` block unchanged. The status update
must itself wake this loop; a tick-only pull without a wake can strand exit
work.

`crates/flamewm-shell/src/game_mode.rs:1-5,21-27`:

```diff
-//! Game mode: one pure decision for "a fullscreen window holds focus".
-//!
-//! The shell feeds the decision from its own snapshot (the same `focused` and fullscreen facts
-//! the WM publishes on the control channel). The helper keeps only the last decision, so every
-//! consumer reads one answer and no second fullscreen detector exists.
+//! Presentation edge adapter for the authoritative fullscreen policy fact.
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
```

Update the test module import and remove only tests that call the removed
helper; retain the adapter edge tests. The `observe` argument name can remain
`focused_fullscreen`: it is now the published fact, not a detection function.

Desktop signal cutover, conditional on adding the indicated typed control
signal. This is a proposed wire shape, not a present variant; the receiver
must perform the epoch/generation filtering described above before this arm:

`crates/flamewm-desktop/src/main.rs:848-862`:

```diff
-                            flamewm_control_wire::ControlSignal::WindowsSnapshotChanged {
-                                windows,
+                            flamewm_control_wire::ControlSignal::PolicyStatusChanged {
+                                status,
                                 ..
                             } => {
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
+                                widgets::set_game_mode_flag(&mut state, status.fullscreen_active);
                             }
```

Startup must similarly replace the entire `query_game_mode_on` GetWindows
request with a typed status request/reply, retaining its timeout, logging,
clear-on-error behavior, and ordering against subscribed signals. Exact
compilable startup/transport hunks cannot be specified against today's source:
the request, reply, signal, epoch and snapshot field do not exist, and their
final API is still being written. Do not delete either old desktop scan until
that whole path and both backend publishers exist; cut over the shell and
desktop together. The proposed status signal above is an integration contract,
not evidence that those layers already provide it.

## No-regression obligations

* Alt+Enter and other client/WM fullscreen transitions remain owned by the
  WM; status is observation only. Verify repeated enter/exit, including
  focus changes and both backends, without changing stacking or redirection.
* Desktop marquee and input stay independent of widget sampling; verify
  selection while fullscreen transitions and covered-state changes occur.
* Notifications must queue throughout suppression, flush exactly once on a
  genuine exit, retain their existing expiry semantics and never lose a wake.
  Tray menus remain usable and pending projections coalesce.
* Backdrop pause is not a capture-privacy authority. Preserve the existing
  lock/privacy checks even when the projection goes false on lock, unknown
  state, or service loss; do not let status authorize capture or bypass them.
* Verify visible widgets on another output, partial coverage, opt-out,
  unknown visibility, disabled resource policy and service reconnection.
  The existing global widget game flag can suppress visible widgets on a
  different output; the new global boolean does not solve that. Per-output
  visibility-aware suspension is a required follow-up before claiming no
  regression for visible widgets; never create another fullscreen detector.
* Verify stale generation rejection, startup subscribe/read races, exit wake,
  clock re-arm, usage/weather catch-up, launch badge and stale backdrop
  refresh, along with existing edge tests. This document supplies no runtime
  or test evidence.
