# Hunk: dmabuf export (owner: drm/mod.rs, state, session_lock)

Status: screencopy.rs and flamewm-frame-source are done and self-reviewed. Nothing here is
compiled or run (no cargo by rule). REEMIT NEEDED: none for TS. Gates are unverified.

## What the owner files must add

1. `state/mod.rs` (State struct and constructor):
   - field `pub dmabuf_export: crate::screencopy::DmabufExport`
   - init `DmabufExport::new(formats)` where `formats` is the GPU's importable
     `(fourcc, modifier)` list as `FrameFormat::DmaBuf { modifier }`, single-plane only.
   - `register_output(name, slots)` for each native output, with `slots` = 3 (triple ring).
   - `set_primary(name)` when the primary output is replaced.

2. `drm/mod.rs`, per output, after the frame's `elements` are composed, only while a portal
   ScreenCast session is subscribed (so idle desktops pay no GPU cost):
   ```rust
   if let Some(slot) = state.dmabuf_export.render_target(&name) {
       // ring[name][slot]: a GBM bo allocated for RENDERING, exported as a dmabuf.
       // Bind it as the renderer target, render the same elements through the damage tracker,
       // then publish a dup of its fd. The producer's own fd is not sent to consumers.
       let fd = ring_bo.fd()?.try_clone()?;   // OwnedFd dup
       let damage = damage_rects_for_this_frame; // or full frame on first publish
       let _ = state.dmabuf_export.publish(&name, slot, DmabufFrame { fd, width, height, stride, modifier }, damage);
   }
   ```
   The ring is the owner's allocation. `render_target` never returns the current slot or a
   slot a consumer leases, so the owner needs no further lifetime logic.

3. `session_lock.rs`:
   - in `lock()`: `state.dmabuf_export.set_locked(true)`, before `drain_pending_copies`.
   - in unlock: `state.dmabuf_export.set_locked(false)`. The pre-lock frame is already dropped.

## Contract (screencopy.rs, flamewm-frame-source/src/book.rs)

- `render_target(name)` -> free slot or `None` (skip the export this frame, no error).
- `publish(name, slot, DmabufFrame, damage)` -> `Ok(seq)`, or `Err` when locked, empty buffer,
  unknown output or a leased slot. The owner must not reuse the bo on `Err`.
- `next_dmabuf` (trait) serves the primary output. `next_dmabuf_for(name)` serves another output.
- `release(frame)` ends the lease by matching the returned fd's inode. Consumers must call it.
- Locked: nothing is published or served, and the current frame is dropped at lock.

## Not done here

- wlr-screencopy `linux_dmabuf` copies (the `PendingCopy` path) are still not advertised.
  The v3 manager only advertises shm.
- Output unplug is not handled: call `register_output` again to replace a ring, which drops
  its leases. A dead output should be left unregistered when unplugged.
- Perf gate: the extra render is only paid while a ScreenCast consumer exists. Measure the frame
  time with and without a subscriber before shipping.
