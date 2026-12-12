V21-DONE
# L229-hunt-notification-host

## Ownership
May edit the notification host/center rust files under crates/flamewm-shell/src (find with rg -l notification). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in notification centre logic (grouping, dismiss, expiry, mute). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence

- Status: landed.
- Route evidence: version `0.2.48` (from `Cargo.toml`; `scripts/version` was read, not run because it invokes Python); loaded `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, `lean-code`, and `no-adhoc-scripts`. Read `.opencode/HARNESS.md`, `.opencode/ROUTES.md`, `.agents/README.md`, `.agents/CONTRACTS.md`, `.agents/JOBS.md`, `.agents/PROTOCOL.md`, `docs/ARCHITECTURE.md`, and V21-HANDOFF sections 3–12.
- Reference-first check: no notification-specific source was found under `.vendor/**`; no upstream mechanism was used, so there is no reference revision or license to record.
- `notification_center.rs`: an active notification replaced under the same D-Bus id can change its action keys/default action without changing history revision or active ids. `refresh_center` previously treated that as unchanged, leaving controls that `invoke_action` would reject. For this input, active id unchanged + changed action keys, the center now compares control signatures and removes unavailable actions/default actions.
- `notification_host.rs`: when `invoke_action` returns false (for example, the item became inactive before its click), the host previously left the displayed center snapshot untouched. It now forces a projection from current active notifications, removing stale controls.
- `notification_host.rs`: `expire` removes expired notifications and queues UI updates before sending `NotificationClosed`; if that send fails, the old `?` returned before draining the queued close update. With the only expiry deadline gone, the toast could remain displayed indefinitely. The host now drains/project updates before returning the expiry error.
- Files changed: `crates/flamewm-shell/src/notification_center.rs` — reconcile historical row controls against current live actions; `crates/flamewm-shell/src/notification_host.rs` — detect same-id action replacement, refresh failed actions, and preserve expiry updates across notification-close send errors; this unit file — record findings and status.
- Blockers: source-only brief prohibited compilation and tests; none were run or authored. Git state was not inspected because the brief bans git and assigns it to the parent. Runtime behavior remains unverified.
- Next worst source-confirmed problems: failed renderer operations after provider updates can still defer notification projection until a later wake; examine teardown/recovery scheduling in a separately authorized slice.
- Future acceptance observations (not tests): replace an active notification under the same id with different action keys/default action and confirm controls update; click an action after the provider has removed it and confirm stale controls disappear; force `NotificationClosed` send failure on expiry and confirm the queued close is projected while the error remains reported.
