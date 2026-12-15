V21-OPEN
# L795 settings percent sliders

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. A feature that is fully wired end to end, up to ~120 changed lines across at most 3 files. Do NOT change signatures/return types of shared fns, tested comparators, constants, existing key semantics; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant sections first. Write file:line evidence of the missing piece BEFORE editing. If after max 10 files the piece exists already, record that and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Handoff section 7: percent sliders. Verify settings numeric slider rows (opacity, scale, volume) show a percent label that updates while dragging; wire any row missing the label from the existing slider value.

## Evidence

- `crates/flamewm-settings/src/app_impl_1.rs:367-408`: live glass-slider Motion updates `drag_preview` and calls `sync_glass_slider` on every sample.
- `crates/flamewm-settings/src/app_impl_3.rs:217-255`: `sync_glass_slider` writes the row's value label and ARIA value from the same current value; percent fields use `%`, while `glassBlurPx` correctly uses `px`.
- `crates/flamewm-settings/src/sliders.rs:17-137`: opacity sliders are registered with their actual keys, ranges, and label slugs; blur is not mislabeled as a percentage.
- `crates/flamewm-settings/src/app_impl_3.rs:127-164`: display-scale synchronization writes `display-scale-value` as `{value}%`, including preview values supplied by its drag caller.
- `crates/flamewm-settings/src/app_impl_1.rs:148-152,302` and `crates/flamewm-settings/src/app_impl_2.rs:1221-1238`: display-scale events route through the live synchronization function.
- No settings volume slider is present in `GLASS_SLIDERS`; the audio popup's volume display is outside settings. No missing label or broken preview path was found in the inspected scope.
- Reference read: `FLAMEWM_V0.0.21_UI_REFERENCE.html:4` uses percentage outputs for range controls; no implementation behavior was inferred from its illustrative styling.

## Status

Status: partial (no production defect found; left `V21-OPEN` as required).

Files changed:
- `docs/fusion/v21-units/L795-settings-percent-labels.md` — records source evidence and defers validation.

Blockers: source-only restriction prohibits execution; labels and drag behavior were checked statically only.

Next worst problems found: none in this bounded label task; investigate any reported stale label with a concrete row/key and current runtime reproduction.

Future acceptance observations (not tests): during opacity drag, the visible percent label tracks the thumb through Motion and settles to the acknowledged setting on Release; display scale likewise shows the preview percent. Confirm actual volume controls belong to Settings before adding a duplicate settings row.
