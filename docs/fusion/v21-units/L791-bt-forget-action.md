V21-OPEN
# L791 connections tab Bluetooth forget action

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. A feature that is fully wired end to end, up to ~120 changed lines across at most 3 files. Do NOT change signatures/return types of shared fns, tested comparators, constants, existing key semantics; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant sections first. Write file:line evidence of the missing piece BEFORE editing. If after max 10 files the piece exists already, record that and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Handoff section 4: Bluetooth device Forget/remove. rg for existing BlueZ RemoveDevice in crates/flamewm-integrations-linux and the Bluetooth row actions in crates/flamewm-shell; if the backend op exists but no row action/menu entry routes to it, wire the action; if neither exists add the smallest end-to-end path using the existing BlueZ helper patterns.

## Evidence
- `crates/flamewm-integrations-linux/src/bluetooth.rs:186-208` serializes `DeviceOp::Remove` as BlueZ `Adapter1.RemoveDevice` with the validated device object path.
- `crates/flamewm-shell/src/projection/network.rs:1145-1224` projects paired-device rows and a Forget/Confirm control, tied to address and system revision.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:369-400` routes the Forget control, checks availability/power, resolves the paired-device slot, and requires confirmation before enqueueing.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:226-260` validates confirmation and creates `BluetoothDeviceOp::Remove` for the resolved row action.
- No production changes were needed: the requested end-to-end remove operation and confirmed row control already exist.
- Reference search in `.vendor/**` found no relevant BlueZ forget-action precedent; no upstream choice was adopted. The supplied UI reference has no Forget match.

## Status
- Status: partial (requested behavior already present; no defect found to repair).
- Files changed: this unit file only — recorded source evidence and verification limits.
- Blockers: none; no edit to production source was justified.
- Next worst problem found: none assessed; this bounded unit did not inspect other Bluetooth lifecycle behavior.
- Future acceptance observations (not tests): paired row exposes Forget; first activation requires confirmation; confirmed activation targets the selected paired device and BlueZ removes it; unavailable, unpowered, changed-revision, and stale-row cases do not act.
- Nothing was compiled or tested, as required.
