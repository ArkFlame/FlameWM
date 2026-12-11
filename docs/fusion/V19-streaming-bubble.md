# V19: streaming assistant bubble

Scope: assistant crates only (`flamewm-assistant`). Source-only audit, not built or run.

## Done

`crates/flamewm-assistant/src/model.rs`: `History::pending_height` no longer lays out the whole
streaming reply per delta. Text up to the last line break is finished, so its paragraphs are
counted once and kept in a `StreamLayout` cache (`done` bytes, `lines`). Each delta lays out only
the open paragraph after the last break. The cache resets in `set_pending` and `take_pending`
(`clear` resets it through `Self::default()`). Text containing `\r` falls back to `bubble_px`.

Why the result is identical: `layout_text` splits on `\n` before anything else, resets the greedy
line fill per paragraph, and sets `height = line_height * lines.len()`. So the line count of a
text is the sum of its paragraphs' line counts, and an empty paragraph counts as one line. The
unit test `streamed_bubble_height_matches_the_whole_text_layout` checks equality after each delta.

Before: `append_pending` (when following) called `max_top` and `rows()` called `pending_height`,
so every token ran `layout_text` over the full reply twice per token.
After: finished paragraphs are measured once. Per delta, only the open paragraph is measured.

## Already present (not changed)

`crates/flamewm-assistant/src/lib.rs` (wake closure) already drains every queued `Msg::Delta`
before one `paint`. A burst of tokens paints once. There is no 16 ms timer, though: one paint
happens per wake, so a producer slower than the UI paints per token.

## Residual findings (not implemented)

1. Open paragraph is still O(paragraph length) per delta. A long reply with no line break is
   re-laid out whole on each delta. Fixing this needs incremental greedy wrap (keep the last line
   and its width), which means changing layout semantics. Deferred.
2. Paint sends the whole pending text to the UI document on every paint (`render.rs`,
   `doc.text_ref("at-…", row.text)`). The UI layer (`flamewm-ui-x11`, not owned here) then lays out
   that text again. Its text cache would need to key on the appended prefix. Owned by the UI crate.
3. A 16 ms cap needs a deferred repaint. The UI loop (`run_with_controller_events_role_two_readable_and_presses`)
   is driven by the wake fd, and this crate has no timer hook there. Deferred to the UI runner.
4. `paint_chat` writes all 24 slots on every paint, even unchanged ones. Diffing slot text in this
   crate (compare against the last painted `&str` per slot) would cut UI-side work. Not done here
   because `paint` takes a generic document and the diff state would need a new field.

## Gate status

Not built, not tested (source-only task). Edits are in `model.rs` only.
