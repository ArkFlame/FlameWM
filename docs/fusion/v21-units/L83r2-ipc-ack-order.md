V21-OPEN
# L83r2-ipc-ack-order

## Ownership (EXTENDED by parent; this answers your hub request)
Sole writer: crates/flamewm-control-dbus/src/lib.rs (authorized now) and crates/flamewm-control-core/src/lib.rs (read mostly; edit only if a helper is required). Not mutations.rs. Another worker edited control-dbus earlier and is finished; re-read before each edit.

## Agreed ack contract (do not ask again)
control-core/src/lib.rs:241 documents DesktopMarqueeUpdate as "Coalesced by the sender; no reply expected". So: a superseded update is acknowledged immediately with the same Ok the handler would return (it carries no result data); only the latest pending update per sender is delivered, as a trailing delivery on the next flush point (next non-update request from that sender, or the existing loop tick/idle hook). Begin/End and every other request flush the pending update first, then run in order. Bound: one pending rect per sender. Sender authorization checks stay before staging.

## Steps
1. In control-dbus/src/lib.rs find the message callback handling DesktopMarqueeUpdate (rg DesktopMarqueeUpdate).
2. Add a per-sender `pending_marquee: Option<Rect>` in the existing handler state; on Update stage it, reply Ok at once.
3. Add flush on: any other request from that sender, and the handler's existing periodic/idle entry (rg for a tick/timeout in the file; if none, flush at the start of every callback).
4. Set marker V21-DONE and list files, plus honest note that nothing compiled.

## Evidence
