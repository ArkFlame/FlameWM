# L141 Finder hover rows: parent change request

The assigned paths (`crates/flamewm-finder/src/paint.rs` and `input.rs`) cannot own
the persistent hover target or the stylesheet. To complete hover rows, the parent
should make this exact bounded change:

1. Add an independent transient hover key to `Finder` in
   `crates/flamewm-finder/src/lib.rs`, distinguishing list rows from grid tiles and
   retaining the slot identity. Do not conflate it with keyboard selection.
2. In `crates/flamewm-finder/src/input.rs`, consume `UiActionEvent` Hover/Motion
   events for `finder.row.N` and `finder.tile.N`; honor `inside`, range-check slots,
   and update/clear the target only when it changes. Keep press handling unchanged.
3. In `crates/flamewm-finder/src/paint.rs`, include hover in the row paint key and
   use the existing row-fill projector to repaint only the previous and next
   populated slot. Clear or invalidate hover when rows are hidden, the query/view
   changes, or a slot no longer has an item. Preserve selection as an independent
   visual state and avoid rebuilding text, icons, or list projection on motion.
4. In `ui/finder/finder.css`, define one subtle theme-compatible hover fill for
   `.row` and `.tile`, with selection remaining visually distinct. Do not add a
   duplicate hover state or alter click actions.

The UI boundary already supplies action phase and `inside` (`crates/flamewm-ui-x11/src/lib.rs:72-82,323-338`),
and finder templates already declare row/tile actions (`ui/finder/finder.html:10-22`).
No shared wire enum or new crate edge is needed. Confirm the renderer's exact
leave/outside event behavior from current source before relying on `inside` alone;
if a pointer-out event is not delivered, use a parent-owned coordinate hit-test
against the current row geometry rather than assuming one.
