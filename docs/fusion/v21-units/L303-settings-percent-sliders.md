V21-DONE
# L303 settings percent sliders

You MAY and MUST edit the real production files in the named crate, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-settings*/src/** (find with fd): settings that are 0..100 values render as native percent sliders with live value label and keyboard step; wire to the existing setting write path; no fake controls.

## Evidence

- Route: `flamewm-source-first`, `flamewm-semantic-modularization`,
  `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and
  `no-adhoc-scripts` loaded.
- Version script was read but not run because it invokes prohibited Python.
- `fd` was unavailable (`command not found`); file discovery used `rg --files`.
- Active path: `crates/flamewm-settings/src/sliders.rs` defines each slider's real key and
  bounds; `app_impl_1.rs` routes pointer and keyboard input through `SettingValue::Percent`
  and the existing coalesced writer; `app_impl_3.rs` projects preview, value and ARIA state.
  `ui/settings.html` binds each native slider action and value/fill/thumb nodes.
- Reference inspected: `.vendor/plasma-desktop/desktoppackage/contents/configuration/panelconfiguration/SliderHandle.qml`;
  local revision unavailable without git, SPDX `GPL-2.0-or-later`. It positions panel-configuration
  handles from panel geometry and is not a percent-settings slider precedent; no behavior was
  copied.

## Status

- Landed source changes: added native, keyboard-focusable sliders for window outline opacity,
  widget opacity, lock-screen blur/dimming, desktop selection/snap opacity and dock outline
  opacity; preserved each existing field-specific range (including 20..100, 0..80 and 0..60).
- Wired live label/fill/thumb and `aria-valuemin`, `aria-valuemax`, `aria-valuenow` and
  `aria-valuetext` projection to existing drag preview, coalesced write and final release paths.
- Files changed:
  - `crates/flamewm-settings/src/sliders.rs` — add field-keyed slider mappings and exact bounds.
  - `crates/flamewm-settings/src/app_impl_1.rs` — clarify and retain the common live-write path.
  - `crates/flamewm-settings/src/app_impl_3.rs` — project slider ARIA state and avoid duplicate
    dock-outline value projection.
  - `ui/settings.html` — use native slider tracks, labels and keyboard focus for percentage rows;
    correct the glass opacity note to the validated 4..100% range.
  - `docs/fusion/v21-units/L303-settings-percent-sliders.md` — record route evidence, status,
    residual scope and future acceptance observations.
- Blockers: none for source edits. No compilation or tests were allowed or run.
- Next worst issue: `surfaceSaturationPercent` is still a stepper but reaches 200%; it is outside
  this bounded 0..100 slider task and needs its own range/step decision.
- Future acceptance observations: verify pointer preview stays aligned with the final acknowledged
  value; keyboard arrows, PageUp/PageDown, Home and End honor each field's stated bounds; taskbar
  inheritance still prevents writes; screen readers report the current value and unit.
