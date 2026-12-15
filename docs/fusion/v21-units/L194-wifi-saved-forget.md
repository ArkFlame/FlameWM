V21-OPEN
# L194-wifi-saved-forget

## Ownership
May edit crates/flamewm-shell/src/** network popup code and ui/shell/network.html (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Wi-Fi saved networks: Forget action with confirm, calls the existing NetworkManager delete-connection request; active network cannot be forgotten without disconnect; cite file:line.

## Evidence

- Route: loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`. Read V21-HANDOFF sections 3–12, architecture, repository governance, and this unit. Source-only constraints observed; did not run git/cargo/build/tests or scripts.
- Current network template exposes connect and details on visible rows, plus disconnect for the connected row (`ui/shell/network.html:56-70`); there is no Forget control.
- Popup actions are handled in `crates/flamewm-shell/src/quick_controls/host/helper_events.rs:340-402`; labels cover scan, disconnect, Wi-Fi change, and connect only at `:407-420`. Request resolution covers scan/disconnect/connect, not forget, in `crates/flamewm-shell/src/quick_controls/host/audio_input.rs:242-263`. The separate app control handler also resolves only scan/disconnect/connect (`crates/flamewm-shell/src/app/control.rs:642-659`).
- Visible rows carry AP path and `known: bool`, not a saved-profile identity (`crates/flamewm-shell/src/taskbar/status/network.rs:15-25,71-129`). The authoritative shared API lacks profile UUID in `crates/flamewm-api/src/system.rs:64-76,101-103`.
- `docs/fusion/v21-units/L199-wifi-forget-r2.hub.md:10-25` already specifies the needed parent-owned API/integration contract: generation-fenced AP-to-profile resolution, reject missing/ambiguous mappings, refuse active profile deletion, and report the actual Delete result. It explicitly gates shell wiring on that contract. The current shell scope cannot implement that shared contract.
- Repository search found no `DeleteConnection` or `delete_connection` request. The separate L199 source evidence identifies `queue_delete_profile` / profile `Delete` as cleanup for a profile created during failed connection setup, not a safe saved-profile forget operation. Do not infer profile identity from SSID or `known`.
- No `.vendor/**` files were found; no precedent was learned or copied.
- No safe production-only shell change is possible before the shared API/provider contract lands: adding a visible action now would be dead UI, and deriving a profile from AP labels/known state could delete the wrong profile. Parent should land the exact L199 hub contract, then this unit can wire confirmation and the action within its allowed shell/template paths.

## Delivery

- Status: partial (blocked before implementation; no useful production code landed).
- Files changed: this unit file — recorded source evidence, blocker, and future acceptance observations.
- Blockers: no safe shell-callable saved-profile deletion request or profile identity is available; the required API and NetworkManager provider paths are outside this unit's allowed paths.
- Next worst problems found: saved profiles are not represented in the current network popup model, so there is no stable saved-profile identity to bind a confirmed forget action to.
- Future acceptance observations (not tests): saved profile is distinguishable from scanned AP rows; forget presents explicit confirmation, dispatches deletion for the exact profile, reports provider failure honestly, and cannot delete the active profile until it is disconnected.
