# V19 W-OCC: desktop widget visibility awareness

## How the desktop learns coverage today

- The only coverage signal reaching the desktop process is `UiControllerEvent::Visibility { obscured }`.
  On X11 it is mapped from the X server's VisibilityNotify (`crates/flamewm-ui-x11/src/lib.rs`, `event.x > 0.5`).
  The X server reports FullyObscured for a window covered by maximized or fullscreen windows; the WM does not send it.
- `crates/flamewm-desktop/src/main.rs` routes it to `widgets::set_obscured`, which is the single gate.
- Game mode (`crates/flamewm-shell/src/game_mode.rs`, `focused_fullscreen`) is shell-internal. The desktop process
  never receives it: `rg -i game crates/flamewm-desktop/src` returns nothing.

## Mechanism in the desktop (current tree)

- `set_obscured` Suspend clears `due`, `sample_due` and sets the widget `WakeDeadline` to None.
- `WidgetState::arm` returns with all deadlines None while `obscured`.
- `poll` returns before any sampler or media work while `obscured`.
- `sync_widgets` (`widgets/render.rs`) returns before any write while `obscured` and never stores the sync key.
- Resume (`set_obscured` Resume) clears the sync key, samples once, re-arms from `Instant::now()` and syncs once.
  A deadline computed before the cover cannot survive, because arm recomputes both deadlines from scratch.
- Change in this unit: `refresh_after_change` (widget actions, e.g. an action arriving via control while covered)
  no longer runs a sampler read while `obscured`. arm and sync were already no-ops there.

## Game mode reaches the desktop (no new protocol field)

Game mode is `focused && state == Fullscreen` over the window snapshot. That snapshot already reaches the
desktop: `ControlSignal::WindowsSnapshotChanged { revision, windows: Vec<WindowSnapshot> }`
(`crates/flamewm-control-wire/src/signal.rs`), where `WindowSnapshot.focused` and `.state: WindowState`
are in `crates/flamewm-api/src/window.rs`. The desktop subscribes unscoped (`ControlSignalClient::connect`),
so it already receives the signal and previously dropped it in the `_ => {}` arm.

Mechanism (source-only, not built or run):

- `main.rs` signal handler: `WindowsSnapshotChanged` sets `widgets::set_game_mode_flag(state, any(focused && Fullscreen))`.
  Each snapshot is complete, so the flag is replaced.
- `main.rs` Visibility arm: `widgets::set_covered(document, state, obscured)` stores the raw X11 verdict.
- `widgets::apply_suspend_sources` (called on every flush turn, `main.rs`) sets the single `obscured` edge to
  `covered || game_mode`. `set_obscured` is edge-gated, so suspend runs once on entry and resume runs once on
  the turn both sources are clear. A covered desktop never resumes because game mode ended, and the reverse.
- Fields: `WidgetState.covered`, `WidgetState.game_mode` (`widgets/mod.rs`, initialized in `widgets/sampling.rs`).

Risks:

- The predicate is duplicated in the desktop (`flamewm-desktop` does not depend on `flamewm-shell`). It must
  match `flamewm-shell/src/game_mode.rs::focused_fullscreen`. A follow-up could move it into `flamewm-api`.
- Game mode is global (any focused fullscreen window), as in the shell. It is not scoped to the desktop's output.
- The flag is applied on the flush turn. If the flush closure does not run after a control signal with no UI
  event, the suspend is late by one turn. Verify with a real session.
- Download wake and marquee wake are still keyed on X11 coverage only (the Visibility arm). Game mode does not
  suspend them yet.

## Not changed

- The media fd is still registered while covered and is drained to keep the level-triggered bus quiet
  (`lifecycle.rs` poll path). That is a reactor fd event, not a timer, but it still wakes the process.
  Removing the fd registration while covered is a possible follow-up.

Verification: source-only, not built or run (per task rules).
