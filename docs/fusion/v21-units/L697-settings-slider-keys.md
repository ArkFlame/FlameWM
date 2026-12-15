V21-OPEN
# L697 settings slider keyboard step

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings: verify focused sliders respond to Left/Right (step) and Home/End; add missing via existing setter with clamp.

## Evidence
- Route: `flamewm-source-first` and `flamewm-rust-systems`; source-only constraints followed.
- `crates/flamewm-settings/src/app_impl_1.rs:734-738` defines `handle_key_event`; lines 806-813 select the focused glass slider, display-scale slider, and animation slider.
- `crates/flamewm-settings/src/app_impl_1.rs:815-849` handles focused display-scale Left/Right and Home/End via `stepped_slider_key_target` and `set_shell_scale`.
- `crates/flamewm-settings/src/app_impl_1.rs:851-873` handles focused glass sliders on key release via `slider_key_target`, checks the current value, and applies changed targets through `apply_setting`.
- `crates/flamewm-settings/src/sliders.rs:147-187` already provides the clamped keyboard target; Left/Right and Home/End are explicitly mapped. Existing helper cases are at lines 277-300.
- `crates/flamewm-settings/src/app_impl_1.rs:479-489` re-settles after slider writes, including failures.
- The requested behavior is already present in current source; no production defect was found, so no production file was changed.

## Status
Partial — requested keyboard behavior already exists; useful source change not landed, therefore `V21-OPEN` remains.

Files changed:
- `docs/fusion/v21-units/L697-settings-slider-keys.md` — records live-source evidence, outcome, and follow-up.

Blockers: none identified. Source-only brief prohibits build/test verification.

Next worst problem found: none established within this narrowly scoped key-handling path.

Future acceptance observations: with explicit authorization, verify focused glass, display-scale, and animation sliders respond to Left/Right and Home/End; boundary values remain clamped, unrelated/unfocused controls retain their navigation behavior, and rejected writes clear preview state and display the error.
