V21-OPEN
# L11-hover-surfaces

## Ownership
Hover/focus/selection grammar for every non-taskbar surface: dock, notifications, quick-controls popovers, tray menus, tooltips, Explorer rows, terminal tabs, task manager rows, context menus (find under crates/flamewm-shell, flamewm-explorer row hit paths excluded if L09 is editing: re-read before edit). Read what L04 landed (docs/fusion/v21-units/L04-taskbar-hover.md) and REUSE its HoverKey/semantic-hover contract; do not fork it.

## Mission
Apply the same contract everywhere: one hover target per surface, same target zero work, enter atomically clears previous, leave/tab-switch/filter/close/relayout/recycle clear transient highlight, old+new padded rect repaint only, stationary re-hit after layout change, hover fill separate from keyboard focus-visible and persistent selection, tooltip dwell separate. Remove duplicate hover paths found.

## Handoff sections
3, 8, 11 (U08, H10)

## Evidence
