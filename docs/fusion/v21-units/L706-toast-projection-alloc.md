V21-DONE
# L706 shell notification toast projection audit

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields or existing key semantics; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation/focus keys; no bare printable-key bindings; no whitespace-only edits; no rewording existing text; do not touch flamewm-render-x11 damage logic. Double-check every pattern compiles (Option vs tuple returns). Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

Evidence before source edit: `crates/flamewm-shell/src/notification_host.rs:1174-1200`
reprojects when the active view changes; unrelated changes (such as progress) still call
`display_text` for unchanged app/summary/body/action labels, allocating `String`s. The calls use
`document.text`, while `UiDocumentAccess::text_ref` reaches `RuntimeDocument::set_text_ref`
(`crates/flamewm-ui-document/src/template.rs:491-493`,
`crates/flamewm-render-core/src/model/document.rs:497-525`), which compares before allocating.
`NotificationView` derives equality and includes progress/actions/image
(`crates/flamewm-integrations-linux/src/notifications.rs:104-120`).
Reference-first scan: `.vendor/cosmic-epoch` contained no `toaster*.rs` or notification QML
implementation matching this native toast projection; no upstream behavior was adopted.

## Mission
crates/flamewm-shell: notification toast/center projection: find per-tick String allocations for unchanged content and gate on a changed compare; one fix.

Status: landed (source-only; uncompiled and untested).

Files changed:
- `crates/flamewm-shell/src/notification_host.rs`: toast text projection now borrows untruncated
  labels and uses `text_ref`'s unchanged-value comparison; only clipped labels allocate.
- `docs/fusion/v21-units/L706-toast-projection-alloc.md`: recorded source evidence and outcome.

Blockers: none for source implementation. Compilation and tests were prohibited by the brief.

Next worst source-confirmed problem: changing a toast's progress still reconstructs/project-calls
its unchanged text labels (the new borrowed compare removes their allocation, but those bounded
string scans and calls remain); assess only if this projection becomes a measured hot path.

Future acceptance observation: when a toast update changes only progress, existing label values
remain unchanged and document text revisions/damage stay unchanged; clipped labels preserve the
same Unicode-safe ellipsis behavior.
