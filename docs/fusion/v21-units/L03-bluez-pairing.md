V21-OPEN
# L03-bluez-pairing

## Ownership
BlueZ integration, pairing agent, BT audio handoff (find: bluetooth modules, quick_controls host bluez, projection/bluetooth).

## Mission
Adapter/device identity, one section per device (no duplicates), Powered/Discovering confirmation, discovery scoped to visible tab, full pair state machine (PIN, passkey display/entry, confirm, authorize, reject/cancel/timeouts) on the existing sender-pinned agent, trust/disconnect/forget with consent, lock cancellation, service restart. Expose DTOs for L01.

## Handoff sections
4, 11 (B01-B06)

## Evidence

- Route skills loaded: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-semantic-modularization`, `flamewm-reference-mining`, `lean-code`,
  `no-adhoc-scripts`.
- Source checked: `crates/flamewm-integrations-linux/src/bluetooth_agent.rs` contains
  queued decision prompts, timeout handling, sender pinning, and agent registration;
  `crates/flamewm-shell/src/app/bluetooth_session.rs` routes UI accept/reject for the
  oldest prompt. The available inspection was incomplete; these are not verified
  end-to-end behavior claims.
- Reference: `.vendor` search found no relevant BlueZ precedent. No revision or license
  evidence is available.

## Closeout

- Status: partial; no useful production code landed. Keep `V21-OPEN`.
- Files changed: none.
- Blockers: no sufficiently complete source and reference evidence to identify a safe,
  source-confirmed repair; nothing was built or tested.
- Next worst problems: pairing state paths not confirmed in the available inspection,
  including cancellation on lock/service loss and device lifecycle/restart behavior.
- Future acceptance observations: verify PIN/passkey entry and display, confirmation,
  authorization, reject/cancel/timeout, lock and service-loss cancellation, and adapter
  hotplug/restart; confirm no duplicate device rows and no false Powered/Discovering
  state. These are required observations, not claims of current defects or completed tests.
