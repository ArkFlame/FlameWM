# L130 calendar projection ownership request

The assigned paths do not contain the live calendar projection owner. Please
extend L130 ownership to:

- `crates/flamewm-shell/src/calendar.rs` for any calendar state/cache type;
- `crates/flamewm-shell/src/projection/calendar.rs` for differential projection;
- `crates/flamewm-shell/src/quick_controls/host/projection.rs` and
  `crates/flamewm-shell/src/quick_controls/host/snapshot.rs` only if required
  to carry/reset the per-open-surface projection cache or adjust the call.

Requested behavior: retain prior projected calendar identity/state for the
calendar surface and compare it to the next projection. An unchanged projection
must issue no text, visibility, foreground, or background mutations. In Days
view, update only cells whose displayed date identity, day label, or
current/adjacent-month foreground changed; on a today change, clear the prior
today marker and paint the new one without rewriting other unchanged cells.
Months and Years views must similarly update only changed labels/style and
their relevant today tile. Reset or invalidate the retained projection on
surface close/reopen and view changes so stale markers cannot survive.

Keep the current document IDs and calendar action semantics. The projection
cache must be tied to the calendar surface lifecycle, not stored in a global
cache or reused across unrelated documents. Preserve invalid-date error
behavior and ensure partial document-write failure does not mark an incomplete
projection as fully committed. The current `project_calendar` caller is the
Calendar arm in `quick_controls/host/projection.rs`; its inputs come from
`HostSnapshot.calendar` plus `local_date()`.

Evidence: `projection/calendar.rs:26-117` currently mutates view visibility,
tab styling, headings, and every day/month/year tile on every invocation;
`quick_controls/host/projection.rs:125-129` is its live caller;
`quick_controls/host/run.rs:28-87` owns the open-calendar midnight wake.
`calendar.html` already provides stable IDs for 42 day cells and 12 month/year
tiles. No applicable calendar implementation was found in the inspected
`.vendor/plasma-desktop` tree, so no upstream behavior was adopted.
