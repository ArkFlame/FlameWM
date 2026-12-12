V21-OPEN
# L238-hunt-settings-app

## Ownership
May edit crates/flamewm-settings/src/app_impl_1.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in settings app_impl_1.rs (key handling, focus, navigation, hotkey capture). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
