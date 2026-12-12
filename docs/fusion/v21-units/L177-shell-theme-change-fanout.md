V21-OPEN
# L177-shell-theme-change-fanout

## Ownership
May edit crates/flamewm-shell/src/app/**theme*.rs, settings snapshot handling. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new ProcessRequest/enum variant or fn you call MUST exist: grep for it and add it if missing. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Theme/accent snapshot change: recolour retained nodes in one pass, repaint each surface once; skip when colours equal.

## Evidence
