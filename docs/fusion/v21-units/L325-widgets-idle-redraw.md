V21-DONE
# L325 widgets idle redraw

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages or rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Quotas stay default off.

## Mission
crates/flamewm-widgets*/src/** (fd): a widget whose displayed values are unchanged since the last sample must not invalidate or redraw; compare the rendered model before projection and skip, and arm the next tick only for widgets that have visible time-varying content.

## Status

Status: landed (source-only; not compiled or tested).

Files changed:
- `crates/flamewm-desktop/src/widgets/samples.rs`: hash uptime using the rendered uptime label, so elapsed seconds that preserve the visible minute/hour text do not advance the sample generation or trigger widget projection.
- `docs/fusion/v21-units/L325-widgets-idle-redraw.md`: record completion and future acceptance observations.

Blockers: compilation and tests are prohibited by the task brief.

Next worst problems found: none confirmed in the examined sample-generation path; `drawn_fingerprint` intentionally accepts 64-bit hash collision risk.

Future acceptance observations (not tests): repeated samples that change uptime seconds but not the formatted uptime string leave the sample generation unchanged; the generation advances when the displayed uptime label changes. Verify visible widget cadence and redraw behavior on both backends in an authorized runtime phase.
