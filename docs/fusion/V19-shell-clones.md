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

## Risks

- Nothing built or tested (source-only task). The `dispatch.rs` edit is checked only by reading:
  `output` and `interaction` are not used after the match.
- No gate run, no commit.
