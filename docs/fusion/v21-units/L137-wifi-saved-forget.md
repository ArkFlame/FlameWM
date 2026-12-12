V21-OPEN
# L137-wifi-saved-forget

## Ownership
May edit crates/flamewm-shell/src/projection/network.rs, ui/shell/network.html, crates/flamewm-integrations-linux/src/network_manager/**, flamewm-api system.rs only for a new action. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Wi-Fi Saved section: list saved profiles with a Forget action (NM Connection.Delete) and autoconnect toggle; route through SystemAction like SetAirplaneMode.

## Evidence

- Current source: `crates/flamewm-api/src/system.rs:63-107` has AP snapshots but no saved-profile collection; `NetworkManagerProvider` already lists profiles and retains wireless identity in `crates/flamewm-integrations-linux/src/network_manager/{actions.rs,mod.rs,reply.rs}`, but discards profile display id/autoconnect metadata.
- Current UI: `ui/shell/network.html:52-71` has only connected/available AP sections; `crates/flamewm-shell/src/projection/network.rs:129-268` projects APs and has no saved profile data path.
- Existing action routing is shared outside this unit's editable paths: `crates/flamewm-shell/src/quick_controls/host/audio_input.rs`, `quick_controls/host/helper_events.rs`, and `app/control.rs`. API model additions are also outside the permitted `system.rs` edits (which are limited to new actions).
- Reference check: no matching `.vendor/**/plasma-nm*` corpus was found with the permitted path search. No upstream precedent/revision/license is claimed.

## Status: partial

### Files changed

- `docs/fusion/v21-units/L137-wifi-saved-forget.hub.md` — specifies exact shared API, shell routing, and integration semantics required to implement saved-profile presentation and operations without editing shared registries or callers.

### Blockers

- The assigned ownership expressly limits `flamewm-api/src/system.rs` to adding an action; the saved list requires an additive typed snapshot contract there. UI action execution also requires edits to shared shell routing files outside this unit's ownership.
- No production-only change can fully deliver the saved-profile list and both real actions without those contracts/callers; adding backend-only dead controls or orphan operations would violate the brief.

### Next worst problems found

- Implement metadata retention and generation-fenced `Delete`/`GetSettings` + `Update` operations after the shared API and shell routes are accepted.

### Future acceptance observations (not tests)

- NetworkManager reports actual wireless profiles, including duplicate display names, with autoconnect state and profile-path identity.
- Forget removes only the selected profile; autoconnect reflects the confirmed setting and preserves unrelated profile settings.
- A stale profile action after NetworkManager restart is rejected; no credentials or secret settings appear in the shell snapshot.

V21-OPEN
