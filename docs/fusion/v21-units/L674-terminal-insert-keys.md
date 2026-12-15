V21-DONE
# L674 terminal shift+insert paste

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits or rewording of existing text. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal keys.rs: verify Shift+Insert pastes and Ctrl+Insert copies; add missing mappings to the existing Shortcut::Paste/Copy.

## Evidence before edit
- `crates/flamewm-terminal/src/keys.rs:56-100`: `shortcut` lowercases key names, rejects Alt combinations, then matches Ctrl/Shift/key; it recognizes Ctrl+Shift+C/V but has no Insert bindings.
- `crates/flamewm-terminal/src/app/keyboard.rs:16-55, 257-275`: press events call `keys::shortcut` before terminal encoding and route existing `Shortcut::Copy`/`Paste` actions.
- `crates/flamewm-terminal/src/keys.rs:103-117`: `named_key` accepts Insert for child encoding, so missing shortcut match currently sends modified Insert to the child.
- `.vendor/cosmic-epoch/cosmic-term/src/shortcuts.rs:454-464`: local COSMIC source binds Shift+Insert to Paste; this is behavioral precedent only, not copied code. Revision/license were not established from available local metadata.

## Status
- Status: landed; Ctrl+Insert maps to `Shortcut::Copy`, Shift+Insert maps to `Shortcut::Paste`; Alt combinations remain passed through under existing policy.
- Files changed:
  - `crates/flamewm-terminal/src/keys.rs`: add exact-modifier Insert mappings using existing actions.
  - `docs/fusion/v21-units/L674-terminal-insert-keys.md`: record source evidence, implementation, blockers, and acceptance observations.
- Blockers: none for source implementation. Compilation and tests were prohibited. The version script was read but not executed because it invokes prohibited Python; vendor reference revision and license metadata were not established.
- Next worst problems found: none assessed beyond this narrowly scoped key-routing defect.
- Future acceptance observations: verify Ctrl+Insert invokes copy and Shift+Insert invokes paste through the existing clipboard behavior; verify unmodified, Ctrl+Shift, and Alt+Insert retain child-key behavior.
- Route skills loaded: `no-adhoc-scripts`, `flamewm-source-first`, `flamewm-rust-systems`.
