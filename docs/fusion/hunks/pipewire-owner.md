# PipeWire stream owner for ScreenCast (design, not yet built)

Status: design only. No stream is created. `Start` is refused (response 2) in
`crates/flamewm-screenshot/src/screencast.rs`, and `flamewm.portal` advertises Screenshot only.
This file is the contract the owner must meet before ScreenCast may be advertised (S5).

## Audit of the current surface (V9-44/45)

| Area | Owner | State |
| --- | --- | --- |
| `flamewm.portal` `Interfaces` | `packaging/xdg-desktop-portal/` | Screenshot only. Correct. Guarded by `check-portal-routing.sh`. |
| `flamewm-portals.conf` | same | No ScreenCast route. Correct. |
| `CreateSession`, `SelectSources` | `screencast.rs` + `screencast/session.rs` | Real session table. Response 0 with handle. |
| `Start` | `session.rs` `start` + `CaptureGate` | Always `FailClosed`. Response 2. No stream. |
| `Session.Close` | `screencast.rs` `answer` | Implemented; non-owner gets `UnknownObject`. |
| Request cancel (`Request.Close`) | none | No Request object is exported, so a frontend cancel has no target. Harmless while Start is refused; required before S3. |
| Caller vanish | `observe_signal` on `NameOwnerChanged` | Implemented, trusted only from the bus daemon. |
| Session idle timeout | `session::IDLE_TIMEOUT` (300 s), swept in `answer` | Added in this slice. Started sessions are kept. |
| Lock revocation | `Backend::lock_transition` | Implemented but NOT CALLED. No `LockState` source exists in the crate. Gap. |
| Consent | `ConsentSource` trait | No implementation. Gap; `FailClosed` is the only gate. |
| Frame delivery gate | `SessionTable::delivery_allowed` | Defined; the frame sink must call it before every pull (S2). |
| PipeWire wire codec | `crates/flamewm-pipewire` | Codec only (native protocol, pods, params). No connection, no stream owner. |

## Required owner behaviour (in order)

1. Lock source: a `LockState` implementation fed by the session lock signal. On every lock
   transition call `Backend::lock_transition` and tear down every Started stream. Until this
   exists the lock check in `delivery_allowed` is the only guard.
2. Consent source: a `ConsentSource` that asks the user per `Start` (never cached). Denial leaves
   the session `Selected` (already the table behaviour).
3. Request objects: export `org.freedesktop.impl.portal.Request` on each reply-owing call and
   honour `Request.Close` as a cancel. Cancel after `Start` ends the stream and the session.
4. PipeWire stream: one PipeWire core connection per owner; create a stream per `Started`
   session with `SPA_PARAM_EnumFormat` from `flamewm-pipewire::param`; push frames through
   `frame_sink::feed_one` gated by `FramePacer`. Stream state errors close the session.
5. Teardown: `Session.Close`, owner vanish, lock transition and idle expiry all must stop the
   stream before the slot is freed.
6. Only after a routed run proves frames (S5): add `org.freedesktop.impl.portal.ScreenCast` to
   `Interfaces` and a `ScreenCast=` route to `flamewm-portals.conf`, and change
   `check-portal-routing.sh` in the same commit.

## Typed interface stub

```rust
// Intended home: crates/flamewm-screenshot/src/screencast/stream.rs (not created yet).
// Not compiled. Each trait is consulted by the session table; none is implemented here.

/// Stream lifecycle owned by the PipeWire connection.
pub trait StreamOwner {
    /// Creates a stream for a `Started` session. Returns the node id for the `Start` reply.
    fn open(&mut self, handle: &str, opts: SelectOpts) -> Result<u32, StreamError>;
    /// Stops and destroys the stream. Must be idempotent.
    fn close(&mut self, handle: &str) -> bool;
    /// Stops every stream (lock transition, shutdown).
    fn close_all(&mut self) -> usize;
}

pub enum StreamError {
    NoConnection,
    FormatRejected,
    Refused(Refusal),
}

/// Cancellation of a reply-owing call (Request.Close).
pub trait RequestCancel {
    fn cancel(&mut self, request_handle: &str, owner: &str) -> bool;
}
```

## Verification required before S5

- Unit: lock transition closes every Started session and its stream (`lock_transition` caller
  exists in `portal.rs`, asserted by a test that counts closed streams).
- Unit: `Request.Close` after `Start` returns the session to no slot.
- Routed run: `busctl --user call` on `org.freedesktop.impl.portal.desktop.flamewm` with
  CreateSession, SelectSources, Start; a frame is pulled through `FramePacer`; read the frame.
- `check-portal-routing.sh` flips from "does not advertise" to "advertises" only in that commit.
