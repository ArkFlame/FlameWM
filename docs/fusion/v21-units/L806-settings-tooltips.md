V21-DONE
# L806 settings tooltips

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change (under ~50 changed lines, 2 files max). Do NOT change signatures/return types of shared fns (private ones too), tested comparators, constants, existing key semantics, error-arm lists in match statements you do not fully understand; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing and explain why the change is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-settings and ui/settings: icon-only buttons lacking a title attribute in the html template actually loaded; add short title text matching the button action.

## Evidence before edit
- `crates/flamewm-settings/src/view.rs:55` embeds `ui/settings.html` as the loaded document.
- `ui/settings.html:59` declares six icon-only accent swatches with matching `aria-label` values but no `title`, and an icon-only accent picker button without either label or title. The surrounding actions are `settings.accent.{black,white,red,blue,purple,teal}` and `settings.picker.open.accent`.
- `ui/settings.html:75,77,81` declares seven additional icon-only color-wheel buttons without `title`; their actions select surface, border, window outline, taskbar tint, lock background, dock surface, and dock outline colors. `ui/settings.html:75` also declares icon-only Circle/Square titlebar-style actions with accessible names but no `title`.
- `.vendor/plasma-desktop` search for color-related title text found no directly relevant precedent; no upstream behavior was inferred.
- Correctness: adding native `title` text matching each existing accessible label/action improves pointer discoverability without changing IDs, action routing, state, or the loaded template.

## Completion
- Status: landed.
- Files changed:
  - `ui/settings.html` — added concise titles to the icon-only accent swatches, color-wheel buttons, and Circle/Square titlebar-style buttons.
  - `docs/fusion/v21-units/L806-settings-tooltips.md` — recorded source evidence, implementation status, and deferred observations.
- Blockers: none for source changes; compilation and runtime verification were forbidden.
- Next worst issue found: color preset swatch buttons and individual color-picker cells have no title; if addressed, derive labels from the actual color value rather than inventing a static color name.
- Future acceptance observation: pointer hover exposes the action-specific title on each updated control without changing its existing action or visual state; confirm both supported backends in an authorized runtime phase.
- Verification: read-only `rg` checks confirmed the updated markup and existing loaded-template `include_str!`; no tests, builds, or runtime checks were run.
