# L231 hub request: `visible_rows` may not exceed the paintable row slots

## Why

`ROW_SLOTS` (24, `crates/flamewm-explorer/src/lib.rs:44`) row nodes are compiled into
`ui/explorer/explorer.html`, and slot 0 is reserved as the glide buffer above the window:
`row_slot_index(origin,slot) = origin+slot-1` (`lib.rs:69-73`, used by paint and by
`row_entry`). At rest only slots `1..=rows` can be visible, so the template can paint at
most `ROW_SLOTS-1` rows. `visible_rows` currently clamps to `ROW_SLOTS`, so on a window
tall enough to fit 24 rows one viewport row is never painted, while everything that
trusts `visible_rows` still acts as if it were:

- `app/projection.rs` paints slots `0..=rows+1`; slot 24 does not exist, so listing row
  `origin+23` has no node.
- `app/navigation.rs:303-309` `folder_at` accepts `y` up to `ROW_HEIGHT*rows` and maps the
  last band through `chosen(slot) = origin+slot`, so the blank band targets row
  `origin+23`, which is not on screen.
- `scroll::thumb_geometry` and `origin()` size the window for `rows` rows, so at the end
  of a listing `origin = total-rows` and the final listing row is unreachable at rest.

## Exact requested change

File: `crates/flamewm-explorer/src/app/navigation.rs`

Current (lines 110-115):

```rust
    /// Rows that fit between the column header and the status strip. Paint, hit-testing and keys all use this.
    pub(crate) fn visible_rows(&self)->usize {
        let bottom=self.window.1-STATUS_STRIP_HEIGHT;
        let fit=((bottom-list_top(self.model.tabs.len()>1))/ROW_HEIGHT).floor();
        fit.clamp(1.0,ROW_SLOTS as f32) as usize
    }
```

Requested:

```rust
    /// Rows that fit between the column header and the status strip. Paint, hit-testing and keys all use this.
    /// At most `ROW_SLOTS-1`: DOM slot 0 is the glide buffer above the window (`row_slot_index`), so a
    /// `ROW_SLOTS`-row window would leave its last row with no node to paint or hit.
    pub(crate) fn visible_rows(&self)->usize {
        let bottom=self.window.1-STATUS_STRIP_HEIGHT;
        let fit=((bottom-list_top(self.model.tabs.len()>1))/ROW_HEIGHT).floor();
        fit.clamp(1.0,(ROW_SLOTS-1) as f32) as usize
    }
```

## Failing input

Resize the explorer window until the list area fits 24 rows (about 840 px of list height,
reachable on a 1080p or taller display), open a listing longer than 24 entries, scroll to
the end: the last listing row is never painted and cannot be clicked, and a drop in the
blank bottom band targets it. After the change the same window shows 23 rows, the last
listing row paints, and hit-testing matches the painted rows.

## Acceptance (future, not run here)

No build/test/run in this phase. Later: at 24-row height the bottom band is either painted
or not hit-testable, the final listing row is reachable, and a wheel/drag glide never leaves
a node showing a row outside `origin..origin+rows`.
