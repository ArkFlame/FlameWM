V21-DONE
# L672 finder ctrl+backspace word delete

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits or rewording of existing text. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: verify Ctrl+Backspace deletes previous word (Command::DeleteWord exists on Ctrl+W); add the Ctrl+Backspace mapping to the same command if missing in keys.rs.

## Evidence before edit
- `crates/flamewm-finder/src/keys.rs:92-96`: Backspace is mapped unconditionally, while `DeleteWord` only maps Ctrl+W; this causes Ctrl+Backspace to select ordinary Backspace.
- `crates/flamewm-finder/src/input.rs:118-138`: `Backspace` removes one character; `DeleteWord` removes trailing whitespace and preceding word.
- Reference: `.vendor/icewm-git/man/icewm.pod:646-648` documents Ctrl+Backspace as deleting the previous word. Vendor revision/license not established; no implementation copied.

## Status
- Status: landed (source-only; uncompiled and untested).
- `crates/flamewm-finder/src/keys.rs`: route Ctrl+Backspace without Shift/Alt to the existing `Command::DeleteWord`; preserve plain Backspace behavior.
- Blockers: none for source change. No new tests written or run per brief.
- Next worst problems found: none investigated beyond the assigned Ctrl+Backspace path.
- Future acceptance observations: verify Ctrl+Backspace deletes the previous word, plain Backspace deletes one character, and Ctrl+W continues deleting the previous word.
