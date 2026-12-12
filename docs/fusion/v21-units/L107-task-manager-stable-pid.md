V21-DONE
# L107-task-manager-stable-pid

## Ownership
Sole writer: crates/flamewm-task-manager/src (not app.rs accept() selection logic). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
Rows keyed by PID plus start time so a reused PID never inherits selection or scroll; sort ties break on PID; sampling updates mutate rows in place without reordering when the sort key is unchanged within hysteresis.

## Evidence

- `crates/flamewm-task-manager/src/model.rs`: `Process` carries `pid` and `/proc` start time;
  cached sampling already treats a changed start time as PID reuse.
- `crates/flamewm-task-manager/src/app.rs`: row, hover and selection identity use `(pid, start)`;
  the CPU comparator previously sorted every sample by raw CPU value.
- Reference scan: no local `.vendor` Plasma System Monitor/libksysguard source directory found;
  no external source was used.

## Status

Landed useful source change; unbuilt and untested as required by the source-only contract.

## Files changed

- `crates/flamewm-task-manager/src/app.rs`: latch CPU sort keys per PID/start identity and ignore
  sub-0.5-percentage-point fluctuations while preserving actual displayed CPU values.
- `docs/fusion/v21-units/L107-task-manager-stable-pid.md`: record evidence, implementation status,
  constraints and future acceptance observations.

## Blockers

- None for the authorized source-only work. Compilation and runtime behavior remain unverified.

## Next worst problems found

- When a selected process disappears, `Application::accept` falls back to the previous visible
  position; consider whether selection should instead clear to avoid surprising identity changes.
- Memory sorting still responds to every sampled RSS change without hysteresis.

## Future acceptance observations

- Observe ordering through small CPU fluctuations, larger changes, PID reuse, disappearance,
  descending/ascending CPU sort, and changed snapshots while selection and scroll are active.
- Confirm ordering remains PID-tied and the displayed CPU value remains the fresh sample value.
