# L83 IPC acknowledgement-order hub request

The implementation cannot be wired within the assigned control-core paths:
`crates/flamewm-control-dbus/src/lib.rs` handles each `DesktopMarqueeUpdate`
inline, dispatches it immediately, and creates that request's D-Bus reply before
returning from the message callback. The hot sender authorization is in the same
file. There is no core dispatch/coalescing caller to wire, and
`crates/flamewm-control-core/src/mutations.rs` is explicitly excluded.

Requested scope extension: authorize
`crates/flamewm-control-dbus/src/lib.rs` for this unit. Implement a bounded,
per-sender staging path for `DesktopMarqueeUpdate` only, retaining every
request's reply obligation and preserving begin/update/end order. The core
coalescer must retain the latest update as a trailing delivery and report
completion truthfully to all associated reply obligations; it must not claim an
intermediate update was applied if it was superseded. Keep begin/end and other
actions ordered and uncoalesced, and preserve existing sender ownership checks.
Do not add an unused core helper.

Acknowledgement semantics for superseded updates must be agreed before code:
the current synchronous handler returns each dispatch's result, while a
coalesced batch can apply only its trailing state. No code was added pending that
contract and path authorization.
