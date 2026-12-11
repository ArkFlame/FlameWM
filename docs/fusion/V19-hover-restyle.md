# V19 hover restyle path: findings

Scope: `.task-slot`, `.tray-button`, `.clock`, `#start-app-slot-N` CSS `:hover`. Source-only read, no builds, no timings.

## Where hover actually lives

- `flamewm-ui-x11/src/**` does not own pointer hover. Its only hover code is drag-over (XDND) target naming (`lib.rs` `drag_hover_target`). Every `InteractionState` it builds is `default()` (measure paths, `surface_runtime.rs`), plus focus mirroring in `keyboard_focus.rs`.
- `flamewm-ui-layout-core/src` has no hover code.
- `flamewm-ui-document/src` has no hover state. `focus.rs` and `appearance_tokens.rs` only touch focus and the `--hover-fill` token.
- The live hover path is in `flamewm-render-x11/src/app/events/event_loop.rs` (MOTION_NOTIFY ~L501-605, ENTER_NOTIFY ~L612-640). It writes `self.interaction.hover`, fires leave/enter through `fire_hover_change`, and calls `mark_input_repaint()`.
- Core model: `flamewm-render-core/src/model/interaction.rs` (`InteractionState::style_for`), `model/damage.rs` (`take_incremental_damage`, `resolve_node_damage`), `hover.rs` (`HoverChange`, `hover_transition`).

## Trace of one pointer move onto or off a `:hover` node

1. Hit test, then `interaction.hover` changes. Cursor is re-resolved only when the hovered node changed.
2. `fire_hover_change` delivers leave (previous node) then enter (new node) to the owner. Both happen in the same motion turn, and both feed one `input_repaint` flag. There is no second damage source, so enter+leave do not double-damage the surface.
3. `redraw_if_dirty` (`render/frame.rs`) computes `input_only = input && !stale && !explicit_full && pending_damage.is_empty()`. A hover move is input-only, so `skip_eligible` is set and the paint is a region candidate.
4. `redraw` (`render.rs` L229+):
   - Layout key is `(layout_revision, geometry_revision, viewport, scale)`. Hover does not move any of them, so the retained layout is reused. There is no `LayoutEngine::compute`, no `patch_layout`, no re-shaping for a hover-only change.
   - The paint cache key includes `interaction`, so `cache_valid` is false and the scene is re-assembled.
5. `build_scrolled_paint_cached` / `paint_memo` (`scroll.rs` L496+): per-node memo. `interaction_touches` flags only nodes whose index equals old or new hover/active/focus. Other nodes reuse cached commands. Touched nodes compare `NodeKey::style_matches` (full `Style` equality) and rebuild only on mismatch. This is already node-local.
6. Region plan: `plan_region_paint` plus `stroke_coverage_xor` diff the old and new command vectors. The damaged rects therefore come from the changed commands, which covers the old rect (removed commands) and the new rect (added commands). This is node-local damage, not whole-surface.

Conclusions against the questions asked:
- Full-tree restyle on hover: no. Only touched nodes are restyled (`runtime_style_cow` called for touched nodes).
- Layout invalidation on paint-only change: no. Hover is not in the layout key and `hover_style` position is checked by `geometry_is_isolated`.
- Text re-shaping on hover: no, the layout is reused and paint commands for text are memoised per node.
- Whole-surface damage: not by design. Only `explicit_full` (Expose, resize, backdrop deadline) or a `None`/over-limit plan produces Full.
- Double damage on enter+leave in one turn: no, one repaint flag and one diff.

## Remaining waste (proven by reading, not measured)

1. `paint_memo` still `extend_from_slice`s every visible node's cached commands into a fresh `Vec<PaintCommand>` on each hover, and `plan_region_paint` / `stroke_coverage_xor` walk the full old and new vectors. Cost is O(total visible commands) per hover, though only two nodes changed. A per-node dirty list (hover old/new indices plus their ancestors' clip scope) would let the planner skip the unchanged runs. This is in `flamewm-render-x11` (not owned here) and needs a benchmark before changing.
2. `cache.revision` and `cache.interaction` are written on every hover, so the next revision check always misses `revision_unchanged`, forcing `interaction_touches` to be evaluated for every node in `paint_memo`. Cheap per node, but it runs over the full node list.

## Changes made

None. In the owned scope (`flamewm-ui-x11/src`, `flamewm-ui-layout-core/src`, `flamewm-ui-document/src`) there is no hover restyle or damage code to change. The waste above sits in `flamewm-render-x11` and `flamewm-render-core`, outside this unit's ownership. Hand off to that owner with the measurement first.

## Measurement needed

Scoped perf test (one component, one second of simulated hover over the taskbar): count `PaintCommand`s rebuilt and compared per hover, and the share of frame time in `render.paint` vs `render.layout`. No absolute CPU numbers, composition only.
