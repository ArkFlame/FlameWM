# FlameWM patch to smithay 0.7.0

Upstream: crates.io `smithay` 0.7.0, unmodified except `src/xwayland/xwm/mod.rs` and
`src/xwayland/xwm/surface.rs` (search for "FlameWM patch").

Why: the XWM reparents every managed X11 window into a frame created with the root depth (24). An ARGB
(depth 32) client is then flattened onto that opaque frame, and XWayland marks the whole surface opaque,
so a translucent FlameWM app can never show the scene beneath it. The patch creates the frame with the
client's visual, depth and a matching colormap when the client is depth 32; other windows are unchanged.

Drop this patch when upstream smithay creates ARGB frames for ARGB clients.

## Second patch: ext-session-lock holder tracking (`src/wayland/session_lock/{mod,lock}.rs`)

Why: upstream confirms every `lock` request and honors `unlock_and_destroy` from any lock object, even
after posting `invalid_unlock`, so any client could lock and unlock the session while the real locker
was live. The patch records the confirmed lock object as the holder: a second `lock` while the holder
is alive receives `finished` and never reaches the handler; only the holder's `unlock_and_destroy`
unlocks; a dead holder does not block a new locker (fail-closed but recoverable).
Decision helpers `holder_blocks` and `may_unlock` have unit tests; the protocol wiring has no
end-to-end test (this vendored crate cannot run its own tests offline).

Drop this patch when upstream enforces single-holder semantics.

## Third patch: title read pipelined (`src/xwayland/xwm/surface.rs`, `update_title`)

Why: `update_title` awaited `_NET_WM_NAME` before it even sent the `WM_NAME` request, so every title
notify paid two serial round trips on the XWayland properties connection. The patch sends both
`GetProperty` requests first, then collects replies in the same order; the fallback still applies
only when `_NET_WM_NAME` is absent (`None`), exactly as before. Helper `string_from_property_cookie`
decodes a reply; `read_window_property_string` is unchanged in behaviour.

Drop this patch when upstream smithay pipelines title reads.

## Fourth patch: selection transfer read offset (`src/xwayland/xwm/mod.rs`)

Why: `IncomingTransfer::write_selection` and `OutgoingTransfer::flush_data` ran `split_off(len)` per
chunk, copying the whole remaining buffer each time (a 1 MiB paste moved about 8 MiB; 8 MiB about
512 MiB). Both structs now keep a `sent` read offset; `compact_consumed` releases the consumed prefix only
when everything is consumed or when the prefix is at least `INCR_CHUNK_SIZE` and not smaller than the
pending tail. Error and completion semantics are unchanged: the offset advances before the
`change_property8` call, as the old swap did. Unverified: not built or run (static edit).

Drop this patch when upstream smithay stops copying the remainder per chunk.

## Fifth patch: outgoing selection byte cap (`src/xwayland/xwm/mod.rs`)

Why: `read_selection_callback` appended every readable chunk to `OutgoingTransfer::source_data` with no limit, so a
Wayland selection owner writing to an X requestor that stalls (never deletes the INCR property) grew compositor
memory without bound, and no timer ends the transfer. The callback now ends the transfer (failed
`SelectionNotify` for a non-INCR transfer; for an INCR transfer the stream ends like a clean EOF, no second notify, `DoneReading`, which removes the pipe source and so gives the writer EPIPE; the buffer is released at once) once
`pending() + len` would exceed `MAX_OUTGOING_SELECTION_BYTES` (64 MiB). A larger legitimate paste is therefore truncated at the
cap. Unverified: not built or run (static edit). Not covered: the X-to-Wayland direction
(`read_selection_prop`, INCR accumulation) and any idle timer.

Drop this patch when upstream smithay caps or times out outgoing selection transfers.

## Sixth patch: layer-surface geometry bounds (`src/wayland/shell/wlr_layer/handlers.rs`)

