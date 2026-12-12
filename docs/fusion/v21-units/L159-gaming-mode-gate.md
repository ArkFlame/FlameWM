V21-DONE
# L159-gaming-mode-gate

## Ownership
May edit crates/flamewm-wm-x11/src/**, flamewm-shell gaming/fullscreen detection. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Gaming/fullscreen: shell and widgets pause repaint/timers while a fullscreen app is focused; resume with one repaint on exit.

## Evidence
Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-x11-window-manager`, `flamewm-performance-proof`; `no-adhoc-scripts` and `lean-code` also loaded.

- `crates/flamewm-shell/src/app/timers.rs:180-204`: game-mode edge resets `clock_settings_key`; the same tick detects the reset and rearms the clock.
- `crates/flamewm-shell/src/app/timers.rs:377-399`: clock rearming previously retained a minute wake during game mode, producing needless wakeups and clock projections while the shell is intended to pause.
- `crates/flamewm-shell/src/app/timers.rs:311-315,408-465`: weather/usage schedulers already pause deadlines in game mode, establishing the intended timer policy.
- No `.vendor` reference used; the change follows existing FlameWM game-mode scheduler policy and does not rely on an external precedent.

## Result
Status: landed (source-only; unverified).

Files changed:
- `crates/flamewm-shell/src/app/timers.rs` — disarm the clock deadline during game mode; edge-triggered key rearm projects current time after exit.
- `docs/fusion/v21-units/L159-gaming-mode-gate.md` — record evidence, delivery status, and future observations.

Blockers: Builds, tests, runtime launches, and profiling are prohibited by the task contract; behavior remains statically reviewed only.

Next worst source-confirmed problems: broader shell tick still executes `refresh_dynamic`, `project_settings`, dock/OSD/switcher/bounce and notification tick paths during game mode; inspect whether each performs avoidable repaint or timer work before changing it. Dock fullscreen state is output-wide (`app/dock.rs:591-594`) while general game mode is focused-window-wide (`app/timers.rs:180-189`); confirm the intended multi-output policy before unifying.

Future acceptance observations (not tests): enter fullscreen while seconds display is enabled and verify no clock deadline/wakeup or projection while game mode is active; exit fullscreen and verify one immediate fresh clock projection followed by normal cadence, including suspend/time-zone/settings changes and multiple outputs.
