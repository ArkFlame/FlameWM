V21-DONE
# L264-hunt-settings-sliders

## Ownership
May edit crates/flamewm-settings/src/sliders.rs (re-read). Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in settings slider math/keys. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

- `crates/flamewm-settings/src/sliders.rs:145-159`: `glass_slider_value` with `minimum=2`, `maximum=1`, and `"50"` reached `clamp` with reversed bounds and could panic. It now returns a range error.
- `crates/flamewm-settings/src/sliders.rs:153-157`: with `minimum=i64::MIN`, `maximum=i64::MAX`, and `"50"`, subtracting bounds overflowed before conversion to `f64`; it now widens before subtraction.
- `crates/flamewm-settings/src/sliders.rs:156-162`: `glass_slider_value` added the percent-scaled offset to `minimum as f64` before rounding. Above 2^53 the low bit of the offset is lost, so with `minimum=2^53`, `maximum=2^53+1`, and `"100"` the result was the minimum, not the maximum. It now rounds the offset alone and adds it in `i128` before clamping.
- `crates/flamewm-settings/src/app_impl_1.rs:787-790`: display-scale key dispatch excludes `PageUp`/`PageDown` even though `stepped_slider_key_target` supports them. This is outside this unit's owned paths, so it remains unfixed; parent integration would need to add either key to the accepted-key set.

## Completion

- Status: landed
- Files changed:
  - `crates/flamewm-settings/src/sliders.rs` — reject reversed range descriptors, prevent `i64` span overflow, and round the percent offset in `i128` so 100% reaches `maximum` at large magnitudes.
  - `docs/fusion/v21-units/L264-hunt-settings-sliders.md` — record evidence, blockers, and follow-up.
- Blockers: ownership excludes `app_impl_1.rs`, so the display-scale key dispatch cannot be fixed here. No tests may be authored or run under this brief.
- Next worst problems found: display-scale keyboard dispatch drops PageUp/PageDown despite helper support; `GLASS_STEP_KEYS` still maps `settings.dock-surface-opacity.*` and `settings.dock-surface-blur.*` although those dock rows are sliders, so the mappings are unreachable.
- Future acceptance observations: reversed bounds produce a normal error without panic; extreme valid bounds map without integer subtraction overflow; a narrow range at 2^53 maps 0% to the minimum and 100% to the maximum; display-scale PageUp/PageDown move by ten legal steps and clamp at endpoints.
