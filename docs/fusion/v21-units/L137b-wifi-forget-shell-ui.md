V21-DONE
# L137b Wi-Fi saved-profile Forget + autoconnect rows in the shell network popup

Backend landed in commit ad90d6f43: `NetworkSnapshot.wifi_profiles: Vec<WifiProfileSnapshot{path,id,autoconnect,active}>`,
`SystemAction::ForgetWifiProfile{profile_path,generation}`, `SystemAction::SetWifiProfileAutoconnect{profile_path,autoconnect,generation}`.
Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html first. Native compact rows, no browser runtime.

You MAY and MUST edit production files: `crates/flamewm-shell/src/**` (projection/network.rs, app/control.rs,
quick_controls/host/{audio_input,helper_events}.rs) and `ui/shell/network.html`. Re-read before each edit; grep that every fn you call exists.
1. Project `wifi_profiles` into the network popup as a "Saved" section; empty state text when none.
2. Per row: a Forget button (disabled for `active`, tooltip "Disconnect first") with a confirm step, and an autoconnect toggle.
3. Route clicks to the two SystemActions using the snapshot generation and current revision, same path as ConnectWifi.
4. Show errors from the action result; no optimistic removal.
No unwrap/expect/panic, rustfmt 100 cols, no builds/tests. Append Status + changed paths here; V21-DONE only if code landed.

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

## Status: partial
- Files changed:
  - `docs/fusion/v21-units/L137b-wifi-forget-shell-ui.hub.md` — requested out-of-scope
    transient confirmation state contract from the parent.
  - `docs/fusion/v21-units/L137b-wifi-forget-shell-ui.md` — recorded evidence and blocker.
- Blockers: confirmation state belongs in unowned `quick_controls/host/snapshot.rs`; without it,
  a safe two-step Forget flow cannot be wired in this unit's allowed files. The HTML specimen
  could not be read within the tool restrictions. No production code landed; keep `V21-OPEN`.
- Next worst problem found: the live shell network popup has no saved Wi-Fi profile rows despite
  the snapshot/action API already being present.
- Future acceptance observations (not tests): saved rows show profile identity and confirmed
  autoconnect state; empty state appears only when the saved-profile snapshot is empty; active
  profile Forget is unavailable with a Disconnect-first explanation; confirmation is bound to
  profile path and network generation; action failures remain visible and successful snapshots,
  not optimistic UI, remove profiles or change toggles.
- Verification: no builds, tests, runtime commands, or tests authored, as required.

## Round 2 scope override (parent)
Previous round blocked on `quick_controls/host/snapshot.rs` ownership. You now OWN and MUST edit it, plus
`crates/flamewm-shell/src/{projection/network.rs,app/control.rs,quick_controls/host/*.rs}` and `ui/shell/network.html`.
Hold the pending-forget confirmation as `Option<(String /*path*/, u64 /*generation*/)>` in shell state; first click arms
it (button text "Confirm"), second click on the same path+generation sends ForgetWifiProfile; any snapshot generation change clears it.

## Final status: landed (source-only; unverified)

- Files changed:
  - `crates/flamewm-shell/src/projection/network.rs` — projects bounded saved-profile rows,
    confirmed autoconnect values, empty state, active-profile restriction, and confirmation label.
  - `crates/flamewm-shell/src/quick_controls/host/snapshot.rs` — stores the profile-path and
    network-generation-bound Forget confirmation.
  - `crates/flamewm-shell/src/quick_controls/host/tick.rs` — clears confirmation on network
    generation changes.
  - `crates/flamewm-shell/src/quick_controls/host/audio_input.rs` — creates revision- and
    generation-bound Autoconnect and Forget actions using current profile paths.
  - `crates/flamewm-shell/src/quick_controls/host/helper_events.rs` — implements the two-click
    Forget flow and routes operation failures to the existing popup error status.
  - `crates/flamewm-shell/src/quick_controls/host/projection.rs` — wires saved-profile projection
    into the network popup.
  - `ui/shell/network.html` — adds the bounded Saved section with Forget and Autoconnect controls.
  - `docs/fusion/v21-units/L137b-wifi-forget-shell-ui.md` — records implementation evidence and
    remaining acceptance observations.
- Blockers: none found by source inspection. Reference provenance for
  `.vendor/vela-main/settings/qml/pages/NetworkPage.qml` remains unresolved (revision/license);
  its Forget affordance was only behavioral context and no code was copied.
- Next worst source-confirmed problem in this subsystem: saved rows are capped at eight in the
  popup; larger profile sets need an explicit discoverable route to the complete saved list.
- Future acceptance observations (not tests): verify empty/nonempty projection, autoconnect
  confirmation and failure handling, active profile refusal with Disconnect-first explanation,
  profile/generation identity fencing through a generation change, confirmation on the first click
  only, and non-optimistic profile removal after a successful backend update.
- Verification: static source review only. No builds, tests, runtime commands, or tests authored.
  Nothing was compiled or tested.
You must change production code this round; a docs-only result is a failure.
