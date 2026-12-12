V21-DONE
# L44-viewport-focus-contract

## Ownership
flamewm-ui* viewport/scroll/focus components (re-read; L23 and L29 consume).

## Mission
Reusable ScrollViewport: clamp content, clip paint+hit-test, keep key-based scroll, ensure-visible for keyboard row; wire at least the Connections list and Task Manager table.

## Handoff sections
3 (U04)

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `flamewm-reference-mining`,
  `no-adhoc-scripts`; read handoff §§3–12, architecture, source contracts.
- Active owners: `crates/flamewm-ui-core/src/virtual_list.rs` owns pure viewport
  projection; `crates/flamewm-ui/src/components/scroll_view.rs` owns UI
  component contract. Existing task-manager windowing is independently local
  in `crates/flamewm-task-manager/src/app.rs`; Connections live under
  `crates/flamewm-shell/src/quick_controls`. Neither consumer is assigned to
  L44, so integration is specified in the companion hub request.
- `.vendor` search found no `TaskList.qml`; no vendor precedent or revision
  could be verified. No reference-derived code was used.
- No environment access, renderer transport or x11rb dependency introduced.

## Completion

- Status: partial; useful reusable production code landed. Wiring awaits parent
  integration described in `L44-viewport-focus-contract.hub.md`.
- Files changed:
  - `crates/flamewm-ui-core/src/virtual_list.rs` — clamped content/visible
    ranges, keyed ensure-visible, and viewport-local clipping predicate.
  - `crates/flamewm-ui/src/components/scroll_view.rs` — viewport component
    adapter with stable-key retention and clipped row hit mapping.
  - `docs/fusion/v21-units/L44-viewport-focus-contract.hub.md` — exact
    parent-owned consumer integration request.
- Blockers: Connections and Task Manager live outside assigned ownership;
  parent must wire them. No compile or test verification was permitted.
- Next worst source-confirmed problems: consumer scroll state remains separate
  and neither requested consumer uses the new component yet.
- Future acceptance observations: Connections retains the same device row
  across reorder/filter, scrolls focused row into view, and rejects hits outside
  viewport; Task Manager keyboard navigation reveals selected `(pid,starttime)`
  while painting and targeting only clipped visible rows. Exercise empty,
  undersized, and very large lists without stale offsets or overflow.
