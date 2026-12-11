# V19: emit_batch_end allocation

Status: DONE (source-only, not built, not tested per the V19 rule).

File changed: `crates/flamewm-render-x11/src/app/events/event_loop.rs`.

Before: `emit_batch_end` built `ActionEvent.action` with `BATCH_END_ACTION.to_string()` on every
drained batch, one heap allocation per call.

After: the name is written into a thread-local `BATCH_END_NAME: Cell<String>` slot. The slot is
taken, cleared, filled with `push_str`, passed to the callback by reference, then taken back and
stored. After the first batch end the capacity is reused, so no per-batch allocation remains.

Why not `ActionBuffers`: the callers at `end_batch_if_drained` have no buffer in scope, and
`events/tests/reactor_presentation_regressions.rs:203` pins the exact text
`self.emit_batch_end(document, on_action)?;`. Threading a buffer through would change that pinned
text in a file outside this owner's scope, so the signature and call sites are unchanged.

Output: the emitted `ActionEvent` is byte-identical (same action string `__flamewm.batch_end`,
phase Release, zeros, `text: None`). Consumers: `runtime.rs:172` compares `event.action ==
BATCH_END_ACTION`; the callback receives `&ActionEvent` only, so no consumer takes the String by
value.
