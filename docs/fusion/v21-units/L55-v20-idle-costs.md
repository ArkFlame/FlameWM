V21-DONE
# L55-v20-idle-costs

## Ownership
flamewm-integrations-linux resource_*.rs, resource_emit.rs in both WMs (L30 landed gaps; re-read).

## Mission
Feature-off should do no work except safe recovery; generation changes not every tick; remove repeated allocations on the status path. No default changes, quotas stay off.

## Handoff sections
9 (G05)

## Evidence

- Route: `docs/fusion/V21-HANDOFF.md` §§0, 9, 10; source-first, rust-systems, reference-mining, performance-proof, no-adhoc-scripts, lean-code skills loaded.
- Live source: `resource_runner.rs` keeps supervision/recovery on its worker and reads facts only through `ReadFacts`; `resource_facts.rs::capacity_cores` previously iterated an empty tracked list and returned `None` only after entering the loop. Explicit early return documents/enforces empty state without filesystem access.
- Feature-off emitters short-circuit before building/posting snapshots in both WMs. Existing change-only builders remain the generation boundary; no emitter or generation change justified.
- Reference mining: no `.vendor` reference consulted; this small empty-state optimization is directly evidenced by active source and has no upstream behavioral claim.
- No measurements or performance claim; source-only constraints prohibit runs/profiling/tests/compilation.

## Status

Landed (source-only): explicit no-work return for capacity query with no tracked units.

Changed files:
- `crates/flamewm-integrations-linux/src/resource_facts.rs`: return before cgroup capacity traversal when no units are tracked.
- `docs/fusion/v21-units/L55-v20-idle-costs.md`: route/source evidence and status.

Blockers: none for this bounded source change; compile/runtime behavior remains unverified as required.

Next source-confirmed issues:
- `Runner::run` calls `publish_status()` each wake; inspect its equality/cache behavior before reducing status-path work.
- `Runner::sync_tracking` re-proves and calls `track` for each wanted unit on each facts read; determine whether stable facts can avoid repeated identity/filesystem work without weakening proof.
- Both emitters clone exclusions at startup and allocate view/group vectors per active emit; optimize only with measured/source-backed safe ownership changes.

Future acceptance observations (not tests): empty tracked capacity returns without cgroup filesystem reads; non-empty capacity remains the minimum of every tracked unit; feature-off still performs only required recovery and does not build/post snapshots; status generation changes only when status content changes.
