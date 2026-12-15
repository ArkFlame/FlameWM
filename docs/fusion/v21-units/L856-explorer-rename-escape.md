V21-OPEN
# L856 explorer rename Escape

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, import, trait bound and caller; guard arithmetic; do not duplicate checks that already exist upstream in the same call chain (read the whole function first). No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). No signature changes, no rewording, no ui/*.html edits, no new fields needing cross-path sync, never touch flamewm-render-x11 or ui/shell/flamewm.css. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer inline rename: Escape cancels without applying, Enter applies; verify and fix only a real gap.

## Status: partial — no production change

- Changed paths: this unit ledger only; documented existing behavior, no code landed.
- Evidence: `crates/flamewm-explorer/src/app/input.rs`, `ExplorerApp::key` and full `key_inner` flow (lines 410-478; Escape cancels rename and clears `rename_target` at 456; Enter/Return sends the edit to `commit_edit` at 457-461). `crates/flamewm-explorer/src/app/editing.rs`, `commit_edit` and `commit_rename` (lines 14-39, 42-68; rename dispatch occurs only through commit and validates before worker/remote operation). No behavior gap found; don't duplicate cancellation or commit logic.
- Blockers: none for source inspection; no build, tests, runtime, or git commands permitted. `scripts/version` was not executed because it invokes Python, which is forbidden.
- Next worst problems found: no broader Explorer issue investigated within this unit; source scan did not establish another concrete rename defect.
- Future acceptance: in an authorized test phase, verify Escape leaves the filesystem unchanged and clears the inline edit/target; Enter and Return apply a valid changed name once; invalid names report an error without mutation; include remote rename and busy/error paths. Preserve context-menu-first Escape behavior.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and `no-adhoc-scripts`; read `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `.agents/PROTOCOL.md`, `docs/ARCHITECTURE.md`, and V21-HANDOFF sections 3–12. No reference precedent needed because no implementation was invented.
- Verification: source inspection only; nothing compiled or tested.
