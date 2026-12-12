V21-OPEN
# L233-hunt-integrations-bluez

## Ownership
May edit crates/flamewm-integrations-linux/src/** bluez/bluetooth files only (find with rg -l bluez). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in the BlueZ integration (device states, pairing agent replies, adapter power, signal handling). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
