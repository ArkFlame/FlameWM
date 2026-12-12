V21-DONE
# L32-x11-ipc-reactor

## Ownership
crates/flamewm-wm-x11/src/{wm,runtime}/**, flamewm-control-*, flamewm-reactor (re-read; L24 edits renderer paths, L30 edits exclusions hooks in runtime/settings.rs).

## Mission
X11 request batching and cached immutable property reads, event-order and bounded fairness without losing XDND wake/releases, IPC/state coalescing with trailing delivery (never coalesce ordered actions), remove duplicate subscriptions, cap queues/drains, no busy retries.

## Handoff sections
9, 11 (G04, G06)

## Evidence

- Route: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-x11-window-manager`, `flamewm-semantic-modularization`, and `no-adhoc-scripts`; current owner traced in `crates/flamewm-control-core/src/mutations.rs`.
- Source finding: result insertion writes one wake byte per result (`push_result`); `wake_ready_probe` consumes and restores exactly one; `try_recv_result` and `wait_for_result` each dequeue exactly one result. Previous `drain_wake_byte` read up to 64 bytes, consuming readiness for other queued results and permitting a reactor sleep with results still pending.
- Reference: none used; the defect and contract are proven by the active source path.

## Status

- Landed. `crates/flamewm-control-core/src/mutations.rs`: drain one wake byte per dequeued result, matching the one-result/one-wake invariant.
- Blockers: none for this source-only fix.
- Next worst problems found: none confirmed during this bounded trace; X11 WM request batching/cached property reads and reactor fairness require further source tracing.
- Future acceptance observations (not tests): enqueue multiple results before reactor dispatch; after each single result dequeue, readiness remains observable until all queued results are drained.
- Verification: static source inspection only. Nothing was compiled or tested, per the source-only contract.
