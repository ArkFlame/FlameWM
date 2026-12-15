V21-DONE
# L481 finder ctrl-enter reveal

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Docs-only is a failure when the gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: keys::command maps modified Enter to no command. Add Ctrl+Enter = reveal the selected file result in Explorer. Add the Command variant in keys.rs, handle it in input.rs next to the existing Enter/open path, and reuse the existing launcher facade that opens a path (rg how Enter opens an entry; reveal = open the PARENT directory with Explorer, or the existing select-in-parent mechanism if Explorer has one: rg select_path or reveal in flamewm-explorer). Only for file/folder entries; app and action rows ignore it. Update every exhaustive match on the Command enum.

## Evidence

- `crates/flamewm-finder/src/state.rs`: `open_selected(true)` resolves an indexed entry to its parent directory and opens it via the finder path opener; `activate_selected` only opens this way for `Item::Entry`.
- `crates/flamewm-finder/src/keys.rs` and `input.rs`: existing `Reveal` was Shift+Enter; new `RevealInExplorer` is wired into the key command and input dispatch. No select-in-parent API was found in current source.
- `.vendor` search found no applicable Finder/Explorer reveal precedent; no vendor code was used.
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, `no-adhoc-scripts`. Contract sections 3–12 reviewed; source-only constraints followed.

## Delivery

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-finder/src/keys.rs` — recognize Ctrl+Enter as a distinct reveal command while preserving Shift+Enter.
  - `crates/flamewm-finder/src/input.rs` — route the new command through the existing file reveal path.
  - `docs/fusion/v21-units/L481-finder-ctrl-enter-reveal.md` — record source evidence and delivery.
- Blockers: none identified.
- Next worst source-confirmed problems: none assessed outside this assigned hot path.
- Future acceptance observations: Ctrl+Enter on a file/folder opens its parent in Explorer; app/action rows do nothing; Enter and Shift+Enter retain existing behavior; verify on supported runtime targets.

Parent note: Shift+Enter already maps to Command::Reveal (keys.rs:58); Ctrl+Enter reveal was redundant and reverted.