Why: `zwlr_layer_surface_v1.set_size`, `set_margin` and `set_exclusive_zone` stored the client's 32-bit values
verbatim, and `desktop::LayerMap::arrange` (`src/desktop/wayland/layer.rs`, margin, zone and centring math) adds and
subtracts them in plain `i32`. A margin near `i32::MIN`/`MAX`, or an exclusive zone near `i32::MAX` plus a positive
margin, overflows: a panic in a debug build, a wrapped (huge or negative) work area in release (the workspace sets no
`overflow-checks`). `set_size` also turned a `u32` above `i32::MAX` into a negative size that is echoed back
as a huge configure. The three request handlers now clamp to `MAX_LAYER_EXTENT` (65536 logical px): size at most that,
margins in `-65536..=65536`, exclusive zone at most that (the `Exclusive`/`Neutral`/`DontCare` split is unchanged).
A real panel or lock surface is far below 64k px, so no legitimate client is affected. Unverified: not built or run
(static edit); the flamewm side already clamps the resulting zone (`output_layout.rs:330-355`).

Drop this patch when upstream smithay uses checked/saturating math in `LayerMap::arrange` or bounds the requests.

## Seventh patch: ICCCM `WM_STATE` without remapping (`src/xwayland/xwm/surface.rs`, `set_iconic`)

Adds `X11Surface::set_iconic(bool)`, which writes `WM_STATE` (`IconicState` 3 / `NormalState` 1) on the client window
and flushes. It does not map or unmap anything. FlameWM hides a minimized XWayland window in its own scene, so the
window stays mapped under XWayland. The existing `set_mapped(false)` would unmap the frame, and the resulting
`UnmapNotify` reparents the window and calls `unmapped_window`, which FlameWM treats as unmanage. Hence the new method.
Drop this patch if upstream smithay exposes a WM_STATE setter that does not remap.

## Eighth patch: asynchronous (tearing) page flip (`src/backend/drm/surface/{atomic,mod}.rs`, `src/backend/drm/compositor/mod.rs`)

Adds `set_async_flip(bool)` and `async_flip_refused()` on `AtomicDrmSurface`, `DrmSurface` and `DrmCompositor`. While
the request is set, `AtomicDrmSurface::page_flip` ORs `DRM_MODE_PAGE_FLIP_ASYNC` into the non-test commit. The flag is
never applied to modeset commits (`commit`), so only page flips can tear. If the kernel answers `EINVAL` to an async
flip, the surface latches `async_refused`, logs one warning, and queues the same frame on the vsync path, so the frame is
not dropped. The legacy path reports `async_flip_refused() == true` and ignores the request.

FlameWM decides per frame (`drm/mod.rs`, `tearing_flip_mode`) and only requests async for a scanned-out frame whose
fullscreen window (`FullscreenIntent::Requested`) committed `wp_tearing_control` `async`, on a single output, under
`FLAMEWM_TEARING=hinted|forced`. The KWin baseline is `.vendor/kwin-master/src/backends/drm/drm_commit.cpp`
(`PAGE_FLIP_ASYNC` on the commit). KWin first tests the commit with `TEST_ONLY`; this patch has no test step and falls
back on the real commit's `EINVAL` instead. Unverified on real DRM: built and unit-tested only.

Drop this patch when upstream smithay exposes an async page-flip request on `DrmCompositor`.

## Ninth patch: opt-in DRM render timing (`src/backend/drm/compositor/mod.rs`)

Set `FLAMEWM_DRM_RENDER_TIMING=1` before starting the Wayland compositor to emit
`FLAMEWM-DRM-RENDER` lines for successful `render_frame` calls taking at least 16 ms. The first
slow call is reported at most once per ten seconds per rendering thread. The default path does
not read clocks or emit these lines. This is diagnostic instrumentation for #631 and does not
change frame scheduling or input handling.

