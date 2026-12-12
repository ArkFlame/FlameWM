V21-OPEN
# L108-terminal-wake-idle

## Ownership
Sole writer: crates/flamewm-terminal/src/wake.rs and pty.rs read loop. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, say exactly why with file:line and pick the next worst item in scope.

## Mission
Terminal idle: no timer or poll wake when the PTY is quiet and the window unfocused/occluded; cursor blink stops when unfocused. Audit and gate; list each wake source.

## Evidence
