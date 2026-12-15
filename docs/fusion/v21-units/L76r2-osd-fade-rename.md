V21-DONE
# L76r2-osd-fade-rename

## Ownership
Sole writer: crates/flamewm-shell/src/osd.rs (plus callers' one-line wiring in crates/flamewm-shell/src/app/timers.rs and runtime/dispatch.rs if a rename event must reach it). Re-read before each edit.

## Mission (narrowed; no opacity API exists, do not invent one)
Only the rename refresh: while the workspace OSD card is visible (`workspace_card` true), a workspace rename event must recompute the label and repaint the same retained surface without restarting the hold deadline. Steps: (1) rg for where the workspace card label is built in osd.rs and where workspace-switch events call into OsdController; (2) add `OsdController::workspace_renamed(&mut self, id, new_name, runtime, settings)` that no-ops unless the visible card shows that workspace id, else re-projects text only; (3) wire it from the existing workspace-rename handler (rg `rename` in flamewm-shell/src). Then edit this file's Status: replace V21-OPEN with V21-DONE, list files, state that the Fade-opacity ramp is dropped because the shell has no per-surface opacity API (evidence: grep of osd.rs/notification_host.rs found only backdrop percent setters).

## Status: landed

- `crates/flamewm-shell/src/osd.rs` — track the displayed workspace index/label and refresh only its text on a matching rename, without changing the hold deadline.
- `crates/flamewm-shell/src/app/timers.rs` — route workspace-domain snapshot changes to the OSD rename refresh using the active index/name.
- Fade-opacity ramp dropped: source inspection of `osd.rs` and `notification_host.rs` found only backdrop percent setters, not a per-surface opacity API.

## Blockers

- The current shell exposes workspace changes as `ChangedDomains::workspaces`, with `active_index` and a names vector; no distinct workspace-rename event/handler was found. The refresh is therefore wired to that existing workspace-change path and no-ops for unchanged text.
- No local `.vendor` reference files were available through the repository reference glob; no upstream mechanism was consulted.
- Nothing was compiled or tested, as required by the source-only contract.

## Next worst problems found

- Fade-opacity animation remains unimplemented because the shell has no per-surface opacity API; do not approximate it with backdrop opacity.

## Future acceptance observations (not tests)

- Rename the currently displayed workspace and observe text refresh on the same surface with the original hide deadline intact.
- Rename a non-displayed workspace and observe no OSD document mutation or redraw.
- Confirm an unchanged workspace name causes no document mutation; observe the card still hides at its existing deadline.

## Source-only re-review

- `crates/flamewm-shell/src/osd.rs` — confirmed `workspace_renamed` guards on visible card and workspace identity, skips unchanged labels, updates only `osd-workspace`, redraws the existing surface, and does not alter the deadline.
- `crates/flamewm-shell/src/app/timers.rs` — confirmed workspace-domain changes route the current active index/name through that guard.
- Existing implementation already satisfies this unit; no production source edit was needed. Fade-opacity remains dropped because no per-surface opacity API is present in the inspected OSD path.
- Route evidence: `flamewm-source-first`, `no-adhoc-scripts`, `lean-code`; source-only restrictions honored. No tests authored or run; nothing compiled or tested.
