V21-DONE
# L105-explorer-scroll-incremental

## Ownership
Sole writer: crates/flamewm-explorer/src/app/projection.rs and scroll code. MUST reuse existing flamewm_explorer::row_slot_index (lib.rs:67); add NO new slot helper. Re-read before each edit; land code, wire callers, never stop for permission or API discovery.

## Mission
On scroll by N rows, rewrite only the slots whose item index changed (the entering rows) and shift retained slot keys; skip unchanged slots.

## Evidence

## Completion

- Status: landed; incremental row projection is implemented. Verification was forbidden by the task constraints.
- Changed paths:
  - `crates/flamewm-explorer/src/app/projection.rs` — retain compatible window identity across scrolls, shift slot caches, and skip retained row-content projection.
  - `docs/fusion/v21-units/L105-explorer-scroll-incremental.md` — record scope, limitations, and future acceptance observations.
- Blockers: compilation and all checks/tests were forbidden; source-level review only.
- Reference: local `.vendor` search found no applicable Explorer reference; no vendor code or precedent was used.
- Next worst source-confirmed problems: none established in this bounded scroll projection review; thumb retention across small scrolls and remote-list behavior remain unverified.
- Future acceptance observations (not tests): positive and negative N-row scrolls rewrite entering slots only and preserve retained slot contents/cache identity; shifts of a full slot window and boundary/empty windows fall back correctly; selection, theme, listing, and layout changes still refresh affected rows. Nothing was compiled or tested.
