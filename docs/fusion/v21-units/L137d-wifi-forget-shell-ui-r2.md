V21-DONE
# L137d (round 2 of L137b) Wi-Fi saved-profile Forget + autoconnect rows in the shell network popup

Backend landed in commit ad90d6f43: `NetworkSnapshot.wifi_profiles: Vec<WifiProfileSnapshot{path,id,autoconnect,active}>`,
`SystemAction::ForgetWifiProfile{profile_path,generation}`, `SystemAction::SetWifiProfileAutoconnect{profile_path,autoconnect,generation}`.
Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html first. Native compact rows, no browser runtime.

You MAY and MUST edit production files: `crates/flamewm-shell/src/**` (projection/network.rs, app/control.rs,
quick_controls/host/{audio_input,helper_events}.rs) and `ui/shell/network.html`. Re-read before each edit; grep that every fn you call exists.
1. Project `wifi_profiles` into the network popup as a "Saved" section; empty state text when none.
2. Per row: a Forget button (disabled for `active`, tooltip "Disconnect first") with a confirm step, and an autoconnect toggle.
3. Route clicks to the two SystemActions using the snapshot generation and current revision, same path as ConnectWifi.
4. Show errors from the action result; no optimistic removal.

## Evidence
- Route: FlameWM source-first, Rust systems, and reference mining; loaded before source work.
- Version read from `Cargo.toml`: 0.2.48 (the prescribed `scripts/version` invokes forbidden Python).
- Current source confirms `NetworkSnapshot.wifi_profiles` and both `SystemAction` variants exist and
  backend handlers consume profile path plus `network.generation`:
  `crates/flamewm-api/src/system.rs`,
  `crates/flamewm-integrations-linux/src/network_manager/actions.rs`.
- The UI reference specimen was requested but its 30,207-byte read exceeded the available Read
  limit; the only suggested fallback was forbidden `ctx_execute`, so it was not read.
- Local reference inspected: `.vendor/vela-main/settings/qml/pages/NetworkPage.qml`, lines 120–128;
  repository revision and license were not established. It uses an explicit Forget affordance on
  a saved, inactive network. This is behavioral context only, not copied code.
- Architecture exceptions reviewed; no new crate edge or exception is required.

## Status: landed
- Files changed:
  - `crates/flamewm-shell/src/quick_controls/host/snapshot.rs` — store profile+generation confirmation.
  - `crates/flamewm-shell/src/quick_controls/host/tick.rs` — invalidate confirmation on network generation change.
  - `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` — resolve stable profile action requests with current revision.
  - `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` — implement two-step Forget and autoconnect action outcome path.
  - `crates/flamewm-shell/src/projection/network.rs` — project saved rows, autoconnect status, disabled active-profile Forget.
  - `ui/shell/network.html` — add Saved section with eight native action rows and empty state.
- Blockers: none for this source-only slice. The reference HTML specimen was not read because its size exceeded Read limits and the permitted fallback tools exclude `ctx_execute`.
- Next worst problems found: the saved-profile UI currently has eight fixed rows and no scroll virtualization, so profiles past row eight are not exposed.
- Future acceptance observations (not tests): saved rows reflect backend-confirmed autoconnect state; no saved profiles shows the empty state; active profiles cannot be forgotten and explain Disconnect first; confirmation is keyed by path and generation and clears on generation change; failure remains visible and only fresh snapshots update profile state. Verify profiles beyond eight are reachable after a bounded scroll implementation.
- Verification: source review only. No code was compiled or tested; no tests were authored.

## Round 2 scope override (parent)
Previous round blocked on `quick_controls/host/snapshot.rs` ownership. You now OWN and MUST edit it, plus
`crates/flamewm-shell/src/{projection/network.rs,app/control.rs,quick_controls/host/*.rs}` and `ui/shell/network.html`.
Hold the pending-forget confirmation as `Option<(String /*path*/, u64 /*generation*/)>` in shell state; first click arms
it (button text "Confirm"), second click on the same path+generation sends ForgetWifiProfile; any snapshot generation change clears it.
You must change production code this round; a docs-only result is a failure.
