V21-OPEN
# L161-wayland-hover-damage

## Ownership
May edit crates/flamewm-wm-wayland/src/render/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wayland shell surfaces: hover change damages exactly old+new rect only; cite file:line.

## Evidence
Current-source route: `flamewm-source-first`, `flamewm-semantic-modularization`,
`flamewm-rust-systems`, and `no-adhoc-scripts` were loaded. The assigned owner is
`crates/flamewm-wm-wayland/src/render/**`; no new crate edge or architecture exception is needed.
No usable `.vendor/**` reference was present in the checkout, so no upstream precedent was adopted.

`crates/flamewm-wm-wayland/src/render/titlebar.rs:133-198` computes changed control states and
repaints only their owned columns in the retained CPU buffer. However, `feedback_damage` collapses
multiple changed controls into one bounding span, and `titlebar.rs:223-230` submits that span as
one buffer damage rectangle. `titlebar.rs:566-669` then emits one memory render element for the
entire titlebar; no separate old/new output damage rectangles are passed at element creation.
`titlebar.rs:590-595` invokes this retained repaint when titlebar geometry and content are stable.
Same-state updates are skipped at `titlebar.rs:205-219`; focused existing source fixtures at
`titlebar.rs:1416-1513` document the intended behavior but were not run or changed.

No production edit was made: the current code already limits CPU repaint to affected control
columns, while changing the buffer damage span alone would not establish exact compositor/output
damage for the old and new hover rectangles. Implementing that safely needs a Wayland renderer
damage contract that retains distinct output-space rectangles while restoring the unaffected
alpha/text pixels; available evidence does not establish that contract. Broadening damage semantics
without that evidence risks stale pixels or unchanged full-titlebar output damage.

## Delivery
Status: partial (source investigation only; useful code not landed). `V21-OPEN` remains because no
production implementation was safely justified.

Files changed:
- `docs/fusion/v21-units/L161-wayland-hover-damage.md` — records current call-chain evidence,
  blocker, and deferred acceptance observations.

Blockers: exact output-space hover damage cannot be justified from the inspected render contract;
no compiling or runtime verification is permitted by the task.

Next worst source-confirmed problem: titlebar hover changes update a full-width render element
(`titlebar.rs:659-669`) even though only control pixels are repainted (`titlebar.rs:169-198`).
Establish whether the renderer supports retained partial element damage before changing its
submission shape.

Future acceptance observations (not tests): on Wayland, move hover between titlebar controls and
confirm only the departed and entered control rectangles are damaged, intervening pixels remain
unchanged, alpha/text edges have no ghosts, and stationary pointer re-hit after geometry changes
produces the correct final highlight.
