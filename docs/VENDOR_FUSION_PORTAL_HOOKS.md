# Vendor FUSION portal hooks: dmabuf frame source

Owner of this note: the ScreenCast portal slice (`crates/flamewm-screenshot`). Plan:
`docs/VENDOR_FUSION_PORTAL_PLAN.md` (S0 to S5). Status: S0/S1 host-tested; `Start` is still
refused (response 2, no streams) until a PipeWire stream owner exists (S3/S4). Nothing here
advertises ScreenCast in `packaging/xdg-desktop-portal/flamewm.portal`.

Verification status of this slice: `cargo` was not run (instruction for this slice). Every
claim below is UNVERIFIED until a gate runs `.agents/runtime/pk-build-scheduler.sh` style host
`test --offline` on `flamewm-screenshot`.

## What landed in `crates/flamewm-screenshot`

1. `src/screencast.rs`: `NameOwnerChanged` watch.
   - `OWNER_WATCH_RULE` is the match rule. `src/portal.rs` `watch_owner_changes` adds it once in
     `serve()`, right after `own_name`.
   - `name_owner_lost(items)` returns the unique name (`:` prefix) when `new_owner` is empty.
     Shape mirrors `flamewm-control-dbus` `name_owner_lost` (the requested
     `flamewm-shell/src/startup.rs` has no such function; the tested pattern is the control-dbus one).
   - `Backend::observe_signal(message)` and `Backend::owner_vanished(owner)` call
     `SessionTable::close_owner`, which frees the `MAX_SESSIONS` (16) slots.
   - `portal.rs` `handle_session` calls `observe_signal` on every non-object-path message.
2. `src/screencast/frame_sink.rs`: dmabuf seam.
   - `FrameRef::Dmabuf` now carries `width` and `height` (a dmabuf without size is unusable).
   - `trait DmabufFrameSource { export_formats, next_dmabuf, release }`.
   - `struct DmabufFrame { fd: OwnedFd, width, height, stride, modifier }`.
   - `feed_dmabuf(source, sink, delivery)`: session check, then negotiation, then one pull, then
     `release` on every path after a successful pull. Shm-only producers keep `feed_one`.

## Boundary: why the compositor cannot implement the trait yet

`crates/flamewm-screenshot` has `src/main.rs` and no `[lib]` target. `flamewm-wm-wayland`
(`[lib]`, `src/screencopy.rs`) therefore cannot `impl` a trait that lives in the screenshot
binary. The trait must move to a library both crates can depend on. Required owner decision:

- Preferred: new crate `crates/flamewm-frame-source` (`[lib]`, std only). It owns `FrameFormat`,
  `DmabufFrame`, `DmabufFrameSource`, and the `SinkError`/`FrameRef` types the consumer needs.
  `flamewm-screenshot/src/screencast/frame_sink.rs` then `pub use`s them and keeps `feed_dmabuf`.
- Alternative: `flamewm-api` (typed facades). Rejected by default: it would widen the API surface
  for a portal-only concern.

Until that move lands, the screenshot side is complete and tested, and the compositor side is
the hook below (no compile target yet).

## Hook text for `crates/flamewm-wm-wayland/src/screencopy.rs` (NOT owned here)

Add to `Cargo.toml` of `flamewm-wm-wayland`: `flamewm-frame-source = { path = "../flamewm-frame-source" }`.

Exact hook (to paste; names verified against this file's current items: `PendingCopy`,
`FrameData`, `State`, `VERSION = 3`, `Xrgb8888` only today):

```rust
use flamewm_frame_source::{DmabufFrame, DmabufFrameSource, FrameFormat};
use std::os::fd::OwnedFd;

/// Exports the output's scanout buffers as dmabufs for zwlr_screencopy v3 `linux_dmabuf` copies.
/// Owned by the screencopy state; the portal path reaches it only through `DmabufFrameSource`.
pub struct DmabufExport {
    /// One entry per (fourcc, modifier) the GPU can import for this output, preferred first.
    pub formats: Vec<FrameFormat>,
    /// Frames whose `copy` waits for a dmabuf buffer; drained by `next_dmabuf`.
    pub pending: Vec<PendingCopy>,
}

impl DmabufFrameSource for DmabufExport {
    fn export_formats(&self) -> Vec<FrameFormat> {
        self.formats.clone()
    }

    fn next_dmabuf(&mut self) -> Result<DmabufFrame, String> {
        // Take one pending frame, render the output into its dmabuf, and return the fd.
        // Fails with a message (never panics) when no frame is pending or import fails.
        Err("no dmabuf copy pending".to_owned())
    }

    fn release(&mut self, frame: DmabufFrame) {
        // Dropping `frame.fd` closes the fd. Then send `ready` (or `failed`) for the copy.
        drop::<OwnedFd>(frame.fd);
    }
}
```

Also in `State` (screencopy.rs, `impl Dispatch<ZwlrScreencopyFrameV1, FrameData>`): when a client
asks for a dmabuf buffer, advertise it with `linux_dmabuf(format, width, height)` at
`VERSION >= 3` before `buffer_done`. Protocol event names and argument order must be checked
against the pinned `wlr-screencopy-unstable-v1.xml` before writing the handler (UNVERIFIED here).

Not in scope for the hook: `ext-image-copy-capture-v1` (`dmabuf_device`, `dmabuf_format`) is the
newer path; add it only after the wlr path is proven.

## Pending owner work (ordered)

1. Owner decision: create `crates/flamewm-frame-source` (see Boundary).
2. Implement `DmabufExport` per the hook above in `flamewm-wm-wayland`.
3. Host test: `feed_dmabuf` against `DmabufExport` with a fake GPU import (no compositor).
4. S3: PipeWire owner crate (`docs/VENDOR_FUSION_PORTAL_PLAN.md` section 4). Only then may `Start`
   return a node id. Until then `Start` stays response 2 with no streams.
5. Routed run on a private bus, then S5 (advertise ScreenCast in `flamewm.portal`).

## Security notes carried into the hook

- `release` must run on every path (the sink may refuse). `feed_dmabuf` already guarantees it.
- A dmabuf fd is never sent anywhere except the sink; no temp files.
- Lock: `delivery_allowed` is checked before `next_dmabuf`; a locked session pulls nothing.
