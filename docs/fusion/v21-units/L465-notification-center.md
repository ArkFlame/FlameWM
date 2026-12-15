V21-DONE
# L465 notification center

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, caches, scratch buffers, throttles, identity checks or change existing feature semantics; never change constants/strings asserted by existing tests (rg tests first); when adding a variant/field rg EVERY exhaustive match/literal/import and update it, and every new field must have a real consumer. Edit only templates the code actually loads (rg the include_str!/loader first, never ui/index.html). Walk the feature list in order: for each item rg whether it already exists end to end; implement the FIRST missing one and stop. If all exist, name the evidence file:line for each. Docs-only is a failure when something is missing. Append Status, changed paths, next to this file; V21-DONE only if code landed or all items are evidenced present.

## Mission
crates/flamewm-shell notification center and toasts features in order: (1) per-app grouping header with count; (2) a Do Not Disturb toggle that suppresses toasts but still records history, reflected in the tray icon tooltip; (3) toast action buttons route the action id back to the sender via the existing notification provider API; (4) toast hover pauses expiry.

## Evidence
- `crates/flamewm-shell/src/notification_center.rs:167-212` groups history entries by application; `:369-371` projects the application name and count, and the loaded template defines matching header/count nodes at `ui/shell/notification-center.html:54-58`.
- `crates/flamewm-integrations-linux/src/notification_history.rs:119-139` records every notification before applying popup policy; the notification provider's `:862-866` history write is separate from `:866` toast activation.
- No notification-specific local vendor precedent was used.

## Status: partial
- Landed: DND state is read from the existing provider and projected as the tray notification button's `title` attribute on both horizontal and vertical panel templates.
- Files changed:
  - `crates/flamewm-shell/src/notification_host.rs` — exposes the provider's current DND state to shell integration.
  - `crates/flamewm-shell/src/startup.rs` — updates each existing panel's notification title only when DND changes.
  - `ui/shell/panel.html` — supplies the default notifications/DND-off title.
  - `ui/shell/panel-vertical.html` — supplies the same default title for vertical panels.
- Blockers / residual risk: no runtime or renderer check was permitted, so actual pointer-tooltip presentation and refresh behavior are unverified; a panel recreated while DND remains unchanged may retain the template default until the DND value changes.
- Next worst problems found: notification action invocation appears wired from parsed center slots through `NotificationHost::invoke_center_item` to the existing provider API; this later feature was not investigated end to end because the ordered unit requires stopping after feature 2.
- Future acceptance observations: verify tooltip text on both panel orientations after toggling DND; confirm notification history continues recording suppressed events and the existing critical-urgency policy remains intentional.
- Verification: source inspection only; no build, test, app launch, or runtime check.
