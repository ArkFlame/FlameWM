V21-OPEN
# L199-wifi-forget-r2

## Ownership
EXTENDED: may edit crates/flamewm-shell/src/** (network popup, action routing), crates/flamewm-control-core/src/** request enum, ui/shell/network.html. Edit only. Prior L194 returned no code.

## Mission
Add a Forget button on saved Wi-Fi rows: new action id network.forget.N routed in the shell action handler, sends a ForgetNetwork-style request through the control path to the existing NetworkManager integration (grep for delete/forget first; add the request variant and handler if missing). Refuse to forget the active connection. Grep every symbol you call.

## Evidence
Current source scan: `NetworkAccessPointSnapshot` carries only `known: bool`, not a profile UUID (`crates/flamewm-api/src/system.rs`). `SystemAction` is the backend-facing contract and the existing `ControlRequest::SystemAction` already dispatches it; the NetworkManager action match is in `crates/flamewm-integrations-linux/src/network_manager/actions.rs`, outside this unit's ownership. Existing `queue_delete_profile` sends the profile `Delete` method, but its current use is only rollback of a profile created during a failed new-network attempt (`actions.rs` and `reply.rs`); this is not safe to repurpose without exact saved-profile mapping and active-profile protection. Shell row projection has AP path and `known` only (`crates/flamewm-shell/src/taskbar/status/network.rs`); active AP identity exists in `snapshot.network.active_access_point_path`.

## Status
Partial / blocked before production edits: current-source review confirms safe forget cannot be implemented wholly in the assigned paths. The shell row snapshot has AP path and `known`, but no exact saved-profile identity. The public `NetworkSnapshot` exposes saved `wifi_profiles`, but does not associate an AP with one profile; that mapping and deletion authority belong to the NetworkManager integration. `SystemAction` is outside this unit's ownership. Exact parent change is recorded in `L199-wifi-forget-r2.hub.md`. No shell action or button was added, so `V21-OPEN` remains unchanged.

Files changed:
- `docs/fusion/v21-units/L199-wifi-forget-r2.md` — current-source findings, blocker, and future acceptance observations.

Blockers: shared `SystemAction` API and NetworkManager integration are not owned by this unit; AP snapshots do not identify a profile, and the shell has no authoritative AP-to-profile mapping. Do not delete by SSID, `known` boolean, or stale slot.

Next worst problems found: none assessed beyond this blocked request; further work requires the parent-owned identity/action contract. The current integration action handler validates the NetworkManager generation and resolves saved profiles for connect operations, but delete remains private rollback cleanup for profiles created by failed attempts.

Future acceptance observations (not tests): forget is exposed only for saved non-active rows; a stale slot/path, missing or ambiguous saved-profile mapping, active profile, and unavailable NetworkManager all produce an honest failure without deleting another profile; a successful delete is confirmed by the authoritative NetworkManager state.

Source review: `crates/flamewm-shell/src/taskbar/status/network.rs` (row projection and action construction); `crates/flamewm-api/src/system.rs` (`SystemAction`, `NetworkSnapshot`, `WifiProfileSnapshot`); `crates/flamewm-integrations-linux/src/network_manager/actions.rs` (generation validation and saved-connect/delete ownership). `.vendor/**` search found no local plasma-nm reference. Route evidence: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-semantic-modularization`, and `flamewm-reference-mining` loaded; source-only request prohibits builds, tests, git, and runtime verification.
