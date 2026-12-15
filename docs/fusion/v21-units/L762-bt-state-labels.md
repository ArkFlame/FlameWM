V21-DONE
# L762 connections bluetooth state labels

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~60 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, existing key semantics; no new Cargo deps; no startup-time connections; no optimistic success states; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md sections 4-6 and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part first. Write file:line evidence BEFORE editing. If no safe gap after max 10 files, record the exact missing piece and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Same for the Bluetooth tab: powered off, no adapter, rfkill blocked, discovering labels from existing BluetoothSnapshot fields; add missing labels only.

## Evidence before edit
- `crates/flamewm-shell/src/projection/network.rs:979-1008`: `bluetooth_row_status` already surfaced blocked and powered-off statuses, but returned `None` for no adapter, causing `project_bluetooth_row` at lines 1133-1142 to hide the status row.
- `crates/flamewm-api/src/system.rs:437-445`: `BluetoothSnapshot` only exposes `available`, `powered`, `blocked`, and `devices`; there is no discovering field in the authoritative snapshot.
- `FLAMEWM_V0.0.21_UI_REFERENCE.html:18`: Bluetooth tab includes an inline radio/status area; reference is sample-only.

## Status
- Status: partial
- Files changed:
  - `crates/flamewm-shell/src/projection/network.rs` — show a truthful “No adapter” line instead of hiding status when no adapter is present.
- Blockers: `BluetoothSnapshot` has no discovery state; adding a discovery label from existing snapshot fields is impossible without changing the authoritative data contract.
- Next worst problems found: existing `bluetooth_row_tests::absent_adapter_hides_row_and_offers_no_action` expects the now-obsolete hidden-row behavior and needs a future fixture update; discovering state needs a real snapshot field and producer before it can be projected.
- Future acceptance observations: no adapter presents “No adapter”; powered-off state presents “Off”; rfkill presents “Blocked by radio switch”; discovery presents a label only after authoritative discovering state is carried in the snapshot.
