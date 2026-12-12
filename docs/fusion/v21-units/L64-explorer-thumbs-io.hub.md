# L64 shared-hub request

In `crates/flamewm-explorer/src/app/projection.rs`, change the visible-row miss path so a failed bounded enqueue cannot strand `Thumbnails::pending`:

```rust
if in_view && !self.hidden.is_hidden()
    && let Some(queue) = &self.thumb_queue
    && queue.push(key.clone())
{
    cache.begin(key);
}
```

Required ordering: enqueue first; only mark pending when `push` returns `true`. `ThumbQueue::push(&self, key: ThumbKey) -> bool` returns true only when a new key was actually enqueued, false for duplicate/full queue. A duplicate already has an outstanding request and should already be pending; verify/handle that condition consistently so a visible row cannot be stranded. Keep this within the visible-row miss path; no UI-thread decode. Parent owns the shared projection hub edit.
