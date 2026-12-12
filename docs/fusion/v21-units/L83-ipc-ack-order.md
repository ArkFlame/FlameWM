V21-OPEN
# L83-ipc-ack-order

## Ownership
Sole writer: crates/flamewm-control-core/src/{dispatch*.rs,coalesce*.rs} (new files allowed; not mutations.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
IPC G04: coalesce repeated state-only updates (not ordered actions) with trailing delivery and acks preserved; bound the queue; add the coalescing helper and wire the sender path that currently floods (find with rg for send loops in control-core/dbus).

## Handoff sections
9 (G04)

## Evidence

- `crates/flamewm-control-dbus/src/lib.rs:214-223` authorizes `DesktopMarqueeUpdate` per sender; lines 242-267 dispatches each request and builds its exact per-call reply. This is a repeated state-only path, but its sender is outside the assigned ownership.
- `crates/flamewm-control-core/src/lib.rs` defines the request and dispatcher; the only core queue is `mutations.rs`, explicitly excluded from this assignment. No dispatch/coalesce source files currently exist.
- No `.vendor` sources were available in the workspace lookup; no upstream precedent is claimed.

## Status

Partial: no production helper or caller wiring landed. The assigned core paths expose no queue/sender boundary to coalesce, and wiring the observed D-Bus sender requires editing `crates/flamewm-control-dbus/src/lib.rs`, outside the authorized scope. Adding an unused helper would not fix the flood or preserve per-submission replies.

Changed paths: this unit file records source evidence; `docs/fusion/v21-units/L83-ipc-ack-order.hub.md` requests the precise ownership extension and acknowledgement contract needed to proceed.

Blocker: authorize the D-Bus sender path (or provide an existing core dispatch/coalescing caller within scope) before implementing a complete fix.

Next worst problems: coalesce only queued marquee-update state, preserve each request's trailing reply/ack and all begin/end ordering, and define bounded overflow/backpressure without falsely acknowledging dropped work.

Future acceptance observations: source review should show bounded pending state, ordered begin/end around updates, every submitted update receiving its own truthful completion, sender ownership remaining enforced, and no coalescing of other ordered mutations. Nothing compiled or tested.
