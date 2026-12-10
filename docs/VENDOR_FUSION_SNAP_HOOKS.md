# Snap ring scoped wake: hooks for drm/mod.rs

Owner of `drm/mod.rs` must apply these edits. `events.rs` already exports the helpers below
(`use events::*;` is in `drm/mod.rs`, so no import change is needed). No cargo was run.

Helpers added in `crates/flamewm-wm-wayland/src/drm/events.rs`:
- `snap_outputs(state: &State) -> Vec<String>`
- `snap_touches(now: &[String], drawn: &[String], name: &str) -> bool`
- `snap_drawn() -> Vec<String>`
- `remember_snap_outputs(names: Vec<String>)`

Accessor added in `crates/flamewm-wm-wayland/src/snap_preview.rs`: `SnapPreview::rect() -> Option<Rect>`.

## Edit 1: drop the visible-ring exclusion (around line 1161)

Old:
```rust
        // A visible snap ring can span outputs, and only the cursor-only paint redraws it, so a
        // ring-visible paint wakes every output instead of the cursor's outputs alone.
        let scoped = scope == DirtyScope::Cursor && !state.snap_preview.is_visible();
```
New:
```rust
        // The snap ring is a cursor-slice overlay like the marquee: a cursor-only paint wakes the
        // outputs the ring covers now or covered on the last drawn paint, plus the cursor's outputs.
        let scoped = scope == DirtyScope::Cursor;
```

## Edit 2: snapshot the snap outputs next to the marquee ones (after line 1168)

Old:
```rust
        let marquee_drawn = MARQUEE_OUTPUTS.with(|cell| cell.borrow().clone());
```
New (append two lines after it):
```rust
        let marquee_drawn = MARQUEE_OUTPUTS.with(|cell| cell.borrow().clone());
        let snap_now = snap_outputs(state);
        let snap_last = snap_drawn();
```

## Edit 3: wake the snap outputs in the overlay test (line 1206-1207)

Old:
```rust
            let overlay =
                name.is_some_and(|name| marquee_touches(&marquee_now, &marquee_drawn, name));
```
New:
```rust
            let overlay = name.is_some_and(|name| {
                marquee_touches(&marquee_now, &marquee_drawn, name)
                    || snap_touches(&snap_now, &snap_last, name)
            });
```

## Edit 4: record the snap outputs of a drawn paint (after line 1586)

Old:
```rust
        MARQUEE_OUTPUTS.with(|cell| *cell.borrow_mut() = marquee_now);
```
New (append one line after it):
```rust
        MARQUEE_OUTPUTS.with(|cell| *cell.borrow_mut() = marquee_now);
        remember_snap_outputs(snap_now);
```

## Behaviour after the hooks

- Ring visible, cursor-only paint: only outputs the ring overlaps now or on the last drawn paint (and the cursor outputs) wake.
- Ring hidden: the outputs it last covered still wake once, so the old outline is erased.
- Fast-ring scrub and full scene paints are unchanged: they are not `DirtyScope::Cursor`.
