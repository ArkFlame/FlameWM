V21-DONE
# L564 explorer address bar completion

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings. Write the exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no real gap exists, record exactly what you read and leave V21-OPEN. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: if the path edit box supports Tab completion of the next path segment using directory listing, verify; if missing, implement with std::fs::read_dir in the existing jobs/aux pool (never on the UI thread), only for local paths.

## Evidence
- `crates/flamewm-explorer/src/app/address_bar.rs:28-46` implements prefix completion from the active tab's loaded listing (directories only); it does no filesystem I/O and only accepts the active directory as parent.
- `crates/flamewm-explorer/src/app/input.rs:415-438` sends typed path characters to `complete_from_listing`, but has no Tab case in the edit-key match. Tab currently falls through without completing.
- `crates/flamewm-explorer/src/app/input.rs:441-450` handles Tab only after the edit branch, for modal dialog focus. Thus path edit cannot invoke completion with Tab.
- Current loaded listing means this path does not perform synchronous filesystem access; no `.vendor` precedent was located in the bounded search. The source-only cap is six files; no further source traversal was needed to establish the missing Tab dispatch.

## Completion
- Status: partial. Path-edit Tab now invokes the existing listing-backed completion.
- Files changed:
  - `crates/flamewm-explorer/src/app/input.rs` — dispatch Tab from path editing to existing completion.
  - `docs/fusion/v21-units/L564-explorer-path-tab-completion.md` — record evidence and outcome.
- Blockers: completion still only matches directories in the active tab's loaded listing and only when the typed parent equals the active directory; no arbitrary-directory `read_dir` request was added. Never does filesystem I/O on the UI thread. Builds/tests were prohibited and not run.
- Next worst problems found: arbitrary local parent paths cannot be completed until a cancellable request/result is integrated with the existing worker lifecycle.
- Future acceptance observations: in path edit, Tab should complete a matching directory from the active listing and select the suffix; verify empty prefixes, no match, non-active parents, remote paths, and rapid navigation/result staleness. Later authorized runtime verification should observe no UI-thread filesystem work.
