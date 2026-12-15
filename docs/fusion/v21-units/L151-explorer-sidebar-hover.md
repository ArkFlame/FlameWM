V21-OPEN
# L151-explorer-sidebar-hover

## Ownership
May edit crates/flamewm-explorer/src/app/**, ui/explorer/*. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Explorer sidebar/tab hover: one hover fill moves between items, no full row rebuild on pointer motion.

## Evidence
Fresh source inspection confirms renderer-native CSS hover selectors:
`ui/explorer/explorer.css:8-10,29-36` applies `--hover-fill` to buttons, including the fixed tab
and place controls. Their static template elements are in `ui/explorer/explorer.html:14-30`.
The app's `UiActionPhase::Motion` handling in
`crates/flamewm-explorer/src/app/input.rs:137-167` only tracks an active file-row drag and its
drop target/spring hover; it does not rebuild sidebar or tab rows. Source search found no
sidebar/tab pointer-motion handler in `crates/flamewm-explorer/src/app`. No `.vendor` precedent
was needed because there was no implementation to invent or adapt.

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and `lean-code`;
`AGENTS.md`, V21 handoff sections 3–12, architecture, harness/routes, and `.agents` contracts
were read. The handoff forbids builds, tests, runs, and test authoring.

## Completion
- Status: partial (no code change; mission behavior is already present in current source).
- Files changed:
  - `docs/fusion/v21-units/L151-explorer-sidebar-hover.md` — refreshed source evidence, route record, and verification limits.
- Blockers: permitted source-only scope excludes runtime validation of hover painting and renderer cost; unit remains `V21-OPEN` because no useful code was landed.
- Next worst problems found: none confirmed within sidebar/tab hover ownership; pointer dispatch behavior and
  paint invalidation require runtime or renderer-owner investigation outside this unit.
- Future acceptance observations: moving the pointer among sidebar and tab items should move a single
  `--hover-fill` highlight; motion should not cause app-side row projections or row rebuilds.
