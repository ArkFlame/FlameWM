V21-OPEN
# L677 notification center escape closes

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits or rewording of existing text. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell notification center: verify Escape closes the popup via the existing close path; add if absent.

## Status: partial

- Production source already implements Escape close; no production files changed.
- Evidence: `notification_center.rs:54-57` recognizes only `keyboard.input` with Escape text; `notification_host.rs:585-594` checks it while open and calls `toggle_center`, returning whether the center had focus so Escape may still reach shell popups otherwise.
- Close path: `notification_host.rs:650-665` clears focus/revision/active state, ungrabs the pointer, and destroys the center.
- Related focus path: `notification_host.rs:676-684` shows the center and attempts the pointer grab; failure leaves it open without focus.
- Reviewed functions: `is_escape_key`, `handle_event`, `toggle_center`; sole production caller is `notification_host.rs`.
- Checks: source inspection only; no build or test run, as forbidden.
- Blockers: none found in source. Runtime delivery of Escape and grab behavior remain unverified.
- Next worst problem found: none within this narrow unit.
- Future acceptance observations: with the center open and focused, Escape closes/destroys it; when the center is open but unfocused, it closes while Escape continues to the shell popup; other keys do not trigger this close path.
