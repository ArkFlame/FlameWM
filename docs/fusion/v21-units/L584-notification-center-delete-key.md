V21-DONE
# L584 notification center escape and clear keys

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/notification_center.rs: verify keyboard Delete removes the focused notification and Ctrl+Shift+Delete or equivalent clears all via the existing Clear all command; implement the missing one using Command enum, exhaustive matches updated.

## Evidence before edit
- `crates/flamewm-shell/src/notification_center.rs:452-465` parses typed key data but discards modifiers; it maps only bare `Delete` to `KeyAction::Dismiss` and has no clear-all keyboard result.
- `crates/flamewm-shell/src/notification_host.rs:865-893` dispatches only Focus, Dismiss, and InvokeDefault keyboard actions; Clear already has the real implementation in `apply_center_command` at lines 751-767.
- `crates/flamewm-shell/src/launcher.rs:382-388` exposes `parse_typed_key` as `(modifiers, key)`, and `:394-400` checks modifiers as `+`-separated tokens.
- `ui/shell/notification-center.html:47` exposes the existing `notification.center.clear` command.
- Reference scan: `.vendor/**` had no relevant matching notification-center source in the bounded `rg notification_center` search; no vendor behavior was used.

## Status: landed
- `crates/flamewm-shell/src/notification_center.rs` — maps Ctrl+Shift+Delete directly to a clear-all keyboard action, independently of row focus.
- `crates/flamewm-shell/src/notification_host.rs` — routes that keyboard action through the existing `Command::Clear` behavior.
- `docs/fusion/v21-units/L584-notification-center-delete-key.md` — records source evidence, outcome, and future acceptance observations.
- Blockers: none; source-only brief forbids builds and tests.
- Next worst source-confirmed problems found: none assessed beyond this bounded keyboard path.
- Future acceptance observations: Ctrl+Shift+Delete clears active notifications and history even without row focus; bare Delete dismisses the focused row; other shortcuts and unfocused Delete do not act.
