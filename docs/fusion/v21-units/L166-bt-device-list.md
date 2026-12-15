V21-OPEN
# L166-bt-device-list

## Ownership
May edit crates/flamewm-shell/src/quick_controls/**, projection/bluetooth.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Bluetooth tab device list: paired vs nearby sections, battery %%, connect/disconnect/forget actions wired to BlueZ, no repaint when scan results repeat.

## Evidence

- Route loaded: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`, and
  `no-adhoc-scripts`. Workspace version read from `Cargo.toml`: `0.2.48`, Rust edition 2024,
  MSRV 1.89.
- Read `AGENTS.md`, V21-HANDOFF sections 3–12, `docs/ARCHITECTURE.md`, `.opencode/HARNESS.md`,
  `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, and `.agents/JOBS.md`.
- Current API evidence: `crates/flamewm-api/src/system.rs:283-315,406-425`; Bluetooth device
  actions are Pair/SetTrusted/Remove and device snapshots carry path/address/name/paired/trusted/
  connected only. No battery or adapter/device discovery data is represented.
- Current UI/action evidence: `crates/flamewm-shell/src/projection/network.rs:941-969,1027-1048`
  chooses one primary device for trust; `quick_controls/host/audio_input.rs:186-192` routes that
  trust toggle; `ui/shell/network.html:73` has only one aggregate Bluetooth row and trust action.
  Thus paired/nearby list and connect/disconnect/forget controls are not wired.
- Repeated-snapshot evidence: `quick_controls/host/tick.rs:176-200` compares Bluetooth values
  before popup reprojection; unchanged Bluetooth contents do not require a projection. No
  source-confirmed repeat-scan repaint defect found inside owned files.
- Reference-first lookup found no BlueZ/Bluedevil/plasma-nm implementation in the available
  `.vendor` file listing. No upstream mechanism or code was used; reference revision/license is
  therefore not applicable.
- Read `docs/fusion/v21-units/L166-bt-device-list.hub.md`; it specifies the exact API, BlueZ,
  projection, template, and action-routing changes needed beyond this unit's ownership.
- Blocker: the missing data/action contracts and template/projection owners are shared hubs
  outside this unit's ownership. Exact parent request is in
  `docs/fusion/v21-units/L166-bt-device-list.hub.md`. No production code change was safe or
  complete within the authorized owned paths; leave `V21-OPEN`.

## Status

Partial — source scan confirmed the assigned feature is not implemented, but all useful changes
require shared API, BlueZ integration, projection, and template ownership. No owned-path production
edit made.

## Files changed

- `docs/fusion/v21-units/L166-bt-device-list.hub.md` — exact coordinated shared-hub request.
- `docs/fusion/v21-units/L166-bt-device-list.md` — source evidence, blocker, and acceptance notes.

## Blockers

- Shared API/BlueZ integration lack battery data and connect/disconnect operations.
- The template and device-list projection are outside this unit's authorized paths.

## Next worst problems found

- Complete the shared-hub request: per-adapter Bluetooth state, paired/nearby deduplicated
  device rows, real battery values, connect/disconnect/confirmed forget, and stale identity safety.
- After that integration, revisit whether repeated equal scan snapshots still cause any document
  reprojection; current quick-control comparison already avoids it for unchanged Bluetooth values.

## Future acceptance observations (not tests)

- Multiple adapters retain their own device identity; connected/paired/nearby classification has no
  duplicate device rows.
- Battery is visible only when BlueZ supplies a valid value; missing values are not displayed as 0%.
- Connect, disconnect, and confirmed forget target the intended current device and report
  authoritative state changes/errors without stale completion effects.
- Repeated identical scan snapshots leave the projected device list unchanged; changed snapshots
  update the appropriate rows without losing unrelated scroll/focus state.

No source test, build, runtime, or reference implementation was run or authored under this task's
source-only restrictions.

## Delivery

- Blockers: shared API/BlueZ contracts, device-list projection, and template/action routing are
  outside the owned paths; no safe complete owned-path implementation is available.
- Next issue: parent should coordinate the shared-hub request with API, BlueZ, projection, and
  template owners, then reopen this unit to integrate keyed rows and action routing.
- Future acceptance: the observations above require authorized runtime evidence for adapters,
  battery, actions, deduplication, and unchanged-snapshot projection behavior.
- No owned production code landed, so this unit remains `V21-OPEN`.
