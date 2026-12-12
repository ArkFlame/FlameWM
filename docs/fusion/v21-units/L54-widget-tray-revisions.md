V21-DONE
# L54-widget-tray-revisions

## Ownership
flamewm-desktop widgets, flamewm-shell taskbar/status clock/calendar/tray.

## Mission
Update only changed displayed values; no hidden/covered sampling; no duplicate timers; revision-gated projection.

## Handoff sections
9 (G01)

## Evidence

- Route: `flamewm-source-first`; loaded `flamewm-rust-systems`, `flamewm-reference-mining`, and `no-adhoc-scripts`.
- Read assigned handoff sections 3-12, current widget sampling/lifecycle/sync/render source, and current shell calendar/status projection.
- Changed `crates/flamewm-desktop/src/widgets/samples.rs`: made the uptime display-boundary calculation remainder-based, avoiding overflow for saturated/untrusted uptime values while preserving its current minute/hour cadence.
- Reference review: `.vendor/` contains the named desktop corpora, but no widget boundary-arithmetic precedent was needed for this local arithmetic correction; no reference code was copied.
- Version command was not run because `scripts/version` invokes prohibited Python.
- Source-only constraints honored: no build, test, formatter, app, session, profiler, installer, or git command was run.

## Status

- Status: landed (source edit; unverified).
- Files changed:
  - `crates/flamewm-desktop/src/widgets/samples.rs` — avoid overflow when calculating next uptime display boundary.
  - `docs/fusion/v21-units/L54-widget-tray-revisions.md` — record evidence, delivery, and follow-up.
- Blockers: prohibited builds/tests leave compilation and behavior unverified; no observed defect in hidden/covered sampling or sample revision gating from the inspected paths.
- Next worst source-confirmed problem: `custom_needs` reparses custom widget templates in scheduler and sync paths; consider caching parsed needs alongside the widget revision if source/API ownership permits.
- Future acceptance observations (not tests): uptime display remains unchanged at ordinary minute/hour boundaries; a saturated uptime sample does not panic or wrap its next deadline; custom widget clock/stat fields update at their actual cadence, and covered widgets cause no sample I/O.
