V21-OPEN
# L32-x11-ipc-reactor

## Ownership
crates/flamewm-wm-x11/src/{wm,runtime}/**, flamewm-control-*, flamewm-reactor (re-read; L24 edits renderer paths, L30 edits exclusions hooks in runtime/settings.rs).

## Mission
X11 request batching and cached immutable property reads, event-order and bounded fairness without losing XDND wake/releases, IPC/state coalescing with trailing delivery (never coalesce ordered actions), remove duplicate subscriptions, cap queues/drains, no busy retries.

## Handoff sections
9, 11 (G04, G06)

## Evidence
