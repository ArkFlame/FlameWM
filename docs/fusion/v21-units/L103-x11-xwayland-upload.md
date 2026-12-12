V21-OPEN
# L103-x11-xwayland-upload

## Ownership
Sole writer: crates/flamewm-render-x11/src/app/upload*.rs (find with rg PutImage|upload in crates/flamewm-render-x11/src/app). Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If a needed file is unowned by another unit you may edit it and record it.

## Mission
Region paints must upload only the dirty padded rect, not the whole backbuffer: audit the upload path from RedrawPlan::Region to the X request, fix any full-surface copy for region plans, keep Full plans unchanged.

## Evidence
