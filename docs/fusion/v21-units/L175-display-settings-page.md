V21-DONE
# L175-display-settings-page

## Ownership
May edit crates/flamewm-settings/src/** display page code after re-reading. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Settings Displays page: show per-output cards with resolution/refresh/scale; apply with confirm-revert timer; no polling.

## Evidence

No new upstream reference was consulted for this slice; the display arrangement references already cited in `display_layout.rs` remain the precedents.

## Status

Landed, source-only. Nothing was compiled, tested, linted or run in this pass.

## Files changed

- `crates/flamewm-settings/src/app_impl_2.rs`: per-output card summary now shows resolution, refresh rate when the current mode is known, and shell scale percent.
- `crates/flamewm-settings/src/labels.rs`: one compact refresh-rate formatter shared by mode slots and output cards (`60 Hz`, `59.94 Hz`).
- `crates/flamewm-settings/src/app_impl_3.rs`: scale slider publishes `aria-valuenow`/`aria-valuetext`, marks itself disabled when no output is selected, and derives thumb travel from the authoritative scale bounds with clamping.

## Blockers

None. The source-only phase forbids build, test, clippy and runtime checks, so the changes are statically reviewed only.

## Next worst problems found

- `display-selected-resolution` still shows only `W x H`; refresh is visible on the card and mode slots but not in that row.
- `pending_arrangement` can survive the WM's 15 s timeout until the next display action, after which `Keep` fails at the WM; the stale value clears on the next mode/rotation/primary action.
- `display-confirm-note` is static and mentions resolution/refresh revert even when the pending transaction is an arrangement or rotation.

## Future acceptance observations

- With two or more outputs, each card reads `W × H · R Hz · S%`; a 60 Hz mode reads `60 Hz` and a 59.94 Hz mode reads `59.94 Hz`.
- Dragging the scale slider updates the visible percent and the track's `aria-valuenow`; without a selected output the track reports `aria-disabled=true` and no meaningful percent.
- A mode change still raises the Keep/Revert row and reverts after the WM deadline without Settings polling.
