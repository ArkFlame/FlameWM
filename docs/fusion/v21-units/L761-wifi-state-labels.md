V21-DONE
# L761 connections wifi state labels

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~60 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, existing key semantics; no new Cargo deps; no startup-time connections; no optimistic success states; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Read docs/fusion/V21-HANDOFF.md sections 4-6 and ./FLAMEWM_V0.0.21_UI_REFERENCE.html relevant part first. Write file:line evidence BEFORE editing. If no safe gap after max 10 files, record the exact missing piece and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
Connections surface (rg 'Connections' crates/flamewm-shell crates/flamewm-ui*): the Wi-Fi tab should distinguish disabled / hard blocked / no hardware / connecting states with distinct status text. Find where Wi-Fi status text is projected; add any missing state label from fields already in the network snapshot (no new backend calls).

## Evidence before edit
- `crates/flamewm-shell/src/projection/network.rs:21-47`: `connection_sentence` supplies both visible Wi-Fi subtitle projections (calls at lines 185 and 316); its pending-operation check currently precedes the hardware-block check.
- `crates/flamewm-api/src/system.rs:86-109`: `NetworkSnapshot` exposes `wifi_enabled`, `wifi_hardware_enabled`, `wifi_pending`, `availability`, and `kind`, but no Wi-Fi-device-presence field. Lines 92-95 explicitly define hardware-disabled as rfkill/hardware blocking, not missing hardware.
- `crates/flamewm-integrations-linux/src/network_manager/reply.rs:997-1017, 1020-1049`: device enumeration queues device properties; Wi-Fi devices are identified there, while no device-presence value is published to `NetworkSnapshot`.
- Reference checked: `FLAMEWM_V0.0.21_UI_REFERENCE.html:4` provides general compact UI styling only; no state-label behavior. `.vendor/cosmic-epoch/cosmic-applets/cosmic-applet-network/i18n/en/cosmic_applet_network.ftl:14` contains “Connecting”; no relevant implementation precedent was established. Revision/license not verified, so no borrowed implementation.

## Status: partial (useful code landed)
- `crates/flamewm-shell/src/projection/network.rs` — hardware-block status now takes precedence over a stale pending Wi-Fi toggle label; existing disabled and connecting labels remain distinct.
- `docs/fusion/v21-units/L761-wifi-state-labels.md` — records source evidence, scope result, blocker, and future acceptance observations.
- Blocker: current `NetworkSnapshot` does not encode Wi-Fi hardware/device presence. Its hardware-enabled field means hardware/rfkill block state, so reporting “No Wi-Fi hardware” from it would be unsupported. A dedicated authoritative presence signal requires a later snapshot/backend contract change.
- Next worst source-confirmed problem: no Wi-Fi hardware state is exposed to the UI snapshot, preventing a truthful “No Wi-Fi hardware” label.
- Future acceptance observations: verify that a hard block remains the displayed state while an earlier toggle request is pending; separately observe disabled, connecting, and no-hardware states once authoritative presence is exposed. No tests were authored or run.
- Checks: source-only inspection and diff review; no build, test, or runtime checks permitted or run.
