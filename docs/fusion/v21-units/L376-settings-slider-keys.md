V21-OPEN
# L376 settings slider keyboard

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never discard error text/diagnostics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings/src/sliders.rs: percent sliders must respond to arrow/Home/End keys with aria-valuenow updates matching pointer drag; find key handling and add missing parts without changing existing tested strings.

## Status

Partial — source inspection found the requested behavior already wired; no production defect was identified.

Files changed:
- `docs/fusion/v21-units/L376-settings-slider-keys.md` — records findings and verification limits.

Blockers: none; there was no missing implementation to land. `V21-OPEN` remains because no useful production code was changed.

Functions inspected: `slider_key_target`, `stepped_slider_key_target`, `glass_slider_value`, `handle_key`'s focused-slider branches in `app_impl_1.rs`, `settle_slider_release`, and `sync_glass_slider` in `app_impl_3.rs`.

Next worst problems found: none within the assigned slider-key scope.

Future acceptance observations (not tests): focused percent sliders accept Left/Down/Right/Up, PageDown/PageUp, Home, and End; committed keyboard values flow through the same release settlement as pointer updates; `aria-valuenow` and `aria-valuetext` reflect the resulting value.

Verification: source-only inspection. No code was changed, compiled, or tested.
