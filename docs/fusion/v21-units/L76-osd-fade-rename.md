V21-DONE
# L76-osd-fade-rename

## Ownership
Sole writer: crates/flamewm-shell/src/osd.rs (plus callers' one-line wiring in crates/flamewm-shell/src/app/timers.rs and runtime/dispatch.rs if a rename event must reach it). Re-read before each edit.

## Mission (narrowed; no opacity API exists, do not invent one)
Only the rename refresh: while the workspace OSD card is visible (`workspace_card` true), a workspace rename event must recompute the label and repaint the same retained surface without restarting the hold deadline. Steps: (1) rg for where the workspace card label is built in osd.rs and where workspace-switch events call into OsdController; (2) add `OsdController::workspace_renamed(&mut self, id, new_name, runtime, settings)` that no-ops unless the visible card shows that workspace id, else re-projects text only; (3) wire it from the existing workspace-rename handler (rg `rename` in flamewm-shell/src). Then edit this file's Status: replace V21-OPEN with V21-DONE, list files, state that the Fade-opacity ramp is dropped because the shell has no per-surface opacity API (evidence: grep of osd.rs/notification_host.rs found only backdrop percent setters).

## Evidence

- Current source already contains the requested rename refresh and caller wiring:
  `OsdController::update_workspace`/`workspace_renamed` in
  `crates/flamewm-shell/src/osd.rs`, called by `ShellRuntime::tick_osd` in
  `crates/flamewm-shell/src/app/timers.rs` when `changed.workspaces` is true.
- `workspace_renamed` guards both the visible-card flag and workspace identity, skips an unchanged
  label, mutates only `osd-workspace`, redraws the existing surface, and does not touch OSD state
  or its deadline. The caller supplies the active workspace's current name.
- `OsdState::expire` has a hold/fade timing stage, but no per-surface opacity ramp is implemented;
  the only OSD surface setting writes found are `set_popup_backdrop` opacity/blur percents. The
  requested opacity ramp is therefore dropped rather than inventing a surface API.
- No `.vendor` precedent was needed: this task verifies existing project-owned behavior rather
  than introducing a mechanism.

## Completion

- Status: landed (the requested production behavior and wiring were already present in the shared
  checkout; no production source edit was needed).
- Files changed:
  - `docs/fusion/v21-units/L76-osd-fade-rename.md` — records source evidence, outcome, limits, and
    future acceptance observations.
- Blockers: none for the requested source behavior. Compilation and runtime verification remain
  prohibited by the brief.
- Next worst problems found: none confirmed within this narrow rename-refresh scope. The existing
  OSD fade is deadline-only; opacity animation would require a supported per-surface opacity API.
- Future acceptance observations: while the workspace card is visible, rename the active workspace
  and verify its label updates on the same surface without moving the hide deadline; rename a
  different workspace and verify the visible card is unchanged; verify OSD expiry and reduced
  motion remain correct. No tests were added or run.
