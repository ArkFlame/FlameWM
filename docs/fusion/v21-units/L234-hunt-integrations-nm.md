V21-OPEN
# L234-hunt-integrations-nm

## Ownership
May edit crates/flamewm-integrations-linux/src/** NetworkManager files only (find with rg -l NetworkManager). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in the NetworkManager integration (secret agent, connection activation, state mapping). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
