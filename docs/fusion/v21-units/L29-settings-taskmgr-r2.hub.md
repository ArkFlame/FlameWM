# L29 Task Manager scrollbar hub request

Owner: parent, because `ui/task-manager/**` is outside `crates/flamewm-task-manager/**`.

This applies the L07 hub request with the concrete geometry and the existing typed event
payload established from source.

## Owner-side facts (already in the crate)

- `app.rs` owns `first` (clamped first visible filtered row), `viewport`
  (`visible_rows(height)`, clamped to the 40 reusable row slots) and `hits.len()` (filtered
  process count). It already clamps `first` to `hits.len().saturating_sub(viewport)` on every
  paint, scroll, filter, sort and resize.
- `UiActionEvent` already carries `action`, `phase` (`Press`/`Hover`/`Motion`/`Release`),
  `x`, `y` and `button`; no new shared event type is needed.

## Exact template change (`ui/task-manager/task-manager.html`)

Inside the process-table body, beside `#process-list`, add one track with a thumb:

```html
<div class="scroll-track" id="process-scroll-track" data-action="tm.scroll.track">
  <div class="scroll-thumb" id="process-scroll-thumb" data-action="tm.scroll.thumb"></div>
</div>
```

Keep `#process-list` clipped (`overflow:hidden`) and unchanged in row count.

## Exact CSS (`ui/task-manager/task-manager.css`)

```css
.scroll-track { position:absolute; top:0; right:2px; bottom:0; width:8px; border-radius:4px; background:transparent; }
.scroll-thumb { position:absolute; left:0; width:8px; min-height:24px; border-radius:4px; background:var(--rim); }
.scroll-track:hover .scroll-thumb { background:var(--muted); }
```

The table body must be the track's positioned ancestor.

## Owner-side contract L29 will implement after the template lands

- Geometry: with `rows = hits.len()`, `visible = viewport`, `track = track height`:
  - hide the track when `rows <= visible`;
  - `thumb_height = max(24, track * visible / rows)`;
  - `thumb_top = (track - thumb_height) * first / max(1, rows - visible)`.
- `tm.scroll.thumb` `Press`: record `grab = y - thumb_top`; `Motion`: set
  `first = round((y - grab) / (track - thumb_height) * (rows - visible))`; `Release`: end drag.
- `tm.scroll.track` `Release`: page toward the click, i.e. `first` moved by one viewport,
  clamped, or set from the click position when the thumb geometry is valid.
- Wheel, keys, filter, sort, resize and process exit keep using the same clamped `first`.

## Status

Template and CSS are not owned by L29, so the track/thumb is not painted yet; the crate-side
scroll model and clamping already exist. Parent applies this hub, then L29 wires the two
actions and the thumb geometry.
