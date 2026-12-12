V21-DONE
# L143r2-task-manager-actions

## Ownership (EXTENDED)
May edit crates/flamewm-task-manager/src/app.rs with the Edit tool ONLY (small targeted edits; NEVER Write/overwrite/delete/move app.rs; a prior attempt deleted it). Also ui/task-manager/*. NEVER revert committed code.

## Mission
Process actions: End task sends TERM only after a confirm step; Force kill sends KILL after a separate confirm; refuse PID 1 and the task manager own PID; result line shows the real outcome; context menu closes on action. Inspect existing confirm/menu code first (confirm flag, menu_text) and extend it.

## Evidence

Source inspection (this checkout):

- `crates/flamewm-task-manager/src/app.rs`: `confirm: bool` plus one `menu_text` cache drove a single
  End task dialog; `tm.terminate` opened it and `tm.confirm-terminate` enqueued
  `ProcessRequest::Terminate`.
- `crates/flamewm-task-manager/src/lib.rs`: `ProcessRequest` had only `Nice` and `Terminate`; the
  executor reports its result string on the existing result line (`result_rx` -> `app.message`).
- `crates/flamewm-task-manager/src/model.rs`: `terminate_with` silently mapped PID 1 to
  "Process exited or PID changed" (`pid > 1` filter) and never checked the task manager's own PID.
- `crates/flamewm-task-manager/src/app.rs` `accept()`: when the selected process exits, selection
  moves to the nearest row, so an open confirmation could silently retarget another process.
- Reference scan: looked for a process-manager kill-confirm precedent in `.vendor/plasma-desktop`
  and `.vendor/plasma-workspace` (plasma-systemmonitor is not vendored); no relevant precedent was
  found and no external source was used. The design follows the existing app.rs dialog flow.

## Status

Partial: the UI, dialogs and identity binding are landed in `app.rs` and `ui/task-manager`; the
worker-side KILL signal and the authoritative PID protection need the shared change recorded in
`L143r2-task-manager-actions.hub.md`, which the parent owns. Nothing was compiled or tested.

## Files changed

- `crates/flamewm-task-manager/src/app.rs`: `Confirm` now carries the action and the `(pid, start)`
  identity it was opened for; separate End task / Force kill dialogs; PID 1 and own-PID refusal at
  ask and dispatch time; confirmation closes instead of retargeting after exit; menu cache keyed on
  the open confirmation; protected processes hide both signal rows; `MENU_HEIGHT` follows the added
  row.
- `ui/task-manager/task-manager.html`: Force kill context row and a second confirmation section
  (`confirm-kill`, action `tm.confirm-kill`).
- `docs/fusion/v21-units/L143r2-task-manager-actions.hub.md`: exact `lib.rs`/`model.rs` change for
  `ProcessRequest::Signal { force }`, KILL selection, worker-side PID 1/own-PID refusal and the
  compile-required test updates.
- `docs/fusion/v21-units/L143r2-task-manager-actions.md`: this record.

## Blockers

- `crates/flamewm-task-manager/src/lib.rs` and `model.rs` are outside this unit's ownership. Until
  the parent applies the hub request, `ProcessRequest::Signal` does not exist and the crate does not
  compile. This is the only blocker.

## Next worst problems found

- The worker loop sends process actions on the sampler thread; a blocking `renice` or signal can
  delay one sample. Acceptable now, but a separate bounded action worker would keep cadence fixed.
- `enqueue` reports a generic "Applying process action…" pending line; it could name the PID and
  signal for a more useful result line.
- Clicking a sort header or empty table area does not close an open context menu; only menu actions,
  wheel scroll and row clicks do.

## Future acceptance observations

- End task shows its own dialog and sends TERM only after confirmation; Force kill shows a
  different dialog and sends KILL only after its own confirmation.
- Selecting PID 1 or the task manager's own PID and asking to end it shows the refusal reason and
  opens no dialog; both context rows are hidden for those processes.
- Letting the confirmed process exit makes the dialog close instead of naming the neighbouring row,
  and Enter then does nothing.
- The result line shows the worker's real message ("SIGTERM sent to N", "SIGKILL sent to N", or the
  error) and the context menu closes when an action is chosen.
