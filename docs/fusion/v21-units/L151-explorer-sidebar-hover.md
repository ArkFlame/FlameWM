V21-OPEN
# L151-explorer-sidebar-hover

## Ownership
May edit crates/flamewm-explorer/src/app/**, ui/explorer/*. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer sidebar/tab hover: one hover fill moves between items, no full row rebuild on pointer motion.

## Evidence
Current source already uses renderer-native CSS hover selectors: `ui/explorer/explorer.css:9-10`
applies the shared `--hover-fill` to hovered buttons (including sidebar places and tabs), while
the rows are fixed template elements in `ui/explorer/explorer.html:14-20,24-30`. There is no
sidebar/tab pointer-motion handler or row-projection rebuild path in `crates/flamewm-explorer/src/app`.
The only app motion handler found is row drag/drop in `app/input.rs:146-160`; it does not rebuild
the sidebar or tab rows. No `.vendor` precedent was needed because no implementation change was
appropriate.

## Completion
- Status: partial (no code change; mission behavior is already present in current source).
- Files changed:
  - `docs/fusion/v21-units/L151-explorer-sidebar-hover.md` — recorded source evidence and verification limits.
- Blockers: permitted source-only scope excludes runtime validation of hover painting and renderer cost.
- Next worst problems found: none confirmed within sidebar/tab hover ownership; pointer dispatch behavior and
  paint invalidation require runtime or renderer-owner investigation outside this unit.
- Future acceptance observations: moving the pointer among sidebar and tab items should move a single
  `--hover-fill` highlight; motion should not cause app-side row projections or row rebuilds.
