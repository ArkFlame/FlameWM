V21-DONE
# L511 explorer alt-up parent

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders (rg tests first; do not touch const arrays whose length is pinned). When adding a variant rg EVERY exhaustive match and update it; every new field needs a real consumer. Place new key arms inside the right mode, never before modal checks. Before editing, verify the behavior is NOT already present (rg the key/feature); if present pick the next item. Docs-only is a failure when a gap is real: land code or name the exact blocker file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/app/input.rs: if Alt+Up (go to parent folder) is unbound, bind it to the existing parent-navigation fn used by Backspace/up button.

## Status
- Source-only change landed: Alt+Up calls the existing `Tab::up` navigation through `history_navigation`.
- Changed paths: `crates/flamewm-explorer/src/app/input.rs`; `docs/fusion/v21-units/L511-explorer-alt-up.md`.
- Reference evidence: `.vendor` search found no applicable Explorer shortcut precedent; existing active `Alt+Left`/`Alt+Right`, Backspace and `explorer.up` routes establish the local pattern and canonical owner.
- Checks: no build, test, run, or git commands, per task constraints.
- Blockers: none for source change; compilation/runtime behavior remain unverified.
- Next worst: `crates/flamewm-explorer/src/app/input.rs` key handling remains uncompiled/unexecuted.
- Future acceptance: verify Alt+Up navigates to the parent directory and modal/edit/chooser precedence remains intact.
