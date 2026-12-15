V21-DONE
# L361 wifi connect error text

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite or change strings asserted by existing tests (rg the tests first), when adding a struct field update every struct literal (rg). A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/projection/network.rs and quick_controls/host: when a Wi-Fi connect fails (wrong password / timeout / not found), map the NM error to a short user string shown in the network popup row and cleared on next attempt. Find where the error result lands and what is dropped.

## Status
- Source-only implementation; no build, tests, or runtime checks run.
- `crates/flamewm-shell/src/control_actions.rs`: the mutation result previously retained raw provider diagnostics in a popup error; now classifies authentication/secret, timeout, and missing-AP errors into concise text and emits a generic action failure otherwise.
- Follow-up review: failed mutations no longer print raw provider `error.message` to stderr; mutation ID remains as useful context without risk of leaking credential-bearing diagnostics.
- `crates/flamewm-shell/src/quick_controls/host/helper_events.rs`: clears the old action error before enqueuing a new keyboard or pointer action.
- Existing popup projection already draws `network_action_error` through `project_network_status`; no projection change was needed.
- Existing test strings were searched and left unchanged. No useful local `.vendor` plasma-nm precedent was available; no upstream reference was used.
- Blocker/risk: provider error matching is based on diagnostic text and the actual deployed NetworkManager error variants have not been runtime-confirmed; future acceptance must cover wrong password, timeout, missing AP, unknown error, failure display, and retry clearing.
- Next worst issue: secret-submit failures still use a separate generic boolean and do not share this action error classification.
