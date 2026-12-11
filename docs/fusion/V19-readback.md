# V19 readback cost: screencopy and `with_offscreen_pixels`

Status: DONE for the owned slice (source only, not built, not run). One correctness question is open (byte order, section 3).

## 1. Files changed

- `crates/flamewm-wm-wayland/src/screencopy.rs`: `serve` filters the pending copies in place with `retain` instead of building a second `Vec` through `live_pending`. Same filter, same order, same output; one allocation fewer per readback.

No other file was edited. `render/mod.rs` and `drm/mod.rs` are read-only for this slice; the edits they need are in section 5.

## 2. Mechanism (read from source)

- `with_offscreen_pixels` (`render/mod.rs` ~2344) already reuses its GPU texture and damage tracker through the `OFFSCREEN` thread-local cache (capacity 3). No texture is allocated per frame.
- `xrgb_rows_into` (`screencopy.rs`) already reuses the `XRGB_SCRATCH` thread-local `Vec`. It resizes only when the length changes, so steady-state capture allocates no frame-sized buffer.
- Flip is folded into the row loop (`target = rows - 1 - index`), so it costs no extra pass.
- Zero cost with no capture client: `serve_screencopy_frame` returns before any work when `screencopy_pending` is empty. `capture_frame` calls `request_redraw` only on a real `copy`. The `drm/mod.rs` caller (3260) and `render/mod.rs` caller (2108) pass slices and do nothing else for capture.
- Damage/region: screencopy refuses region capture (`CaptureOutput` only). `copy_with_damage` reports full-frame damage. A damage-only readback would not be valid, because a client `wl_shm` buffer is not guaranteed to hold the previous frame. Not changed.

## 3. Open question: readback byte order (correctness, not performance)

- `with_offscreen_pixels` requests `Abgr8888`, and `screencopy::xrgb_rows_into` assumes memory order R, G, B, A. The existing test `rgba_readback_becomes_xrgb_rows_with_opaque_alpha` pins that assumption.
- `render/backdrop.rs` (~882) says the opposite: "The `Abgr8888` request returned blue-first bytes on this stack (desktop top-left read as [0,0,255] for a red wallpaper)" and switched to `Argb8888`.
- Both cannot hold on the same stack. If the backdrop note is right, screencopy and the PPM dump swap red and blue today.
- Check (needs a run, not done here): show a pure red window, take a screencopy and a `FLAMEWM_WAYLAND_DUMP`, and read the red channel of the top-left pixel. Expect R=255. A B=255 result is a live colour bug in screencopy.
- Once the byte order is known, the cheapest path is a readback whose memory order is already B, G, R, X: `xrgb_rows_into` becomes a row memcpy plus an alpha byte set. That requires the format parameter in section 5 (the PPM dump must keep its own order).

## 4. Measured cost

Not measured: no build or run was allowed for this slice. The largest cost I can see by reading is structural, not in the owned code: each capture renders the whole scene a second time into the offscreen texture (`tracker.render_output` with age 0, `render/mod.rs` ~2376). That is a full extra scene render for every captured frame while a capture client is live.

## 5. Edits needed in read-only files (for the owner of `render/mod.rs` and `drm/mod.rs`)

1. `render/mod.rs` `with_offscreen_pixels`: add a `format: Fourcc` parameter, used for `TargetKey::new`, `renderer.create_buffer` and `copy_framebuffer`. The cache key already includes the texture target, so a format-specific key would also need `format` added to `TargetKey` to avoid reusing a texture of the wrong format.
2. `render/mod.rs` `dump_offscreen` and `serve_screencopy_frame`: pass `Fourcc::Abgr8888` for the PPM dump until section 3 is resolved, and the chosen format for screencopy.
3. `render/mod.rs` `serve_screencopy_frame` (~2468): `std::mem::take` then `live_copies` allocates a second `Vec`. Filter the taken `Vec` in place (`retain`) to match the screencopy change.
4. Largest saving, larger change: reuse the frame the scene just rendered (or the scanout target) for screencopy instead of a second full-scene render into `OFFSCREEN`. This needs a render-order decision in `drm/mod.rs`, so it is listed, not done.

## 6. Risks

- The `serve` change has no build or test run. It is a `Vec` filter with the same predicate, types checked by reading (`Vec<PendingCopy>`, `retain` closure takes `&PendingCopy`, `live` moves into `fail` and the loop as before).
- `live_pending` is still used by `fail` and `live_copies`, so it is not dead code.
- Nothing here changes the pixels written to a client buffer.

Gates: none run (no build or test allowed for this worker). Evidence for a PASS requires the section 3 red-window capture.
