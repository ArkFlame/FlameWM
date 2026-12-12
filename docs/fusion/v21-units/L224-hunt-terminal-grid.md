V21-DONE
# L224-hunt-terminal-grid

## Ownership
May edit crates/flamewm-terminal/src/app/grid.rs and scroll.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in terminal grid.rs and scroll.rs (resize, wrap, scrollback bounds). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- `crates/flamewm-terminal/src/app/grid.rs:96,127,143` used unchecked `col + cells` arithmetic. A malformed or boundary-sized run with `col = usize::MAX - 1, cells = 4` overflowed before clipping/composition could reject it. Use saturating endpoints in pane clipping and the row fast-path.
- `crates/flamewm-terminal/src/app/grid.rs:139` inserted the menu run for a zero-width overlay. For an empty replacement span (`width = 0`), the row changed even though no cells were replaced; it now returns an unchanged copy.
- `crates/flamewm-terminal/src/app/scroll.rs:86` allowed a glide to continue when scrollback shrank below the current offset but not below the target (for example, `offset = 12`, `target = 8`, `max = 10`). The offset stayed out of range while the glide continued; it now clamps to `max` and cancels if either offset or target exceeds the new maximum.
- Reference-first check: `.vendor/**` is absent, so no relevant terminal precedent, revision, or license was available; no upstream source was copied.
- Files: `grid.rs` hardens run endpoints and empty overlays; `scroll.rs` reconciles a glide after history shrink.
- Status: landed (source-only); `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md` were available in the checkout but were not read by this worker; routed evidence is incomplete. No tests or compilation were run, by instruction.
- Next worst source-confirmed issue: `grid.rs:156-158` clips text by Unicode scalar count although `Run.cells` is cell width (wide glyphs count as two); clipping a wide glyph at a pane edge can leave a partial glyph. Future acceptance observation: wide glyphs straddling either pane edge should not paint outside the pane or leave half-glyph artifacts.
