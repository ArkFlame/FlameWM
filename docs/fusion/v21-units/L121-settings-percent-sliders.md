V21-DONE
# L121-settings-percent-sliders

## Ownership
May edit crates/flamewm-settings/src/**, ui/settings.html. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Ensure every percent slider shows its value label, commits once on release, rolls back on failed write; cite file:line of each slider.

## Evidence

### Slider inventory (current source, 12 native range sliders)

Renderer side: a press on any node whose action starts with `range.`/`slider.` arms a
range drag (crates/flamewm-render-x11/src/app/events/event_loop.rs:993-1011); Motion and the
final Release carry the track percent 0..=100 as event text
(event_loop.rs:585-621 and end_primary_press event_loop.rs:155-192). Each slider's value pill,
fill and thumb are projected by the functions named below.

| Slider action | ui/settings.html | Range owner | Projection |
|---|---|---|---|
| slider.glass-opacity | :75 `glass-opacity-track`, `glass-opacity-value` | sliders.rs:19 | app_impl_3.rs:210 |
| slider.glass-blur | :75 `glass-blur-track`, `glass-blur-value` | sliders.rs:26 | app_impl_3.rs:210 |
| slider.taskbar-opacity | :75 `taskbar-opacity-track`, `taskbar-opacity-value` | sliders.rs:33 | app_impl_3.rs:210 |
| slider.surface-opacity | :75 `surface-opacity-track`, `surface-opacity-value` | sliders.rs:40 | app_impl_3.rs:210 |
| slider.surface-outline-opacity | :75 `surface-outline-opacity-track`, `surface-outline-opacity-value` | sliders.rs:47 | app_impl_3.rs:210 |
| slider.surface-blur | :75 `surface-blur-track`, `surface-blur-value` | sliders.rs:54 | app_impl_3.rs:210 |
| slider.dock-surface-opacity | :81 `dock-surface-opacity-track`, `dock-surface-opacity-value` | sliders.rs:61 | app_impl_3.rs:210 |
| slider.dock-surface-blur | :81 `dock-surface-blur-track`, `dock-surface-blur-value` | sliders.rs:68 | app_impl_3.rs:210 |
| slider.accent-opacity | :75 `accent-opacity-track`, `accent-opacity-value` | sliders.rs:75 | app_impl_3.rs:210 |
| slider.blue-light | :91 `blue-light-track`, `blue-light-value` | sliders.rs:82 | app_impl_3.rs:210 |
| slider.animation-speed | :76 `animation-speed-track`, `animation-speed-value` | sliders.rs:5 | app_impl_3.rs:180 |
| slider.display-scale | :91 `display-scale-track`, `display-scale-value` | sliders.rs:150 | app_impl_3.rs:127 |

All twelve tracks carry `data-action`, so all are Tab-focusable
(crates/flamewm-ui-document/src/focus.rs:13-15) and all twelve have a value pill in the same
`.slider-control` row (checked per slug against ui/settings.html). No markup change was needed.

### References
No `.vendor` source was consulted: the drag/release/ack mechanics come from the current
FlameWM source above, and the animation-speed bounds follow the existing motion policy
(crates/flamewm-api/src/motion.rs:9-13, whose precedent note cites KDE Plasma's
"Animation speed"). No upstream code was copied.

## Status
landed

## Files changed
- crates/flamewm-settings/src/sliders.rs - one stepped key-target function shared by glass,
  display scale and animation speed; speed bounds/default now come from `flamewm_api::motion`;
  animation track geometry aliases the shared glass track.
- crates/flamewm-settings/src/app_impl_1.rs - slider releases always re-project the
  authoritative value even when the write is refused (rollback); arrow keys now drive the
  animation-speed slider; display-scale keyboard intent is cleared on every press, gated while a
  text field owns the keyboard, and no longer shadows another focused slider; a failed resync
  after a rejected drag write is reported instead of dropped.
- crates/flamewm-settings/src/app_impl_3.rs - a drag projects only the dragged glass row
  (`sync_glass_slider`) instead of all ten; the display-scale pill no longer claims a fake 100%
  when no output is selected; animation speed always projects (documented default when the key
  is absent).
- ui/settings.html - unchanged: all twelve percent sliders already have value labels.

## Commands / checks
Read-only source inspection only (`rg`, Read). No cargo/rustc/git and no test authoring or
execution, per the shared-checkout and source-only rules. Nothing was compiled or tested.

## Blockers
None in scope. Shared hub changes were not needed.

## Next worst problems found
- `INTEGER_STEPPERS` still contains a `blue-light` stepper (tables.rs:168-174) with no
  `settings.blue-light.*` markup action; it re-projects the same `blue-light-value` pill
  (app_impl_3.rs:1010) that the slider owns. Harmless today because appearance projects last,
  but it is duplicate authority worth removing once the stepper row is confirmed unused.
- A pointer press does not move UI keyboard focus (focus is Tab-only,
  crates/flamewm-ui-x11/src/keyboard_focus.rs), so with the display-scale track Tab-focused,
  clicking another slider still leaves arrows routed to display scale. A real fix needs the
  pressed node id in `UiActionEvent` so the handler can move focus on press.
- Glass track geometry constants (GLASS_SLIDER_THUMB = 15, TRACK_HEIGHT = 6,
  THUMB_TOP = 0) do not match ui/settings.css (.slider-track height 15, .slider-thumb 14x14 at
  top .5, .slider-fill height 4 at top 5.5). Runtime paint evidence is needed before changing them.

## Future acceptance observations (not tests)
- Drag each of the twelve sliders: pill, fill and thumb follow every sample, and Release sends
  exactly one final SettingsTransaction.
- Force a write refusal (bus drop or invalid value): on release the row returns to the
  authoritative value and one inline error is shown.
- Tab to the animation-speed track: arrows/Home/End move it in 5-hundredths steps and each key
  writes once; PageUp/PageDown are accepted where the slider handles them.
- Rapid crossing between two sliders leaves no stale preview on the previous row.

