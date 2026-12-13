V21-DONE
# L207-terminal-tab-reorder

## Ownership
May edit crates/flamewm-terminal/src/app/tabs.rs and pointer.rs (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Terminal tabs: drag to reorder with a drop indicator, middle-click closes; only the tab bar row repaints during drag; cite file:line.

## Evidence

- Active owners: `crates/flamewm-terminal/src/app/tabs.rs` builds and caches the bar row, its hit areas, the drag state and the reorder; `app/pointer.rs:119-146` dispatches bar press/motion/release and the middle-button release.
- Repaint scope: `ui.rs:108` projects a frame, `ui.rs:126-138` marks only rows whose runs changed, and `grid.rs:259-331` hands the previous frame's pane rows out again while their inputs are unchanged. A drag changes only row 0 (the bar, `grid.rs:202`), so only the tab bar row reaches the document.
- Drop math: `tabs.rs:107` `TabDrag` holds source and insertion slot; `tabs.rs:239` maps the pointer column to the slot by tab midpoints; `tabs.rs:220` maps the slot to a marker cell; `tabs.rs:30` `mark_drop` paints the one-cell marker by splitting the covered run.
- Routes loaded: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, `flamewm-reference-mining`, `no-adhoc-scripts`; the X11, runtime, performance and release routes do not apply (no WM authority, runtime or measurement claim). Workspace version `0.2.48` read from `Cargo.toml` (`scripts/version` needs python, which the unit forbids). Git state was not inspected because the unit forbids `git`; paths come from current source and the unit's ownership.
- Reference-first: `.vendor/plasma-desktop` at `da1320baee90418edba44294d874b184ae8af6c6`, `applets/taskmanager/qml/MouseHandler.qml` (GPL-2.0-or-later) maps the hovered item to an insertion index and moves the dragged source there. FlameWM adaptation: one move on release with a midpoint insertion index and a paint-only marker, instead of live model moves per motion.

## Status: landed (source-only; nothing compiled or tested)

- `crates/flamewm-terminal/src/app/tabs.rs` — drag state kept in `TabBarCache` (`:162`), hover/marker row composition (`:183`), midpoint drop index (`:239`), bar press/motion/release entry points (`:519-581`), active-tab and rename index remap on reorder (`:585`), middle-click close (`:599`).
- `crates/flamewm-terminal/src/app/pointer.rs` — primary release finishes a drag even outside the bar (`:123-129`), press starts a drag on a tab hit (`:132-140`), drag motion updates only the bar row (`:141`), middle release closes the tab (`:142`).

## Blockers

- Source-only phase: no build, check, test, clippy or runtime was run, so compilation and behavior are unverified. `rustfmt --check --edition 2024` parsed both files (formatting only, no diff in the added code).

## Next worst source-confirmed problems

- The bar does not fit itself to the window: `tabs.rs` advances `col` without a bound, so tabs past `App::cols` are invisible and cannot be clicked, and a row over the pool's run slots merges its tail (`ui.rs:46-65`, tiers in `pool.rs:15-23`). It needs horizontal windowing around the active tab, which would also give the wheel over the bar something to do (`pointer.rs` `wheel` returns early above the grid).
- Titles are truncated by characters, not display cells (`tab_title` uses `.chars().take(TAB_TITLE_CHARS)` while `display_cells` counts wide glyphs twice), so a CJK title can occupy twice the intended cells.
- A bar rebuild (a shell title change) resets `hover` to `None` in `build_tab_bar` until the next pointer motion, so a hover fill can blink off under a stationary pointer.

## Future acceptance observations (not tests)

- Press a tab and drag left/right: a one-cell marker follows the insertion boundary; release reorders; the active tab and an inline rename stay on their tab; release outside the bar cancels.
- Middle click over a tab label or its close cells closes that tab (button 2 is delivered on release).
- During the whole drag only the tab bar row changes; the grid and PTY size do not relayout.
- Hover still fills the tab under the pointer, and the bar returns to its base row when the pointer leaves.
