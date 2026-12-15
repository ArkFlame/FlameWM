V21-DONE
# L524 finder ctrl-u clear

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder: if Ctrl+U clears the whole query (readline convention) is unbound, add Command::ClearQuery via set_query(String::new()); update exhaustive matches.

## Evidence
- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems` (required for Rust).
- Current source check: `keys::command` had Ctrl+I/Ctrl+G/Ctrl+W mappings but no Ctrl+U; `Finder::key` had no clear-query command. `Command` is matched exhaustively in `input.rs`.
- Reference search: `.vendor` search for `Ctrl+U`, `ctrl.?u`, and `ClearQuery` did not surface a finder precedent; no reference behavior was copied.

## Status
- Landed: Ctrl+U maps to `Command::ClearQuery` only without Shift/Alt; overlay filtering remains authoritative; the input handler clears through `set_query(String::new())` and exits navigation mode.
- Files changed:
  - `crates/flamewm-finder/src/keys.rs` — define and map Ctrl+U.
  - `crates/flamewm-finder/src/input.rs` — handle clear-query through the existing setter.
  - `docs/fusion/v21-units/L524-finder-ctrl-u.md` — record evidence and completion.
- Blockers: none.
- Next worst source-confirmed problems found: none assessed beyond this bounded key-path review.
- Future acceptance observations: Ctrl+U clears a populated query and refreshes results; empty-query Ctrl+U remains harmless; Ctrl+Shift+U and Ctrl+Alt+U do not clear; modal overlays keep existing command allowlists.
- Verification: source-only inspection; nothing compiled or tested, as required.