The wall-time stages are `acquire` for swapchain acquisition and framebuffer export, `assign`
for visible-element and plane assignment including internal plane tests and cursor handling,
`atomic` for the final compatibility test and fallback plus stale-plane cleanup, `draw` for
framebuffer binding and primary rendering or direct-scanout cleanup, and `finalize` for the
remaining frame bookkeeping. `primary_swapchain` indicates that the primary swapchain was
selected, even if no drawing was needed. The output name is included when available. A slow
call may be skipped by the shared per-thread rate limit, and failed calls do not report. These
times cannot distinguish CPU work from driver or GPU waits and do not measure scanout latency.
Use existing session `slow-frame` and kernel logs to correlate the observations.

Drop this patch when upstream exposes equivalent bounded stage diagnostics or when #631 no longer
needs this investigation.

## Tenth patch: damage reset when the buffer size changes (`src/backend/renderer/utils/wayland.rs`)

Why: `RendererSurfaceState::update_buffer` kept the damage of earlier commits when a new buffer of a different size was
attached. Damage is in the pixels of the buffer it was reported against. If a surface shrank (32 px wide to 10 px) and
committed again before a render, the stale 32 px rect reached the cached texture as a `TexSubImage2D` wider than the
texture (`GL_INVALID_VALUE`, width 32 > 10). The new helper `set_buffer_dimensions` resets the damage bag whenever the
buffer size differs from the previous one. `DamageBag::reset` bumps the commit counter, so every consumer that last saw an
older commit gets full-buffer damage. Scale and transform are not part of the change: they do not alter the buffer's pixel
grid, so damage stays valid for the texture. Unit tests `resized_buffer_drops_damage_of_the_old_buffer` and
`unchanged_buffer_size_keeps_damage` are in the same file. Unverified: not built or run (static edit).

Drop this patch when upstream smithay resets or clamps buffer damage on a resize.

## Eleventh patch: split `X11Wm::start_wm` into `prepare` and `attach` (`src/xwayland/xwm/mod.rs`)

Why: `start_wm` waited for X replies on the caller's thread. Xwayland cannot send those replies until the compositor
dispatches Wayland, so when the caller is the compositor loop, the loop waits on a reply that needs the loop. The
flamewm `XWaylandEvent::Ready` handler ran `start_wm` inline and froze in that wait (`FLAMEWM-STALL phase=xwayland`).

What: `X11Wm::prepare(connection) -> Result<PreparedX11Wm, Box<dyn Error + Send + Sync>>` runs every blocking request and
reply in the original order: the connection, atoms, RandR primary, the cursor and root setup, `XSettings`, the XFIXES query
and both selection owners. It holds no loop handle and no `Client`. `PreparedX11Wm` is `Send`, which a compile-time
assertion checks. `X11Wm::attach(prepared, handle, client)` runs the remainder: the `client_scale` lookup, the commit-hook
user data, the `X11Source` and its `insert_source`. `X11Wm::start_wm` is now `prepare` followed by `attach`, so existing
callers are unchanged.

Event ordering: events that `prepare` reads while it waits for replies stay queued inside x11rb. The `X11Source` event
thread calls `wait_for_event`, which returns queued events before it reads the socket, so `attach` loses no `MapRequest`.

Unverified: not built or run (static edit). Drop this patch when upstream smithay offers a non-blocking WM setup.

## Twelfth patch: withdrawn (input-method keyboard pass-through was never shipped)

