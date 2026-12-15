V21-OPEN
# L812 downloads-core retry and bound

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists, and guard every arithmetic (no usize underflow, no stale indices). No builds/tests/git. Smallest coherent change (under ~40 changed lines, 2 files max). Do NOT change signatures/return types of any fn, tested comparators, constants, existing key semantics; do NOT edit ui/*.html that the render-compiler pins by size; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits, rewording, or new cursor/state fields that other code paths must keep in sync. Write file:line evidence BEFORE editing and why it is correct. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-downloads-core: verify the finished-downloads history list is bounded and failed downloads keep an error string; add a const bound with drop-oldest on the existing Vec if unbounded.

## Evidence

- `crates/flamewm-downloads-core/src/lib.rs:1-3, 192-268, 324-377`: this crate implements download
  organizer classification, a notice latch, and filesystem moves; it has no finished-downloads
  history model or failed-download record.
- `crates/flamewm-desktop/src/downloads.rs:22-23, 165-197, 402-529, 573-613`: the related desktop
  code queues filesystem notes and tracks organizer candidates; its `Vec` is an event queue, not
  finished-download history. Dropping its oldest entries could lose create/finish/gone transitions,
  so applying the requested history bound here would be unsafe and would not retain errors.
- Search `rg -n -i "download.*(history|failed|error)|failed.*download|downloadhistory|download_history|Download.*(History|Failed|Error)" --glob '*.rs'`
  found no finished-download history owner. The remaining matches concern unrelated assistant,
  remote-filesystem, explorer, and organizer download paths.

## Status: partial

- Files changed: this unit file — recorded the source-path mismatch and why the organizer event
  queue cannot safely stand in for the requested history list.
- Blockers: the requested history list and failed-download record are not present in the named core
  crate or the related desktop organizer path; no safe production edit can implement this contract.
- Next worst problems found: none established within the requested finished-download history
  subsystem because its owner could not be located.
- Future acceptance observations (not tests): identify the actual finished-download history owner;
  verify its existing storage and failure-record flow; bound only completed history with oldest-first
  eviction while retaining the error string for failed entries.
- Source inspection covered `classify`, `is_candidate_name`, `move_into_category`,
  `Organizer::tick`, `Organizer::arm`, and `read_events`. No production code landed; leave
  `V21-OPEN`.
