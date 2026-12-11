# V19 Explorer rubber band: edge strips

Status: source-only change, not built or run (V19 rule: no cargo, no tests in this unit).

## Problem

Explorer drew the rubber band as one bordered node (`#selection-rectangle`, 2px border, transparent
fill) and moved/resized it on every motion. `resolve_node_damage` in
`crates/flamewm-render-core/src/model/damage.rs` (around line 695) damages the old box and the new box
of every node that moved. Each of those is the full band rect, so each motion repainted the whole
band area, not just the stroke.

## Desktop reference

`rg marquee crates/flamewm-desktop` shows two paths:

- Compositor path (`desktop.marquee-overlay` capability): the band is sent over the control bus
  (`DesktopMarqueeBegin/Update/End`, `crates/flamewm-desktop/src/rubber.rs` `MarqueeWire`). The
  document gets zero writes. This is the proven path and it never damages the document.
- Document fallback (`paint_overlay`, rubber.rs ~897): one `desktop-selection` node is moved and
  resized, the same single-box approach Explorer had. It has no edge decomposition to port.

So Explorer cannot copy an edge-strip mechanism from desktop. The strips are new, built on the
damage rule above.

## Mechanism (implemented)

Four 2px strips, no fill, same colour as the old stroke (`var(--preview-outline)`):

| node id | rect (rubber rect x,y,w,h, stroke s=2, inner = h-2s clamped at 0) |
| --- | --- |
| `selection-top` | (x, y, w, s) |
| `selection-right` | (x+w-s, y+s, s, inner) |
| `selection-bottom` | (x, y+h-s, w, s) |
| `selection-left` | (x, y+s, s, inner) |

- Top and bottom span the full width; the sides fill the gap. No two strips overlap, because the
  outline colour is translucent and an overlap would double its alpha at the corners.
- The strips sit inside the rect, matching the CSS `border` inset of the old node.
- Visibility rule is unchanged: shown when width > 5 or height > 5, all four hidden otherwise or on release.
- A motion that changes only the corner moves the strips whose boxes changed. Each changed strip
  damages its old and new box, so the repaint is the old and new strip areas, not the interior.
  A dragged corner changes two adjacent strips' extents (for example, growing the width changes the
  top and bottom strips), so their full lengths are repainted, but only 2px thick each.

Files changed:

- `ui/explorer/explorer.html`: `#selection-rectangle` replaced by `#selection-top`, `#selection-right`,
  `#selection-bottom`, `#selection-left` (class `selection-edge`, same `data-action`, `hidden`).
- `ui/explorer/explorer.css`: new `.selection-edge` rule. The old `.selection-rectangle` rule is kept
  verbatim (see Risks).
- `crates/flamewm-explorer/src/app/projection.rs`: `project_rubber` writes the four strips; `EDGE_IDS`.
- `crates/flamewm-explorer/src/theme.rs`: test asserts the `.selection-edge` rule.

`main.rs` already skips the selection scan when the clamped corner is unchanged; that is kept.
`project_rubber` and `project_rubber_step` keep their signatures.

## Render layer

No change needed in `flamewm-render-core` or `flamewm-ui-x11`. `resolve_node_damage` already damages
old and new boxes separately (not one union), so strips damage thin areas. Its bounding-rect fallback
(`union_two`, damage.rs ~754) runs only when `DamageRegions::new` rejects the set, which four strips
never trigger. The Full promotion (`DAMAGE_FULL_AREA_FRACTION`) is by disjoint area, so strips stay
Region/Regions.

Still to measure when a build is allowed: damage area per motion for a typical 300x200 band, before
and after, through the damage plan counter in the render layer.

## Risks

- Corners: the old node had `border-radius:3px`. Four straight strips give square corners. Visible
  but small; rounding would need corner nodes or a different approach.
- Dead CSS: `.selection-rectangle` is no longer used by Explorer. It is kept because
  `crates/flamewm-desktop/src/tests/accent_token_tests.rs` (not owned here) asserts that exact rule
  text in `ui/explorer/explorer.css`. Remove both together when that test is updated.
- Python contract `tools/test_flamewm_pass58_finder_ux_contract.py` still expects the id
  `selection-rectangle` and `doc.visible("selection-rectangle",false)`. It is a stale tool, not a gate
  here; it will fail until it is updated.
- Hit testing: the old transparent box was hit on its border; the strips are hit on the same 2px
  lines, so behaviour is near identical. Not verified in a running session.
- Four `visible` calls per motion instead of one. Each is a cheap attribute write; not measured.

## Not verified

No build, no test run, no frame capture (V19 source-only rule). Visual parity and damage numbers
still need a capture when a build is allowed.
