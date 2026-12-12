V21-DONE
# L234-hunt-integrations-nm

## Ownership
May edit crates/flamewm-integrations-linux/src/** NetworkManager files only (find with rg -l NetworkManager). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in the NetworkManager integration (secret agent, connection activation, state mapping). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`, and `no-adhoc-scripts`; source-only constraints honored.
- Source defects fixed in `crates/flamewm-integrations-linux/src/network_manager/reply.rs`:
  - Lines 365-373: a GetSecrets request with multiple hints previously silently selected only the first and returned an incomplete secret dictionary. It now rejects zero, empty, or multiple hints explicitly because this prompt supports one secret.
  - Lines 536-544: an AP Strength byte greater than 100 was accepted as a percentage. It is now rejected as malformed instead of publishing an impossible signal strength.
  - Lines 1105-1118: root state 50 (connected locally) and 60 (connected to site) previously retained an old snapshot kind; they now use the same active Wi-Fi-device association mapping as state 70.
- Reference scan: `.vendor` contained no plasma-nm NetworkManager source (only an unrelated COSMIC SecretAgent policy file), so no upstream mechanism, revision, or license was used.
- Workspace version source: `Cargo.toml` declares `0.2.48`; `scripts/version` was not run because it invokes forbidden Python.
- Status: partial. Files changed: `crates/flamewm-integrations-linux/src/network_manager/reply.rs` — reject incomplete multi-secret requests, invalid signal strengths, and stale connection-kind mapping; this unit file — record evidence and disposition.
- Blockers: source-only task forbids compilation and tests; no verification was run. Rejecting multi-hint requests is explicit safe behavior, not support for multi-secret credentials.
- Next worst problems found: NetworkManager owner replacement should be reviewed for outstanding attempt/pending-request invalidation; late access-point/profile replies may reintroduce removed object paths.
- Future acceptance observations (not tests): issue GetSecrets with zero/one/multiple hints and observe explicit error vs exactly one returned secret; feed strengths 0, 100, and 101 and observe valid percentages vs parse error; report each NM global connected state 50/60/70 and confirm snapshot kind follows the primary active wireless device.
