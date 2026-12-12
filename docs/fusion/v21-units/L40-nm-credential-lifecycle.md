V21-DONE
# L40-nm-credential-lifecycle

## Ownership
flamewm-integrations-linux network_manager secret agent / activate paths, flamewm-api network DTO pending/auth states, shell network projection password prompt (re-read; L21/L35 edit the snapshot DTO concurrently, coordinate by re-reading before each edit).

## Mission
Trace the existing activate/secret/password path end to end; implement pending/auth/cancel/wrong-password/timeout states with no credential logging, masked secrets, lock cancellation, saved-profile compat; replace any fake success with backend-confirmed state.

## Handoff sections
4 (N06,N07)

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts` loaded. Contract read: `docs/fusion/V21-HANDOFF.md` sections 3–12; relevant mission is section 4, especially the credential workflow and cancellation requirements.
- Current-path evidence: `crates/flamewm-integrations-linux/src/network_manager/mod.rs` provider teardown; `network_manager/actions.rs` secret prompt/submit/cancel; `network_manager/reply.rs` agent request/reply and service-loss handling; `crates/flamewm-integrations-core/src/network.rs` pending-secret state; `crates/flamewm-api/src/system.rs` snapshot/action DTO; `crates/flamewm-shell/src/app/ipc.rs`, `projection/network.rs`, and `quick_controls/host/helper_events.rs` secret prompt, masking and cancellation.
- Source searches: `rg -l 'network_generation_change_does_not_retry_secret|struct SecretAgent|SecretAgentCall' crates` located the live secret-agent implementation and regression coverage; targeted `rg` searches confirmed there is no lock-state route in the quick-control host and no timeout mechanism in the NetworkManager provider.
- Reference check: `.vendor` contains no plasma-nm source (the only local plasma-nm mention found was `.vendor/plasma-desktop/README.md`, which links to the separate upstream). No reference behavior was adopted; revision and license therefore not applicable.
- Implemented: `NetworkManagerProvider::stop` now cancels any outstanding SecretAgent request and sends its UserCanceled reply before clearing bus request state and dropping the context.

## Status

Partial — useful teardown cancellation fix landed; full requested lifecycle is not complete.

### Files changed

- `crates/flamewm-integrations-linux/src/network_manager/mod.rs` — cancel outstanding SecretAgent request during provider stop instead of silently dropping its reply.
- `docs/fusion/v21-units/L40-nm-credential-lifecycle.md` — record route/source evidence, partial status, blockers, and acceptance observations.

### Blockers

- No current lock-state event or cancellation input is available to this provider/quick-control secret prompt path; cancellation on lock requires a canonical lock-state signal and wiring through the owned interfaces.
- No provider timer/deadline wake path exists for an unanswered credential prompt. Checking deadlines only on D-Bus events would not ensure timeout during bus idleness.
- The complete pending/auth/cancel/wrong-password flow is distributed across independently owned integration, API and shell paths; only the provider-stop reply leak was changed in this pass.
- Required verification was explicitly prohibited. No compile or tests were run.

### Next worst source-confirmed problems

- Add a canonical lock-triggered credential cancellation path and ensure it clears both the helper's secret buffer and the backend request.
- Add an event-driven timeout/deadline wake path for pending SecretAgent requests; ensure it returns UserCanceled and clears stale request generations without polling.
- Preserve saved-profile compatibility while disambiguating multiple profiles for an SSID; current `profile_for_access_point` selects by SSID only.

### Future acceptance observations (not tests)

- On provider stop with an outstanding Agent request, the manager receives exactly one UserCanceled response and the pending secret snapshot disappears.
- On lock, the prompt closes, its local secret buffer is cleared, and the manager request is cancelled; unlock does not revive the stale prompt.
- An unanswered request expires without waiting for unrelated D-Bus traffic; a late submit or old-generation reply cannot alter a newer request.
- Wrong credentials preserve saved profiles, reopen an appropriate masked prompt, and never log or retain the credential; successful UI state follows NetworkManager confirmation rather than action submission.
- Multiple saved profiles sharing an SSID do not cause activation of an arbitrary profile.
