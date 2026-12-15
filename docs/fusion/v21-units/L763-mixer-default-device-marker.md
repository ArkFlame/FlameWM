V21-OPEN
# L763 mixer default marker

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~60 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, existing key semantics; no new Cargo deps; no startup-time connections; no optimistic success states; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md sections 4-6 and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part first. Write file:line evidence BEFORE editing. If no safe gap after max 10 files, record the exact missing piece and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
 Mixer Devices list: current/default marker per device from AudioEndpointSnapshot.is_default (flamewm-api system.rs); find the device row projection (crates/flamewm-shell/src/taskbar/status/audio.rs or quick_controls) and add a visible marker text only if missing and a node exists or can be added in the template actually loaded.

## Source evidence

- `crates/flamewm-shell/src/taskbar/status/audio.rs:242-260, 296-337`: `ordered_endpoints` keeps the default sink ahead of other sinks and inputs; `visible_rows` applies the same order and maps visible endpoint snapshots through `RowSource::from_endpoint`.
- `crates/flamewm-shell/src/taskbar/status/audio.rs:555-575`: `RowSource::from_endpoint` preserves `endpoint.is_default` in `selected` for both sink and source devices.
- `crates/flamewm-shell/src/projection/audio.rs:71-85, 112-139`: `project_audio_full` projects the `visible_rows` output, appends ` · Default` to selected labels and shows the `-default` node only for non-default sinks.
- `ui/shell/audio.html:49-59, 63-71, 75-83, 87-95`: the loaded four-row template provides label nodes and output-default action nodes for each row.
- `docs/fusion/V21-HANDOFF.md:86-88`: Devices should show current/default markers for output and input endpoints.
- `FLAMEWM_V0.0.21_UI_REFERENCE.html:19`: reference mixer also displays `Default` under output and input names.
- `.vendor/**` was not present, so there is no available vendor source revision/license precedent.

## Status: partial

No production defect found: default state flows from `AudioEndpointSnapshot.is_default` into `RowSource.selected`, then into visible text in the actual loaded template for both default output and input. The non-default sink action is also correctly distinguished. Keep `V21-OPEN`; no production code was changed.

Files changed:
- `docs/fusion/v21-units/L763-mixer-default-device-marker.md` — recorded source evidence and disposition.

Blockers: none; requested behavior is already present.

Next worst problems found: none investigated beyond this assigned marker path.

Future acceptance observations (not tests): default output and input rows visibly say `Default`; a non-default output lacks that label and offers the default-output action; the current default output does not offer its own default action.
