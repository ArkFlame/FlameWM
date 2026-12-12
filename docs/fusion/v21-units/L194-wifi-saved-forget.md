V21-OPEN
# L194-wifi-saved-forget

## Ownership
May edit crates/flamewm-shell/src/** network popup code and ui/shell/network.html (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Wi-Fi saved networks: Forget action with confirm, calls the existing NetworkManager delete-connection request; active network cannot be forgotten without disconnect; cite file:line.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, and `lean-code` loaded. Read the V21 handoff contract (sections 3–12), architecture, repository governance, and assigned unit.
- Current UI has no saved/known-network projection or forget action: `ui/shell/network.html:63-70` exposes only `network.connect.<slot>` and details actions; connected row at `ui/shell/network.html:56` exposes disconnect.
- Popup action flow is `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:332-337,351-372,381-394`; current network labels at `:399-412` cover scan, disconnect, Wi-Fi change, and connect only.
- `crates/flamewm-shell/src/taskbar/status/network.rs` projects visible AP rows, not saved profiles. Repository source search for `DeleteConnection`, `delete_connection`, and forget-network requests found no existing NM delete request. The only related shell requests currently found are existing connect/disconnect and radio operations.
- No `.vendor/**` reference corpus was present in the available checkout paths searched; no precedent was learned or copied.
- The requested existing NetworkManager delete-connection request is not present in the source searched. A correct implementation also needs profile identity and deletion action support in the shared API/provider, outside this unit's allowed ownership. Adding a shell-only control would be dead/fake UI, so no production change was made. Parent must identify/add the actual provider request and coordinate the shared API contract before this unit can be completed.

## Delivery

- Status: partial (blocked before implementation; no useful production code landed).
- Files changed: this unit file — recorded source evidence, blocker, and future acceptance observations.
- Blockers: no existing delete-connection request was found; the provider/shared API owner is outside this unit's allowed paths.
- Next worst problems found: saved profiles are not represented in the current network popup model, so there is no stable saved-profile identity to bind a confirmed forget action to.
- Future acceptance observations (not tests): saved profile is distinguishable from scanned AP rows; forget presents explicit confirmation, dispatches deletion for the exact profile, reports provider failure honestly, and cannot delete the active profile until it is disconnected.
