V21-DONE
# L134-dbus-signal-coalesce

## Ownership
May edit crates/flamewm-control-dbus/src/lib.rs (publish path only; keep committed marquee coalescing). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Coalesce bursts of identical-revision snapshot signals per drain: emit only the last of each signal kind per pump drain.

## Evidence

- Loaded routes: `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`; required route for FlameWM source work plus Rust and source-only tooling constraints.
- Current source: `crates/flamewm-control-dbus/src/lib.rs:84-149` handled incoming bus messages and published each generated signal immediately, while `:513-645` tracked already-published state. `handle_call` creates settings snapshot/change pairs and weather snapshots at `:307-325`. `ControlSignal` snapshot variants are defined in `crates/flamewm-control-wire/src/signal.rs:17-85`.
- Reference-first search: `rg -n "L134|dbus signal|snapshot signals" .vendor` found no applicable implementation reference; no vendor code or license was used.
- Constraints: build, test, runtime, Python, Git, and install commands are forbidden. `scripts/version` itself invokes Python, so workspace version was not evaluated. `docs/ARCHITECTURE_EXCEPTIONS.toml` exceeded the permitted Read limit; no dependency edge or architecture exception was changed.

## Completion

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-control-dbus/src/lib.rs` — buffers snapshot payload signals during one `on_ready` drain, replacing an earlier pending signal of the same variant with the latest, then publishes the survivors after the drain; non-snapshot signals remain immediate.
  - `docs/fusion/v21-units/L134-dbus-signal-coalesce.md` — recorded evidence, constraints, completion, and future acceptance observations.
- Blockers: none for the assigned implementation; compile and runtime behavior remain unverified under the source-only mandate.
- Next worst source-confirmed problem: `ControlServer::emit_signal` at `crates/flamewm-control-dbus/src/lib.rs:170-181` publishes directly outside the `on_ready` drain. Determine from its callers whether successive emitted snapshot states warrant a separate batching boundary; do not defer visible state cadence.
- Future acceptance observations (not tests): a single pump drain containing repeated snapshots of one kind must write only the final snapshot for that kind; distinct snapshot kinds must each be delivered; ordered/non-snapshot signals must not be dropped; failed writes must leave the existing published-state cache retryable; subscriber owner changes must continue to clear that cache.
