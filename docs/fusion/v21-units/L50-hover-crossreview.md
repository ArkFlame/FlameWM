V21-OPEN
# L50-hover-crossreview

## Ownership
flamewm-shell event_router hover + taskbar/status hover code (read-only first; edit only genuine gaps; L11/L04 landed earlier; re-read).

## Mission
Independent cross-review of the taskbar bottom-right hover path: trace pointer enter/motion/leave -> hovered target id -> state/projection -> paint -> damage, from CURRENT source. Prove or fix: same-target zero work, old+new padded damage, no timer dwell on ordinary hover (drag dwell 1000ms must stay), trailing latest state. Make the edit for each real gap you find.

## Handoff sections
8 (H01-H04, H08)

## Evidence
