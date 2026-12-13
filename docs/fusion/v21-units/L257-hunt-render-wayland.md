V21-DONE
# L257-hunt-render-wayland

## Ownership
May edit crates/flamewm-wm-wayland/src/ files not named resource_*. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in Wayland WM input/focus paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence
- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, and `lean-code` loaded. Architecture assigns Wayland session authority to `crates/flamewm-wm-wayland` (`docs/ARCHITECTURE.md` §8); project version `0.2.48` from `Cargo.toml`.
- Handoff sections 3–12 read; source paths inspected: `state/focus.rs`, `input/pointer.rs`, `input/keyboard.rs`, `input/buttons.rs`, `input/capture.rs`, `input/hit_cache.rs`, and focus/layer call sites in `handlers.rs`.
- `.vendor` search found no pertinent Wayland input/focus implementation to cite; the matching hits were unrelated Cosmic settings/key declarations and libdrm pointer documentation. No precedent claimed.
- Three confirmed focus-path defects and repairs:
  1. `state/focus.rs:48-54`: a focused `Exclusive` layer changed from Top/Overlay to Bottom/Background was retained, although it no longer qualifies to grab keyboard focus. That left keyboard focus stuck on a non-grabbing layer after commit. Release in this transition; failing input: commit changing the held layer’s role to Bottom or Background while retaining `Exclusive`.
  2. `state/focus.rs:368-373`: `focus_hover` changed `focused` without ending the departed window’s temporary mode lease, unlike `set_focus`. A focus-follows-mouse crossing away from a leased window therefore left its lease active. Release with `FocusLost`; failing input: move pointer from leased window A onto B with focus-follows-mouse enabled.
  3. `state/focus.rs:368-373`: `focus_hover` did not clear swallowed-key state on a focus transition, unlike `set_focus`. If a consumed key’s release is lost while focus follows the pointer, its stale entry can consume the next fresh press of that key. Clear swallows on owner change; failing input: consume key on A, lose release, hover-focus B, then press same key anew.
- Static self-review: all added calls are existing `State` methods / enum variants (`forget_swallowed_keys`, `release_mode_lease`, `EndReason::FocusLost`, `grabs_keyboard`). No test/build/check command was permitted or run; changes are uncompiled and untested.

## Completion
- Status: landed (source-only; unverified).
- Files:
  - `crates/flamewm-wm-wayland/src/state/focus.rs` — release invalid exclusive-layer focus and reconcile focus-hover departure state.
  - `docs/fusion/v21-units/L257-hunt-render-wayland.md` — record source evidence, routed skills, defects, and verification limits.
- Blockers: none for source edits; compilation and runtime behavior remain unverified under the handoff ban.
- Next worst problems: statically inspect pointer implicit-grab and capture teardown transitions, then investigate blocked stationary-cursor refocus work.
- Future acceptance observations (not tests): changing a focused exclusive layer out of Top/Overlay returns keyboard focus to the prior eligible owner; focus-hover departure restores any mode lease; lost releases do not make a future fresh key press disappear. Validate later in the explicitly authorized runtime phase.

## Evidence
