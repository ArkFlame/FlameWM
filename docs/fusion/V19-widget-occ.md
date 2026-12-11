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

## Gap: game mode is not visible to the desktop

Game mode covers fullscreen-focused windows. Fullscreen covers the desktop, so X11 Visibility normally
fires too. Game mode without a covering window (for example a fullscreen window that does not fully obscure
the desktop, or an unmapped desktop) still lets widget timers run. The protocol field needed:

- Field: `desktop_suspended: bool` (or `game_mode: bool`) in the shell to desktop state snapshot,
  set from `GameModeState::active()`.
- The desktop then folds it into `widgets::set_obscured` (or a parallel `suspended` flag checked by `arm`).
- Not implemented: no existing WM or shell to desktop message carries it, and inventing one is out of scope.

## Not changed

- The media fd is still registered while covered and is drained to keep the level-triggered bus quiet
  (`lifecycle.rs` poll path). That is a reactor fd event, not a timer, but it still wakes the process.
  Removing the fd registration while covered is a possible follow-up.

Verification: source-only, not built or run (per task rules).
