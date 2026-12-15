V21-OPEN
# L733 notification focus scroll into view

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller (avoid signature/return-type changes; verify every referenced symbol exists). No builds/tests/git. Smallest coherent change only. Do NOT rewrite tested comparators/ordering, delete/reorder routing/caches, change tested constants/fields/key semantics; no new Cargo deps; no startup-time connections; no per-item scans in hot paths; no cross-cutting counters; no focus-key hijack; do not change modified F-key passthrough in the terminal; no key-release handlers (use the same phase as sibling handlers); no bare printable-key bindings; no whitespace-only edits; no rewording; never touch flamewm-render-x11 or damage logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell notification center: when keyboard focus moves to a row outside the visible area, scroll it into view via the existing scroll offset; implement only if a scroll offset exists.

## Source evidence (2026-12-13)

- `crates/flamewm-shell/src/notification_host.rs:73` stores `center_focus` but no center scroll offset.
- `notification_host.rs:866-885` handles keyboard focus and refreshes the projection; it does not update scroll state.
- `notification_host.rs:973-998` applies projected nodes through `with_document`; no scroll operation is present.
- `crates/flamewm-shell/src/notification_center.rs:348-419` projects focus-ring visibility only.
- `ui/shell/notification-center.html:17,52` defines a bounded `.nc-list` with `overflow-y:auto` and `data-scroll="nc-list"`, but neither establishes a shell-owned scroll offset nor provides an API for setting one.
- Search of `crates/**/*.rs` for `scroll_to|scroll_offset|scroll.*offset|scroll.*into` found no notification-center scroll-offset owner/API. Existing offsets found belong to audio/network quick controls, not notification center.

## Status

Status: partial (no production code landed; mission's prerequisite is absent). V21-OPEN remains.

Files changed:
- `docs/fusion/v21-units/L733-notif-focus-scroll.md` — source evidence and disposition only.

Blockers: the notification center has a scrollable template region, but no existing notification-center scroll offset or host-facing scroll-to-row mechanism to use. Adding new scroll state/API would exceed “implement only if a scroll offset exists.”

Next worst problems found: none confirmed within this unit's bounded source review.

Future acceptance observations (not tests): determine whether the document/runtime layer can scroll a row into view using its existing scroll state; if a center-owned offset is introduced by another authorized slice, keyboard focus must keep the focused row within the `.nc-list` viewport without changing key cadence or notification ordering.
