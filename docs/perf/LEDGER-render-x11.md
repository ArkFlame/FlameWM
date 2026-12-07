# render-x11 efficiency ledger

Area: `crates/flamewm-render-x11/src/**` (excluding `surface_controller/backdrop_shape.rs`,
`surface_controller/**backdrop*` and `app/render.rs`).
Behaviour and pixels are unchanged by every entry; the orchestrator compiles and tests after
the batch lands.

1. hoist-corner-edges-fill | xrender_aa.rs:168 | `corner_edges` (four square roots) recomputed for every column of a corner row inside `fill_row_runs_into` | resolve the row's edge samples once and pass them to `left_alpha`/`left_run` | low: pure refactor, existing row-run tests cover the output
2. hoist-corner-edges-stroke | xrender_aa.rs:219 | the same corner-edge recomputation ran twice per column (outer and inner boundary) in `stroke_row_runs_into` | resolve both edge arrays once per row | low: pure refactor
3. row-run-scratch-reuse | xrender_aa.rs:283 | a fresh run `Vec` allocated per rounded fill | a thread-local `ROW_RUNS` scratch reused by every fill | low: `paint_runs` never re-enters the fill, so the borrow cannot nest
4. destination-clip-cache | xrender.rs:260 | `XRenderSetPictureClipRectangles` re-sent on every full frame with an unchanged full-window clip | cache the last destination clip and invalidate it when the Picture changes | low: no other writer of that Picture's clip exists
5. gc-clip-reset-guard-present | app/render/present.rs:166 | `XSetClipMask` + `XSetClipOrigin` before every presented frame | `reset_gc_clip` skips them when the tracked state is already clear | low: `gc_clip` is maintained by every mask writer
6. gc-clip-reset-guard-region-clear | app/render/paint_region.rs:33 | the same two requests before every region clear | guarded helper | low
7. gc-clip-reset-guard-region-copy | app/render/paint_region.rs:65 | the same two requests after every region paint | guarded helper | low
8. gc-clip-reset-guard-scene-clear | app/render/frame.rs:108 | the same two requests before every full-scene clear | guarded helper | low
9. image-mask-clip-state | app/render/paint.rs:272 | after clearing the mask and origin the code recorded "unknown", so the next frame re-sent both | record the known cleared state | low: recorded only after both requests are issued
10. motion-cursor-guard | app/events/event_loop.rs:193 | style and cursor re-resolved on every MotionNotify even when the hovered node did not change | resolve the cursor only when hover changes | low: the cursor shape is a pure function of the hovered node
11. single-queue-probe | app/events/event_loop.rs:630 | two `XEventsQueued` probes per dispatched event, the second able to read the socket | one probe feeds both the paint and the settled-size flush | low: painting cannot enqueue X input events
12. key-release-planner-gate | app/events/event_loop.rs:383 | every key release latched a Full repaint | request an input repaint so the planner bounds it | medium: a handler that changes pixels without a command or revision change could be skipped, but then the pixels already match
13. keymap-lookup-dedup | app/events.rs:263 | two `XLookupString` calls per key event when Shift/CapsLock are not held, with identical state | look up the typed symbol once and reuse it for the shortcut symbol | low: the lookup is pure
14. list-compare-once | app/damage_plan.rs:329 | an identical command list was walked twice (`diff_region`, then `old == new`) | compare once up front and diff only changed lists | low: same outcomes on every path
15. whitespace-short-circuit | app/render/text_shadow.rs:19 | `chars().all(is_whitespace)` scanned the whole run to prove ink | `chars().any(!is_whitespace)` stops at the first ink glyph | low
16. clip-words-row-copy | app/render/text_shadow.rs:66 | a per-pixel `push` into a growing `Vec` for every clipped shadow word | size once and copy row slices | low: zero width/height return early
17. fallback-log-lazy-format | app/render/gpu.rs:8 | `format!("reason={reason}")` allocated on every GPU fallback frame even after that reason was logged | format the message only on the first sighting | low: printed text unchanged
18. text-clip-only-when-set | app/render/paint.rs:398 | `XftDrawSetClip` issued twice per text run even with no clip | set and clear the clip only when one exists | low: every clipped run restores the clip
19. stack-bounds-after-empty | app/render/paint.rs:366 | `stack_bounds` ran before the empty-stack shortcut | test for an empty stack first | low
20. pending-first-queue-probe | app/events.rs:377 | `XEventsQueued` probed on every call even with no pending resize | return early when nothing is pending | low
