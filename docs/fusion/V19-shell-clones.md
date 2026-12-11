# V19 shell snapshot clones (source-only, UNBUILT, UNTESTED)

## Files changed (owned)

- `crates/flamewm-shell/src/runtime/dispatch.rs`: the `start.toggle` and `start.category.*`
  arms of `dispatch_with_interaction` move `output` and `interaction` instead of cloning them.
  Neither value is read after the match, and each arm runs at most once, so behavior is unchanged.

Reviewed with no change needed (already borrow or Rc based):

- `runtime/state.rs`: `ShellRuntime.snapshot` is `Rc<ShellSnapshot>`. Writers use `Rc::make_mut`,
  and `snapshot_rc()` is a refcount bump. Each signal arm compares before it copies.
- `app/control.rs`: `select_control_target` and `project_overflow_menu` borrow `self.shell.snapshot()`.
  Only the scalar generation and revision values are copied out.
- `app/panels.rs`: `refresh_dynamic` borrows for the drift check and takes an `Rc` only on the resync path.
- `app/ipc.rs`: `network_secret_request` borrows. The one `applications.clone()` is in
  `apply_bus_bootstrap`, a rare degraded-start path, and is left as is.
- `app/popups.rs`: clones are `PopupTarget` and lease values, not snapshots.

## Mechanism

Owned files hold snapshots behind `Rc` or borrow them. The only per-reprojection whole-`SystemSnapshot`
copy is in a foreign file (see below), so no owned file could remove it alone.

## Apply-path guards (generation/revision before projecting)

| Path | Guard |
| --- | --- |
| `state.rs` windows / workspaces / panels / displays / system signals | Full value equality before `make_mut` and dirty flag. No path is revision-only. |
| `quick_controls/host/tick.rs` `apply_system_snapshot` | Revision first, equality only when revision matches. |
| `quick_controls/host/tick.rs` `system_reprojection_needed` | Per-domain equality. |
| `app/settings.rs` `apply_settings_snapshot` | `snapshot_needs_apply`: rejects older revision and equal content. |
| `state.rs` `apply_bootstrap`, `ipc.rs` `apply_bus_bootstrap` | Unconditional replace, intentional. Marks every domain dirty. |

A revision-only shortcut in `state.rs` would change behavior (a revision bump with equal content would
now project), so equality stays. Behavior-identical was the requirement.

## Foreign-file edits needed for the main win (not made)

1. `crates/flamewm-shell/src/quick_controls/host/projection.rs:25`: `project_snapshot` builds a
   `ShellSnapshot` with `system: snapshot.system.clone()`. This is the full `SystemSnapshot` copy on every
   reprojection. Called from `tick.rs:133` and `open_request.rs:26`. Fix needs `ShellSnapshot.system` to
   become `Rc<SystemSnapshot>` or `project_*` to take `&SystemSnapshot`.
2. `crates/flamewm-shell/src/runtime.rs:65`: `ShellSnapshot` definition, needed for item 1.
3. `crates/flamewm-shell/src/runtime/tests.rs:282,306,317` and
   `quick_controls/host/tests.rs:31`: constructors and clones that must follow item 2.
4. `crates/flamewm-shell/src/runtime/state.rs` window arm: `clone_from` copies the window list out of a
   borrowed `ControlSignal`. Removing it needs the signal payload to be `Arc` (`flamewm-control-wire`).

Not read in detail: `crates/flamewm-shell/src/control_actions.rs:331` (`snapshot.clone()`).

## Rc<SystemSnapshot> change: STOPPED before editing (not applied)

Task: make `ShellSnapshot.system` an `Rc<SystemSnapshot>`. The instruction says to stop if any site sits in
a file outside the owned set. Sites found by `rg -n "\.system\b|system:"` over `crates/flamewm-shell/src`
include such files, so no code was edited.

Type facts read from source:
- `runtime.rs:65-73`: `ShellSnapshot` derives `Debug, Clone, PartialEq, Eq`. `Rc<SystemSnapshot>` keeps all four
  derives if `SystemSnapshot` implements them, which the current derive already requires.
- `runtime.rs:93` (`Default`) and `runtime.rs:136` (`load_within`, `system: bootstrap.system`) construct the field
  and need `Rc::new(...)`.
- `quick_controls/host/projection.rs:25`: `system: snapshot.system.clone()` becomes an `Rc` clone only if the
  `QuickControlSnapshot.system` field is also `Rc`. Otherwise it needs `Rc::new(snapshot.system.clone())`, which
  still copies and would not remove the cost. The `QuickControlSnapshot` definition was not located in this pass.
- Cross-thread use: not verified. `ShellSnapshot` is inside `Rc<ShellSnapshot>` in `runtime/state.rs`, so it is
  already single-thread. `Rc` is therefore valid there, and `Arc` is not needed for that path. Any `Send` bound on
  a type that holds the field would need checking before the change.

Sites that would break outside the owned set (mutation through `Rc` needs `Rc::make_mut`, and reads like
`&snapshot.system` coerce but direct field assignment does not):
- `crates/flamewm-shell/src/async_projection/panel.rs:470-521, 619-660, 790-812`: `snapshot.system.* = ...` writes.
- `crates/flamewm-shell/src/projection/media.rs:124-222`: `snapshot.system.media.* = ...` writes.
- `crates/flamewm-shell/src/projection/panel/template_tests.rs:629-685`: `snapshot.system.power = ...` writes.
- `crates/flamewm-shell/src/runtime/tests.rs:317`: `runtime.snapshot().system.clone()` yields `Rc`, not
  `SystemSnapshot`, so any later use as a value changes type.
- `crates/flamewm-shell/src/event_router/route.rs:116-210` and `projection/panel.rs` (read-only): coercion covers
  `&snapshot.system` args, but `.system` followed by a method that takes `self` by value needs checking.

Owned-file sites that would change (not yet edited): `quick_controls/host/tests.rs:31-34, 129, 541` and
`quick_controls/host/projection.rs:25`, plus `runtime.rs` and `runtime/state.rs` constructors.

Next step for whoever owns the foreign files: apply `Rc::make_mut` at each mutation listed above, then
change `runtime.rs` and `quick_controls/host/projection.rs` in one pass.

## Risks

- Nothing built or tested (source-only task). The `dispatch.rs` edit is checked only by reading:
  `output` and `interaction` are not used after the match.
- No gate run, no commit.
