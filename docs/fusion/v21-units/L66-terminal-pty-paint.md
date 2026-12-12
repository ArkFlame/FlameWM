V21-OPEN
# L66-terminal-pty-paint

## Ownership
crates/flamewm-terminal/** (L26 returned without code; this is the second attempt: be concrete).

## Mission
Open the PTY read loop and the paint path. Land: (1) bounded per-wake PTY drain with a pending-wake flag so a flood cannot starve input/paint, (2) dirty-row tracking so paint only reshapes changed rows, (3) skip paint (but still drain) when the tab/window is hidden. Edit the files; list exact symbols.

## Handoff sections
9 (P01-P03)

## Evidence
