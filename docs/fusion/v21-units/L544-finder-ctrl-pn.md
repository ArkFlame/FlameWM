V21-DONE
# L544 finder ctrl-p ctrl-n navigate

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (do not touch const arrays whose length is pinned; no new Cargo deps; no startup-time connections; do not make error handling stricter; no bare printable-key bindings that can steal typing). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-finder/src/keys.rs: if Ctrl+P / Ctrl+N map to Up / Down like readline/fzf and are unbound, add them returning Command::Up / Down only when ctrl && !shift && !alt.

## Evidence and completion
- Route: `flamewm-source-first`, `flamewm-rust-systems`, and `lean-code` loaded. Inspected current `keys::command` and its caller `Finder::key`; Ctrl+P/N were unbound and Ctrl-modified unknown keys return `None`. Existing `Command::Up`/`Down` and overlay dispatch already handle the mapped commands.
- Vendor reference: no `.vendor` reference files were available; no precedent used.
- Status: landed.
- Files changed:
  - `crates/flamewm-finder/src/keys.rs` — map Ctrl+P/N to Up/Down only without Shift or Alt.
  - `docs/fusion/v21-units/L544-finder-ctrl-pn.md` — record evidence and completion.
- Blockers: none for the source change. Version command was not run because it invokes Python, which the brief prohibits.
- Next worst problems found: none assessed beyond this assigned key-binding gap.
- Future acceptance observations (not tests): Ctrl+P moves up and Ctrl+N moves down; adding Shift or Alt prevents these bindings; unmodified p/n remain text input.
- Verification: source inspection only. Nothing was compiled or tested, as required.
