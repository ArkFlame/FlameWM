V21-DONE
# L222-hunt-control-core

## Ownership
May edit crates/flamewm-control-core/src/mutations.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in control-core mutations.rs (queue coalescing, ack ordering, error paths). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
Routes loaded: `flamewm-source-first`, `flamewm-rust-systems`. In-repo source only; no `.vendor` corpus consulted.
- `crates/flamewm-api/src/system.rs:320` `BrightnessSnapshot.generation`, `:327` `BrightnessAction.generation`, `:428` `SystemSnapshot.brightness`.
- `crates/flamewm-platform/src/system.rs:308-325` brightness writes are documented as fenced by the current backlight generation.
- `crates/flamewm-control-dbus/src/mutation_queue.rs:39-78` stale-revision retry contract; `:136-169` worker pop/execute/push; `:380-418` reactor wake-fd registration.
- `crates/flamewm-desktop/src/main.rs:393-418` reactor drains results on the raw wake fd.
- `crates/flamewm-shell/src/control_actions.rs:267-320` result ids correlate pending acks.
- `crates/flamewm-audio-helper/src/main.rs:248-268` sibling coalescing keeps target+generation and only the latest value.

## Status
Landed: four source-confirmed defects fixed in `crates/flamewm-control-core/src/mutations.rs`. UNBUILT / UNTESTED (source-only checkout; no cargo/rustc/test run).

## Files changed
- `crates/flamewm-control-core/src/mutations.rs`: brightness generation fence on retry, explicit id exhaustion, wake-byte publication under the queue lock, atomic probe re-arm without a panic arm.

## Landed defects and fixes
- `retryable_system_action` (`mutations.rs:89-91`): `SetBrightness` now compares `BrightnessAction.generation` with `snapshot.brightness.generation`. Previously the `_ => true` arm (old line 94) replayed a brightness write against a rotated backlight provider. Failing input: `SetBrightness { percent: 80, generation: 3 }` retried after `snapshot.brightness.generation` moved to 4.
- `submit` (`mutations.rs:205-212`): id allocation no longer saturates at `u64::MAX` (`saturating_add(1).max(1)` handed out the same id forever). Failing input: the submission after id `u64::MAX`; duplicate ids break id-correlated acks (`control_actions.rs` pending lists match by id). Exhaustion is now an explicit `Busy`.
- `push_result` (`mutations.rs:270-282`): the wake byte is written while the result is still unpublished (inner lock held). Failing input: a drainer pops the result between the old unlock and `write_all`; it finds no byte, and the later byte is orphaned, leaving the wake fd readable with no result to drain (reactor spin).
- `wake_ready_probe` (`mutations.rs:326-356`): the reader lock is held across the re-arm so a concurrent drain cannot consume the byte between read and re-arm; the `unreachable!` panic arm is now an `InvalidData` error. Failing input: probe reads the only byte while another thread pops the result and drains.

## Blockers
None for the landed fixes. Nothing was compiled or tested; static review only.

## Next worst problems found
- `ControlMutationQueue::new` still `expect`s on socket creation (`mutations.rs:160-166`) outside tests; fixing needs a `new -> io::Result<Self>` contract change across `flamewm-control-dbus` and tests (hub change, not applied).
- `wait_for_result` (`mutations.rs:294-316`) ignores `closed`: after `close()` it waits until the timeout instead of returning `None`; an in-flight result may still arrive, so the contract needs a decision.
- `MutationLane::for_request` wildcard (`mutations.rs:60`) silently routes any future request variant to the Settings lane.
- `MutationDispatcher` ignores `push_result`'s error (`flamewm-control-dbus/src/mutation_queue.rs:162`); a failed wake write would be silent (unreachable at capacity 16).
- `wait_for_result` computes `Instant::now() + timeout` (`mutations.rs:296`), which panics on an overflowing timeout.

## Future acceptance observations (not tests)
- A stale-revision `SetBrightness` retry returns the original `StaleRevision` and increments the rejected-generation counter when the backlight generation moved.
- No orphan wake byte and no sustained wake-fd readability remain after draining results concurrently with publication.
- Concurrent probe+drain keeps one wake byte per queued result.
- Id exhaustion is rejected instead of reusing `u64::MAX`.
