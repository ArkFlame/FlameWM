V21-OPEN
# L825 pipewire reconnect backoff

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol, trait bound and import exists, and guard every arithmetic. No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). Do NOT change signatures/return types of any fn, rewrite working code paths, tested comparators, constants, existing key semantics; do NOT edit ui/*.html pinned by the render-compiler; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-pipewire: verify reconnect after a daemon loss uses a delay not a busy loop; if no delay, add a fixed 1s wait using the existing thread/timer primitive.

## Evidence

- `crates/flamewm-pipewire/src/lib.rs:1-13` states the crate only encodes/decodes bytes; the Unix-socket handshake and stream state machine do not exist.
- `crates/flamewm-screenshot/src/screencast/stream.rs:4-8,61-82` establishes production wiring is `NoConnection`; `create` immediately returns `NoConnection`, and `destroy` is empty.
- `crates/flamewm-screenshot/src/screencast.rs:646-652` defines a stream-owner seam, not a PipeWire connection/reconnect owner.
- Workspace search found no production PipeWire connection or reconnect loop. Thus there is no daemon-loss retry path in which to add the requested wait; inventing a timer or changing the deliberately fail-closed stand-in would not fix reconnect behavior.

## Result

Status: partial (no safe production reconnect path exists to modify).
Files changed:
- `docs/fusion/v21-units/L825-pipewire-reconnect.md` — records source evidence and the blocker.
Blockers: `flamewm-pipewire` is a protocol codec only, and the screenshot stream backend is deliberately `NoConnection`; no production client or daemon reconnect loop exists.
Next worst problem found: implement a real PipeWire connection owner and wire it into the screencast stream backend; daemon-loss recovery/backoff then has a real lifecycle owner.
Future acceptance observations: after that owner exists, verify daemon loss enters a retry-wait state for at least one second, repeated loss does not spin, recovery reconnects, and teardown or stale connection events cannot revive a closed stream.
