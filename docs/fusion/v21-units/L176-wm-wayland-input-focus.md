V21-OPEN
# L176-wm-wayland-input-focus

## Ownership
May edit crates/flamewm-wm-wayland/src/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new ProcessRequest/enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wayland focus: pointer enter/leave and keyboard focus changes send exactly one enter/leave per surface; no repeated focus on same surface; cite file:line.

## Evidence

- Version: workspace `0.2.48` (`Cargo.toml:6`); source-only restrictions prohibit running
  `scripts/version` because it invokes Python.
- Route loaded: `flamewm-source-first`, `flamewm-semantic-modularization`,
  `flamewm-rust-systems`, and `flamewm-reference-mining`.
- Keyboard focus is already deduplicated at the protocol boundary: `input/capture.rs:591-604`
  compares current focus before running focus-change handling; `state/focus.rs:249-309` carries
  previous vs. requested model focus and only runs transition cleanup when they differ.
  Smithay's `KeyboardInnerHandle::set_focus` (`.vendor/smithay-master/src/input/keyboard/mod.rs:1728-1759`)
  emits enter/leave only when the focus differs. This vendor snapshot reports Smithay 0.7.0,
  MIT (`.vendor/smithay-master/Cargo.toml:1-8`); exact source revision is not available from
  permitted read-only tools.
- Pointer focus and motion use one delivery path: `input/pointer.rs:822-862` snapshots old
  surface, syncs constraints before motion, and suppresses only identical surface/location/origin
  at `:846-850`; real target changes still reach Smithay via `pointer.motion` at `:852-861`.
  Stationary-pointer target resolution is wired through `:766-773` and refocuses after scene
  changes at `:779-816`. Smithay's pointer target dispatch (`.vendor/smithay-master/src/wayland/seat/pointer.rs:267-283`)
  sends enter on target entry and leave on exit.
- Conclusion: no source-confirmed duplicate enter/leave defect remains in the assigned mechanism;
  adding another guard would duplicate Smithay/current-owner protections and risk suppressing
  necessary focus resynchronization. No production source change made.

## Status

Partial — the assigned behavior is already implemented in current source; the source-only
restriction prevented runtime confirmation, so useful new code was not landed and `V21-OPEN`
remains unchanged.

## Files changed

- `docs/fusion/v21-units/L176-wm-wayland-input-focus.md` — recorded source and reference evidence,
  outcome, blocker, and deferred acceptance observations.

## Blockers

- Native Wayland runtime verification is explicitly prohibited in this assignment. Static evidence
  cannot establish actual client-visible event counts.
- Vendor source revision identity could not be obtained without prohibited Git commands; only its
  local version and license are recorded.

## Next worst problems found

- No worse source-confirmed duplicate-focus defect identified within this unit. Revisit any
  client-visible duplicate event report against fresh runtime traces before changing the existing
  focus machinery.

## Future acceptance observations (not tests)

- Observe repeated focus requests to the already-focused surface and verify no extra keyboard
  enter/leave reaches the client.
- Observe pointer target transitions, repeated stationary resolutions, and same-surface movement;
  verify exactly one leave/enter per real transition and no transition events for unchanged targets.
- Repeat across layer focus, lock focus, XWayland focus, surface map/unmap, and pointer stationary
  refocus; confirm focus/capture ownership still reconciles.
