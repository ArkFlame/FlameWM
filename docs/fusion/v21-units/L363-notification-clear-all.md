V21-DONE
# L363 notification dismiss all

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell and notification center: a Clear all action that dismisses every notification through the existing dismiss path in one batch with a single reprojection; hidden when empty. Wire the missing parts.

## Status: landed

- `crates/flamewm-shell/src/notification_host.rs`: clear-all snapshots active notifications, dismisses each through `NotificationProvider::dismiss`, clears history, drains close updates, then ticks once for the combined projection.
- `crates/flamewm-shell/src/notification_center.rs`: projects the clear control visible only when the center has notification groups.
- Blockers: none for source changes. Build and runtime verification are prohibited by this assignment.
- Next worst problems found: none confirmed in this narrow clear-all path.
- Future acceptance observations: clear all should emit the standard dismissed close for each active notification, leave active/history state empty, hide the control, retain Do Not Disturb and mute preferences, and reproject the center once for the batch.
- Evidence: `.vendor/vela-main/shell/qml/NotificationCenter.qml` (Vela source revision unknown; git inspection prohibited), around lines 163–168 uses “Clear all” and hides it when history is empty. `.vendor/vela-main/LICENSE` identifies GPL-3.0-or-later. This behavior was used only as precedent; no code was copied.
- Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, and `no-adhoc-scripts`; read repository architecture, V21 handoff, notification host/provider, center projection, and current template. No reference revision could be established without prohibited git.
- Verification: source inspection only; nothing was compiled or tested.
