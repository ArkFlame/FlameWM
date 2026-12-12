V21-OPEN
# L240-hunt-weather

## Ownership
May edit crates/flamewm-shell/src/weather_host.rs and weather_auto.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in weather host/auto (fetch freshness, error backoff, lookup cancellation, parse of provider JSON). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
