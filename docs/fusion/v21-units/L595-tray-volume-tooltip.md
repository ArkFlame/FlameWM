V21-DONE
# L595 shell tray tooltip volume

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not add cross-cutting counters/generations across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/startup.rs: like the bell tooltip L761f51171 (projects title attribute on change), check the tray volume icon tooltip shows 'Volume N%' / 'Muted' updated on state change with a tracked last-projected value; implement if the title is static.

## Evidence before implementation

- `crates/flamewm-shell/src/startup.rs:801-823` projects the notification tooltip only when its state changes; no tray-volume tooltip projection exists in this startup tick.
- `crates/flamewm-shell/src/runtime.rs:64-74,94-103` establishes that the canonical audio snapshot is `system.audio`.
- `crates/flamewm-api/src/system.rs:344-355` defines the authoritative `AudioSnapshot` fields `volume_percent` and `muted`.
- `crates/flamewm-shell/src/projection/panel.rs:1356-1359` only projects tray-volume visibility/icon state, not its tooltip.

## Completion

- Status: landed, source-only and unverified.
- Files changed:
  - `crates/flamewm-shell/src/startup.rs`: projects the volume title from canonical audio state only when percent/mute state changes, retrying after document projection errors.
  - `docs/fusion/v21-units/L595-tray-volume-tooltip.md`: records source evidence, implementation status, and deferred acceptance.
- Blockers: build, tests, and runtime observation are prohibited by the handoff; no compilation or tests were run.
- Next worst problems found: none investigated beyond this bounded tooltip call path.
- Future acceptance observations: after authorization, adjust volume and toggle mute while observing each panel's tray title; verify percent/mute wording, state changes update the title, stable state does not repeatedly project, and projection failure retries on a later shell turn. Confirm first-frame title behavior on X11 and Wayland.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; followed the Rust/source-first route, with no architecture boundary change or new dependency.
- Commands/checks: read-only source search and reads only; no version script execution because its implementation invokes prohibited Python. No Git, build, test, or runtime command was run.
