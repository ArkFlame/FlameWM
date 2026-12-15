V21-OPEN
# L406 bluetooth pairing consent

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles or coalescing; never change constants or strings asserted by existing tests (rg tests first); never discard error text; update every struct literal when adding a field. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit and reuse existing tokens/classes only. If the feature already exists, say exactly where (file:line) and pick the nearest missing sub-feature instead. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
BlueZ Agent1: RequestConfirmation/DisplayPasskey/RequestAuthorization must surface a consent prompt in the shell (code shown, Confirm/Cancel) and reply through the pending method call; trace crates/flamewm-integrations-linux/src/bluetooth* for an agent; implement the smallest missing wiring or name the exact missing piece.

## Status: partial — no new production edit

- Existing production implementation already covers the requested path:
  - `crates/flamewm-integrations-linux/src/bluetooth_agent.rs:341-414` parses
    `RequestConfirmation` and `RequestAuthorization`, queues decision-bearing calls, and
    acknowledges `DisplayPasskey` notices.
  - `crates/flamewm-shell/src/app/bluetooth_session.rs:16-86` opens the pairing surface for
    pending prompts/notices and projects them; `:123-165` routes explicit acceptance/rejection
    through `BluetoothAgent::decide`.
  - `crates/flamewm-shell/src/projection/bluetooth.rs:81-135` shows the confirmation passkey and
    explicit Confirm/Cancel or authorization controls.
  - `crates/flamewm-integrations-linux/src/bluetooth_agent.rs:125-247` keeps each pending D-Bus
    method call until a decision, cancellation, or timeout, then emits its reply.
- Read the agent parser/queue/dispatch and lifecycle (`bluetooth_agent.rs`), shell surface model
  (`bluetooth_dialog.rs`), prompt projection, `bluetooth_session.rs`, timeout path in `app/timers.rs`,
  registration in `startup.rs`, and `ui/shell/bluetooth.html`. No missing consent-to-reply wiring or
  source-confirmed defect in this task's hot path was found; changing a functioning flow without a
  concrete defect would be speculative.
- Nearest uncovered contract: cancel a pending pairing prompt on session lock. The handoff requires
  lock cancellation, but the inspected Bluetooth session path has no lock-state input or handler.
  Locate the canonical lock/session-state owner and connect its event to cancel/reject and hide the
  Bluetooth card before implementing this sub-feature.
- Reference checked: `.vendor/vela-main/bluetooth/src/agent.c:4-14`, license
  `GPL-3.0-or-later` (file header); local revision was not inspected. It corroborates that
  confirmation/authorization calls await a user answer while `DisplayPasskey` is a notice; no code
  was copied.
- Files changed: this unit file — recorded current implementation, evidence, and the nearest gap.
- Blockers: no confirmed production defect in the requested prompt/reply flow; lock cancellation
  lacks an identified source of lock state.
- Future acceptance observations (not tests): exercise confirmation, authorization, passkey display,
  explicit reject/cancel, timeout, BlueZ restart, and lock while a prompt is pending; verify that
  method replies correspond to the user decision and no prompt remains visible after lock.
- Checks: none; source-only brief forbids builds, tests, runtime checks, and git.
