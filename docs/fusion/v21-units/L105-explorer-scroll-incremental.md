V21-OPEN
# L105-explorer-scroll-incremental

## Ownership
Sole writer: crates/flamewm-explorer/src/app/projection.rs and scroll code. MUST reuse existing flamewm_explorer::row_slot_index (lib.rs:67); add NO new slot helper. Re-read before each edit; land code, wire callers, never stop for permission or API discovery.

## Mission
On scroll by N rows, rewrite only the slots whose item index changed (the entering rows) and shift retained slot keys; skip unchanged slots.

## Evidence

## Completion

- Status: partial; row-cache remapping and retained-slot skipping are implemented, but the projection still loops over all slots and writes position/visibility for retained rows. Verification was forbidden by the task constraints.
- Changed paths:
  - `crates/flamewm-explorer/src/app/projection.rs` — retain compatible window identity across scrolls, shift slot caches, and skip retained row-content projection.
  - `docs/fusion/v21-units/L105-explorer-scroll-incremental.md` — record scope, limitations, and future acceptance observations.
- Blockers: full avoidance of retained-slot DOM writes remains incomplete; compilation and all checks/tests were forbidden.
- Reference: local `.vendor` search found no applicable Explorer reference; no vendor code or precedent was used.
- Next worst source-confirmed problems: eliminate the remaining all-slot pass and retained position/visibility writes while preserving glide geometry; thumb retention across small scrolls and remote-list behavior remain unverified.
- Future acceptance observations (not tests): positive and negative N-row scrolls rewrite entering slots only, remap retained row caches, and do not issue retained-slot content/position/visibility writes; shifts of a full slot window and boundary/empty windows fall back correctly; selection, theme, listing, and layout changes still refresh affected rows. Nothing was compiled or tested.
