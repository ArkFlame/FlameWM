V21-DONE
# L343 airplane mode rfkill row

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder or move existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/** network popup: an Airplane mode toggle row that sets all rfkill blocks through the existing rfkill/radio SystemAction (find with rg rfkill|airplane), shows the real rfkill state from the snapshot (not optimistic), and disables Wi-Fi/Bluetooth rows while hard-blocked. Wire what is missing.

## Evidence

- Existing command path: `audio_input.rs` routes `network.airplane.toggle` to `SystemAction::SetAirplaneMode`; `flamewm-integrations-linux/src/lib.rs` dispatches to `AirplanePolicy::apply`, which requests Wi-Fi and Bluetooth radio changes.
- Snapshot authority: `NetworkSnapshot::wifi_hardware_enabled` represents the Wi-Fi rfkill hardware state; Bluetooth `available` is false when no adapter exists or rfkill blocks it. No `.vendor` tree was present in this checkout scan, so no external precedent was used.
- The popup previously used a saved restore-file marker as its visible airplane state. It now displays confirmed radio state from `SystemSnapshot`; the marker remains for action intent/restoration.

## Status

- Landed useful source changes; source-only, uncompiled and untested.
- `crates/flamewm-shell/src/projection/network.rs`: airplane switch follows confirmed radio states, Wi-Fi hardware-block state disables the Wi-Fi toggle with an explanation, and Bluetooth power control is disabled when unavailable.
- `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`: reject Wi-Fi toggle requests while hardware-blocked and Bluetooth power requests when no available adapter is reported.
- `crates/flamewm-shell/src/app/control.rs`: apply the same hard-block guards in the second popup action route.
- Blockers: Bluetooth snapshot conflates rfkill-blocked, absent adapter, and unavailable BlueZ service, so the UI cannot provide a more specific reason. No separate rfkill hard-block field exists for Bluetooth.
- Next worst source-confirmed issue: Bluetooth power `available` does not distinguish radio hard-block from service/adapter absence; requires an authoritative snapshot contract upstream.
- Future acceptance observations: while Wi-Fi is hard-blocked, the switch is disabled and reports the hardware reason; while Bluetooth is unavailable, its power control is not actionable; confirmed radio property changes update airplane state without optimistic toggling; partial radio failures leave the switch reflecting the actual radios.
