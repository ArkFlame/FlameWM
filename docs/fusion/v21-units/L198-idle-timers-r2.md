V21-OPEN
# L198-idle-timers-r2

## Ownership
EXTENDED: may edit crates/flamewm-render-x11/src/**, crates/flamewm-reactor/src/**. Prior L191 returned no code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Find every fixed-interval timer or poll timeout in the reactor loops (rg 'Duration::from_millis|timeout'); gate each on pending work so an idle session blocks indefinitely; edit and cite file:line.

## Evidence
