V21-DONE
# L213-settings-sliders-ack

## Ownership
May edit crates/flamewm-settings/src/sliders.rs and app_impl_*.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Settings sliders: send value on release plus throttled drags, show pending state until ack, revert on error; cite file:line.

## Evidence

## Status: partial (earlier pass)

- No production code changed: the current implementation already has throttled drag writes, an unconditional trailing release write, preview retention while writes are pending, acknowledgement reconciliation, and rollback/resync on failure (`crates/flamewm-settings/src/app_impl_1.rs:324-420,423-487,492-590`).
- The worker owns its control connection, batches queued writes and returns each outcome to the UI thread (`crates/flamewm-settings/src/control.rs:129-199`); runtime starts it (`crates/flamewm-settings/src/runtime.rs:24`), and background polling applies replies (`crates/flamewm-settings/src/app_impl_1.rs:885-923`).
- Slider preview is projected on every motion while authoritative writes are coalesced; final release cannot be throttled (`crates/flamewm-settings/src/app_impl_1.rs:343-362,396-420,423-475`). Acknowledgements remove only exact key/value matches; failed writes refresh authoritative settings and surface the error (`crates/flamewm-settings/src/app_impl_1.rs:541-590`).
- Files changed: `docs/fusion/v21-units/L213-settings-sliders-ack.md` — records source findings and verification limits.
- Blockers: no source-confirmed defect in the assigned mechanism to repair. No runtime/build verification is permitted. `scripts/version` invokes Python, which is forbidden; workspace version was not executed. `.vendor/**` lookup returned no local reference files.
- Next worst source-confirmed problem: none established within this narrow assignment; verify the pending/rejection visuals in both backends during the future authorized mixer/settings acceptance pass.
- Future acceptance observations: drag visibly previews immediately; intermediate writes are coalesced; release sends the final value once; pending preview remains until the matching acknowledgement; rejected values restore authoritative state and show an error; external updates and stale acknowledgements do not leave pending state stuck.

## Status: landed (this pass)

- Landed two source-confirmed fixes in `crates/flamewm-settings/src/app_impl_1.rs`; nothing was compiled, formatted or run.
- `flush_drag_writes` now ends only on an `Idle` with `drag_pending` empty. The writer publishes `Idle` when its command queue drains, so an `Idle` from before the last queued drag write can arrive first; accepting it let a following synchronous write run on a stale revision and race the in-flight drag write, so one of the two changes then failed or reverted.
- Glass and animation-speed drags now compare against `desired_number`: the latest unacknowledged queued value wins over the cache. Dragging back to the cached value while a different value was queued previously looked "unchanged" and wrote nothing, so the older queued value later overrode the user's drag.
- Files changed: `crates/flamewm-settings/src/app_impl_1.rs` - stale-`Idle` flush barrier and queued-value comparison for drag motion/release; `docs/fusion/v21-units/L213-settings-sliders-ack.md` - this record.
- Blockers: none for the source changes. Compilation, formatting and runtime checks are not permitted in this checkout phase; `cargo` and `git` were not run. `scripts/version` invokes Python, which is forbidden, so the workspace version was not executed.
- Next worst problems found: `absorb_drag_reply` still performs a synchronous `refresh_settings` on the UI thread after a refused drag write, which can stall the window for the control-bus timeout; a focus-loss or cancelled drag still leaves `drag_write`/`drag_preview` set until the next non-drag action; a `Release` without slider text returns without clearing drag state.
- Future acceptance observations (not tests): drag a slider, release, then immediately click a toggle or commit a hotkey: both changes apply with no stale-revision error; step a slider, then drag it back to the cached value and release: the older queued value does not override the drag; a refused drag write restores the authoritative value and shows the error; rapid slider drags never leave a pending preview.
