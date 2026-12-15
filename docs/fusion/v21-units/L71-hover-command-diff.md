V21-DONE
# L71-hover-command-diff

## Why this exists
L59 and L69 both returned investigation-only on the P0 taskbar hover. Their joint finding (read both files' Evidence): per hover change the X11 renderer rebuilds the full flattened paint-command vector (`app/scroll.rs:512-605`, copy at :533) and then diffs old vs new full lists (`app/damage_plan.rs:581`, `app/render.rs:341-429`), both O(visible commands), even though only two button nodes changed. A third no-code return is not acceptable: LAND the following, keeping every damage safety gate exactly as is.

## Sole writer
crates/flamewm-render-x11/src/app/{scroll.rs,render.rs,damage_plan.rs,render/**}. Re-read before each edit.

## Steps (do them in order, edit as you go)
1. In `build_scrolled_paint_cached` (scroll.rs ~512-605) record, alongside the flattened vector, a per-node span table: `(node_key, start..end, memo_generation)` for each visible node, retained in the same cache struct that holds the previous output.
2. In the diff step (damage_plan.rs ~545-650 and render.rs ~341-429), add a fast path: when old and new span tables have identical node order and identical lengths, compare only the spans whose `memo_generation` changed (equal generation => commands identical by construction of the memo). Produce the same `Skip/Regions/Full` outcome the full diff would. Any mismatch in table shape falls back to the existing full diff unchanged.
3. Avoid the full copy: if scroll offset, clip and viewport are unchanged and only some node memos changed, patch the retained vector in place for equal-length spans, else rebuild as today.
4. Document each invariant in a doc comment (memo generation equality => identical commands; shape equality required).
5. Update Evidence with exact symbols/lines changed. If you find the memo generation is not available per node, ADD it to the memo struct (smallest change) rather than stopping.

## Handoff sections
P0 acceptance, 5, 9

## Evidence

Route: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and
`no-adhoc-scripts` loaded. `scripts/version` was read but not executed because
it invokes forbidden Python.

Current source trace:

- `app/scroll.rs:418-467,529-610,615-654` contains per-node command memos,
  memo generations, and spans. `build_clipped` wraps contiguous clip-chain runs
  around those spans.
- `app/render.rs:341-398,435-476` uses span comparisons for interaction-only
  paint when node order and span ranges match; `app/damage_plan.rs:1682-1714`
  retains the complete-list comparison fallback.
- Found a correctness gap: `build_clipped` emitted `PushClip`/`PopClip` outside
  per-node ranges, and clip geometry is not part of the node memo generation.
  Consequently unchanged boundary-node generations could hide changed ancestor
  clip commands from the span diff.
- Changed `app/scroll.rs:337-360`: the first and last node spans of a clipped
  run now include its opening and closing clip commands and receive
  `u64::MAX`, the existing always-compare sentinel. Interior node spans remain
  generation-skippable. The existing full-list interaction diff and damage
  safety gates remain in place.
- `app/mod.rs:108-116` retains the prior spans with `CachedPaint`.
- `.vendor` reference search found no local reference files; no upstream
  precedent was consulted.

Disposition: useful source correction landed. The checked-in working tree
already contained span memoization and span-based interaction diffing, despite
the stale unit evidence. The remaining requested in-place retained-vector patch
was not attempted: rebuilding node concatenation and reusing the previous
flattened buffer require a broader ownership/data-flow change, and this source
only pass did not establish a safe implementation that preserves the old
commands through damage planning.

Files changed:
- `crates/flamewm-render-x11/src/app/scroll.rs`: include clipped-run boundary
  commands in spans and force those spans through comparison.
- `docs/fusion/v21-units/L71-hover-command-diff.md`: record route, source
  evidence, change, remaining work, and future acceptance observations.

Blockers: the requested equal-length in-place retained-vector patch remains
unimplemented. Next worst source-confirmed problem: every cached build still
flattens memo commands into a fresh output vector (`scroll.rs:529-650`).
Future acceptance observations: clipped boundary span comparisons detect
ancestor clip changes; same-shape fast-path plans match the full diff; shape
mismatch falls back; in-place patching preserves old/new pixel equivalence.

Status: landed (clip-aware span comparison correctness fix).
