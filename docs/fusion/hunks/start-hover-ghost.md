# Start menu hover ghost: root cause and proposed diff

Status: PROPOSAL, not applied. No cargo run, no headless repro (repo rule: no cargo here).

## Evidence (file:line, read in the tree at HEAD a9d6249ea)

1. Two hover sources paint the same row. CSS `.start-app:hover` (ui/shell/flamewm.css:119) is driven by
   renderer `interaction.hover`. Rust paints the keyboard/pointer highlight as an inline background and
   border (crates/flamewm-shell/src/async_projection/start_view.rs:626-662, `project_start_highlight_delta`).
   The inline style overrides `:hover`, so the Rust-cleared row only looks stale when the Rust clear hits a
   different document than the one that painted it.
2. The clear target is recomputed, not remembered. `project_start_selection` picks the surface from the
   CURRENT query (crates/flamewm-shell/src/app/start_view.rs:34-38: rail when query non-empty, flyout
   otherwise), and clears `previous` on that surface (start_view.rs:39-41).
3. The field that was meant to remember the surface is dead. `start_highlight_in_rail` is declared
   (crates/flamewm-shell/src/app.rs:95-96) and initialised (app.rs:300), but never read or written
   (rg `start_highlight_in_rail` finds only those two lines). Typing or clearing the query while a row is
   highlighted therefore leaves the old inline highlight on the surface it was painted on, while the
   delta clears the other surface.
4. Hover to a letter header or outside calls `reset_start_selection` (crates/flamewm-shell/src/event_router/route.rs:575-580,
   and 641); the same surface mismatch applies there.

Most-likely root cause: (2)+(3). Not proven at runtime: the Rust highlight is cleared against the wrong
surface whenever the paint surface and the current query disagree (the ghost the user sees is the row
left painted on the rail or flyout that the delta did not touch). The renderer-side candidates (a) and (d)
were checked: interaction-only frames repaint the changed rows (render.rs:327-331), the Skip path only
skips identical command lists (render.rs:76), and motion/crossing update `interaction.hover` synchronously
(events/event_loop.rs:188-190, 283-285). They look correct from the code.

## Proposed diff (crates/flamewm-shell)

Replace the surface choice in `project_start_selection` with the remembered surface, and clear the previous
row on the surface it was painted on.

```rust
// crates/flamewm-shell/src/async_projection/start_view.rs
/// Pure plan for a highlight move. Each step is (row, painted_in_rail, selected).
/// Clears the previous row on the surface that painted it, then paints the next row on the
/// surface for the current query. Returns no steps when nothing changed.
pub fn highlight_move_plan(
    previous: Option<(usize, bool)>,
    next: Option<(usize, bool)>,
) -> Vec<(usize, bool, bool)> {
    if previous == next {
        return Vec::new();
    }
    let mut steps = Vec::with_capacity(2);
    if let Some((row, in_rail)) = previous {
        steps.push((row, in_rail, false));
    }
    if let Some((row, in_rail)) = next {
        steps.push((row, in_rail, true));
    }
    steps
}
```

```rust
// crates/flamewm-shell/src/app/start_view.rs, project_start_selection (replaces lines 31-43)
let in_rail = !self.start_query.trim().is_empty();
let previous = self.start_highlight.map(|row| (row, self.start_highlight_in_rail));
let next = highlighted.map(|row| (row, in_rail));
let steps = async_projection::highlight_move_plan(previous, next);
for (row, rail, selected) in steps {
    let surface = if rail { self.surfaces.start } else { self.surfaces.start_flyout };
    runtime.with_document(surface, |document| {
        async_projection::project_start_highlight_delta_row(document, row, selected)
    })?;
}
self.start_highlight = highlighted;
self.start_highlight_in_rail = in_rail;
```

Also add `project_start_highlight_delta_row(document, row, selected)` next to the existing delta function,
reusing its body for one row (background alpha 0x38 or 0, border 0x80 or clear). The existing
`project_start_highlight_delta` can call it twice to keep one code path.

## Unit tests (pure, run with `cargo test` by the owner)

```rust
#[cfg(test)]
mod highlight_move_tests {
    use super::highlight_move_plan;

    #[test]
    fn no_change_is_no_steps() {
        assert!(highlight_move_plan(Some((2, false)), Some((2, false))).is_empty());
    }

    #[test]
    fn move_clears_old_row_on_the_surface_that_painted_it() {
        // Painted in the flyout, query now non-empty (rail): the old flyout row must be cleared.
        assert_eq!(
            highlight_move_plan(Some((2, false)), Some((4, true))),
            vec![(2, false, false), (4, true, true)]
        );
    }

    #[test]
    fn first_paint_has_no_clear() {
        assert_eq!(highlight_move_plan(None, Some((0, false))), vec![(0, false, true)]);
    }

    #[test]
    fn clearing_selection_only_clears() {
        assert_eq!(highlight_move_plan(Some((3, true)), None), vec![(3, true, false)]);
    }
}
```

## Verify when the owner builds

1. Hover row 1 then row 3 quickly in the Start flyout; read the frame: exactly one row tinted.
2. Highlight a row, type a query (rail takes over), then clear the query: no row left tinted on the flyout.
3. Capture the frame with the shot script and read the PNG; record the path in the board line.
