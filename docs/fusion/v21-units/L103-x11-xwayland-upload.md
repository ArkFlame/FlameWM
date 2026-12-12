V21-DONE
# L103-x11-xwayland-upload

## Ownership
Sole writer: crates/flamewm-render-x11/src/app/upload*.rs (find with rg PutImage|upload in crates/flamewm-render-x11/src/app). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Region paints must upload only the dirty padded rect, not the whole backbuffer: audit the upload path from RedrawPlan::Region to the X request, fix any full-surface copy for region plans, keep Full plans unchanged.

## Evidence

- Current-source audit: `crates/flamewm-render-x11/src/app/render.rs` selects `paint_regions` for `RedrawPlan::Region`; after success it does not call `paint_full`.
- `crates/flamewm-render-x11/src/app/render/paint_region.rs`: `RegionOp::Copy(region)` issues `XCopyArea` with source and destination coordinates equal to `region.x/y` and the exact `region.width/height`, followed by the requested flush. No full-surface upload/copy was found on this path.
- `crates/flamewm-render-x11/src/app/render/present.rs`: `present_scene` copies the full window, but `crates/flamewm-render-x11/src/app/render/paint_full.rs` invokes it only from the Full painting path. Full-plan behavior remains unchanged.
- No applicable `.vendor` precedent was used; the active path already implements the requested region-sized copy.
- Checks intentionally not run: all builds, tests, runtime execution, and other verification are forbidden by this source-only brief. `scripts/version` was inspected but not executed because it invokes Python, which is forbidden.

## Delivery

- Status: partial (no source change was warranted; the assigned behavior is already present).
- Files changed:
  - `docs/fusion/v21-units/L103-x11-xwayland-upload.md` — recorded source-path findings and verification limits.
- Blockers: none for static inspection; runtime behavior remains unverified under the source-only restriction.
- Next worst problems found: none within the assigned upload scope; no full-surface copy was found for `RedrawPlan::Region`.
- Future acceptance observations (not tests): on X11/XWayland, confirm a region paint submits only its exact planned rectangle(s), while Full still submits the whole surface and a failed region paint safely falls back to Full.
