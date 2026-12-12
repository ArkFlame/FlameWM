V21-OPEN
# L229-hunt-notification-host

## Ownership
May edit the notification host/center rust files under crates/flamewm-shell/src (find with rg -l notification). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in notification centre logic (grouping, dismiss, expiry, mute). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
