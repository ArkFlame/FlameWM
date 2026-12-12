V21-OPEN
# L215-hunt-explorer-navigation

## Ownership
May edit crates/flamewm-explorer/src/app/navigation.rs and address_bar.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in explorer navigation.rs and address_bar.rs (history, path normalisation, back/forward). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Do not report that things already work; keep reading until you have three.

## Evidence
