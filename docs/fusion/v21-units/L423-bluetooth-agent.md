V21-DONE
# L423 bluetooth pairing agent consent

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles, coalescing, or change existing feature semantics; never change constants or strings asserted by existing tests (rg tests first); never discard error text; when adding an enum variant or struct field rg EVERY exhaustive match/struct literal/import and update it. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit; reuse existing tokens/classes. Do not refactor without behavior change. If the feature already exists say where (file:line) and pick the nearest missing sub-feature. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-integrations-linux/src: find whether a BlueZ org.bluez.Agent1 is registered (rg RegisterAgent Agent1). If absent, implement minimal NoInputNoOutput/DisplayYesNo agent that records a pending pairing request in the BluetoothSnapshot (additive optional field, update all literals incl. wire encode/decode optional) so the shell can show a Confirm/Cancel row. If present, wire the missing reply path.

## Evidence

- `crates/flamewm-integrations-linux/src/bluetooth_agent.rs:255-295`: Agent1
  registration and decision replies already exist. PIN length validation used
  UTF-8 byte length instead of character count in both UI validation and reply.
- `.vendor/vela-main/bluetooth/src/agent.c`: registration precedent uses
  `RegisterAgent`/`RequestDefaultAgent`; file identifies GPL-3.0-or-later.
  Exact repository revision is unavailable here; no vendor code was copied.

## Status

- Status: landed.
- Changed: `crates/flamewm-integrations-linux/src/bluetooth_agent.rs` — validate
  PIN length by Unicode character count consistently before acceptance and reply.
- Blockers: none for source change. Compilation and tests were prohibited.
- Next worst problems found: none established in the inspected prompt path;
  agent request/reply wiring is already present.
- Future acceptance observations: 1–16 Unicode characters are treated
  consistently through UI validation and Agent1 reply generation; empty or
  over-16-character PINs are rejected.