Status: no code in this tree. A proposed `input_forward_bypassing_grab` and `InputMethodHandle::keyboard_grab_client`
(copies of upstream master's shape) were written for input-method-v2 support, then removed before merge.

Why removed: the manager was to be visible to every unsandboxed client, and any such client that binds it can take the
keyboard grab and read every keystroke, including other applications' password fields. The sandbox filter does not
separate an input method from an ordinary app. Also unverified: not built or run against fcitx5 or IBus, and the
virtual-keyboard path looped when an input method's keys re-entered its own grab (env-switch keyboard). Re-adding needs an
executable allowlist for input-method binaries, a stale-grab fix (smithay's `InputMethodKeyboardGrab::unset` is a no-op,
so `keyboard_grab_client` can report a grab that was released), and a runtime test with a real input method.

## Thirteenth patch: `X11Surface::supports_delete_window` (`src/xwayland/xwm/surface.rs`)

Why: `X11Surface::close` destroys a window whose client does not list `WM_DELETE_WINDOW`. Session logout
asks every application window to close and must never destroy one, so it needs to ask first. The
accessor reads the same protocol list that `close` reads, under the same lock.

Drop this patch when upstream smithay exposes that query, or a close that never destroys.

## Fourteenth patch: cached X11 target atoms for selection paste (`src/xwayland/xwm/mod.rs`)

Why: `X11Wm::send_selection` ran on the compositor loop for every paste of an X11-owned selection. It re-read a
`TARGETS` property, then called `GetAtomName` for each target in turn: one round trip plus one per target (1+k). Rich
content (file lists, PNG, KDE cut) has many targets, so each paste stalled the loop. The re-read also named the
property `TARGETS`, but the owner's reply is stored in `_WL_SELECTION` (the copy-time read consumes it with delete),
so the paste-time read found no atom list; this patch removes that read.

What: the copy-time TARGETS handler keeps `(atom, name)` for each mime-type target in `XWmSelection::targets`. It queues
every name lookup before it reads any reply (one round trip at copy time, not k). `send_selection` looks the mime type up
in that list with no X11 request. `targets` is cleared on every XFixes owner change and when the compositor takes
ownership (`new_selection`). `targets_request` holds the timestamp of the TARGETS request; a reply is kept only when
its time matches it, or is CurrentTime, which an owner that does not echo the request time sends. Every TARGETS
notify that answers the request consumes it, whatever the reply holds, so a missing or malformed list cannot leave
later pastes parked; the pastes parked for that request then close at once (EOF). `targets_request` is recorded only
after `ConvertSelection` succeeds. An owner change (or a clear) drops queued pastes (`XWmSelection::forget_owner`);
the same owner announcing again keeps them, and the reply to its new request starts them.

Paste before the reply: `send_selection` used to fail with `UnableToDetermineAtom` for a non-text mime type whose
TARGETS reply had not arrived yet. It now parks the paste (mime type and fd) in `XWmSelection::pending_sends` and
registers a one-shot calloop `Timer` (`PENDING_SEND_TIMEOUT`, 1 s). An accepted reply calls `flush_pending_sends`,
which starts each parked paste through `start_transfer` (the transfer path that `send_selection` also uses), or drops
it when the owner did not offer that mime type, so the reader sees EOF. A paste still parked after 1 s is dropped by
its timer; a timer whose paste already started finds nothing, and a timer that finds another manager (retired or
newer) leaves its queue alone. If the timer cannot be registered, the paste is removed and the call fails. Text types
never park. The loop never blocks.

Unverified: not built or run (static edit). Drop this patch when upstream smithay caches the owner's targets or reads
the TARGETS reply from `_WL_SELECTION` at paste time.

## Fifteenth patch: X11 geometry in one unit (`src/xwayland/xwm/mod.rs`, new window and unmap)

Why: at a fractional client scale (125%, `set_client_scale`), smithay's `X11Surface::geometry()` and
`configure()` are logical (X pixels divided by the client scale, multiplied again on the way out). Two places
broke that:

- A new window's initial geometry used `to_logical(client_scale as i32)`. The cast truncates 1.25 to 1, so the
  window kept its X pixels as logical and started 25% too large until its first `ConfigureNotify`. Override-redirect
  popups take that same geometry. It now uses the `ConfigureNotify` conversion (`to_f64().to_logical(scale).to_i32_round()`).
- The unmap path reparented the window to the root at the logical origin as if it were X pixels. It now converts
  the origin with `to_client_precise_round` at the client scale.

Unverified: not built or run (static edit). FlameWM's side (`crates/flamewm-wm-wayland/src/xwayland.rs`) now sends
and reads logical geometry; see that file's `managed_x11_geometry`.

Drop this patch when upstream smithay converts the initial geometry and the unmap reparent at the client scale.
