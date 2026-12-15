V21-DONE
# L399 wifi scan interval backoff

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-integrations-linux/src/network_manager: periodic RequestScan must back off (e.g. 10s popup open, 60s closed, none while gaming/hidden) and never overlap an in-flight scan. Find the scan timer and fix.

## Evidence
- Current scan initiation: `network_manager/actions.rs::perform_action` applies a 10-second per-device request interval and queues one request per eligible device.
- Root cause: `network_manager/reply.rs::apply_reply` completed the shared scan state on each adapter's first reply (and on any `LastScan` signal), permitting another scan while other adapter requests remained in flight.
- Fix: retain the pending scan state until no `PendingRequest::Scan` remains for that service generation; `LastScan` no longer prematurely clears it.
- Reference search: `.vendor/cosmic-epoch/cosmic-initial-setup/src/page/wifi/mod.rs` is Wi-Fi setup flow, not a periodic scan/backoff precedent; no applicable mechanism used.

## Completion
- Status: landed.
- Files changed:
  - `crates/flamewm-integrations-linux/src/network_manager/reply.rs` — keep multi-adapter scan pending until all queued scan replies settle; ignore LastScan as a completion signal.
  - `docs/fusion/v21-units/L399-wifi-scan-backoff.md` — record source evidence and completion.
- Blockers: no source-level periodic timer exists in this integration; the observed producer is explicit `SystemAction::Scan`. Closed/visible/game-mode scheduling is outside this provider call path and remains unwired.
- Next worst problems found: partial queuing failure in `queue_scan_requests` clears controller pending state while already-queued device requests may still be in flight.
- Future acceptance observations: after a multi-adapter scan request, a second request remains suppressed until replies for every queued adapter have settled; stale-generation replies cannot clear a newer scan; failed requests settle only their generation. A future caller should only issue automatic scans while the popup is visible and not gaming, with a 10-second visible cadence and 60-second closed cadence if required.
