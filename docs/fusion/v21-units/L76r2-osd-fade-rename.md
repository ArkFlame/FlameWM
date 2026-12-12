V21-OPEN
# L76r2-osd-fade-rename

## Ownership
Sole writer: crates/flamewm-shell/src/osd.rs (plus callers' one-line wiring in crates/flamewm-shell/src/app/timers.rs and runtime/dispatch.rs if a rename event must reach it). Re-read before each edit.

## Mission (narrowed; no opacity API exists, do not invent one)
Only the rename refresh: while the workspace OSD card is visible (`workspace_card` true), a workspace rename event must recompute the label and repaint the same retained surface without restarting the hold deadline. Steps: (1) rg for where the workspace card label is built in osd.rs and where workspace-switch events call into OsdController; (2) add `OsdController::workspace_renamed(&mut self, id, new_name, runtime, settings)` that no-ops unless the visible card shows that workspace id, else re-projects text only; (3) wire it from the existing workspace-rename handler (rg `rename` in flamewm-shell/src). Then edit this file's Status: replace V21-OPEN with V21-DONE, list files, state that the Fade-opacity ramp is dropped because the shell has no per-surface opacity API (evidence: grep of osd.rs/notification_host.rs found only backdrop percent setters).

## Evidence
