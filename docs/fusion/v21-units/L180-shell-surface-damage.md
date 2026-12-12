V21-OPEN
# L180-shell-surface-damage

## Ownership
May edit crates/flamewm-shell/src/app/render*.rs, surface damage code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Shell surfaces: ensure every present passes exact damage rects; no full-surface damage for single-widget changes; cite file:line of any full damage and fix.

## Evidence
