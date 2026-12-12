V21-DONE
# L143-task-manager-actions

## Ownership
May edit crates/flamewm-task-manager/src/app.rs (preserve committed selection/sort/scroll code) and ui/task-manager/*. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Safe process actions: End task / Force kill ask confirmation, refuse PID 1 and the shell's own PID, show the result line; context menu closes on action.

## Evidence

Source inspection: `crates/flamewm-task-manager/src/app.rs` owns confirmation and UI dispatch;
`crates/flamewm-task-manager/src/lib.rs` owns `ProcessRequest` execution and worker results;
`crates/flamewm-task-manager/src/model.rs` owns PID/start-time validation and signaling.
No relevant vendor precedent was inspected; no code was landed. The hub request is recorded in
`L143-task-manager-actions.hub.md`.

## Final status

Partial: the required shared-hub change is documented, but no coherent production implementation
was landed. The earlier partial `app.rs` edits do not compile against the unchanged
`ProcessRequest::Terminate` contract and require restoration/review before any implementation.

Changed files: `docs/fusion/v21-units/L143-task-manager-actions.md` (status and evidence);
`docs/fusion/v21-units/L143-task-manager-actions.hub.md` (exact shared-path request).

Blocker: prior attempt deleted the owned `app.rs`; its full source cannot be restored using the
permitted read/edit tools and without git. Next worst issue: after restoration, implement the
confirmed force-kill UI and normal/forced action paths with the shared hub owner.

Future acceptance observations (not tests): normal End sends TERM only after confirmation; Force
kill sends KILL only after separate confirmation; PID 1 and the task manager's own PID are refused;
the existing result line reports the actual operation outcome; the context menu closes on action.
Nothing compiled or tested, per the source-only restriction.
