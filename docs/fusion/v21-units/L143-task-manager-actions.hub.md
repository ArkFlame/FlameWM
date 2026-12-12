# L143 shared-hub request

`crates/flamewm-task-manager/src/app.rs` cannot implement force termination end-to-end inside its
assigned ownership: `ProcessRequest::Terminate` and the worker executor live in
`crates/flamewm-task-manager/src/lib.rs`, while PID identity checks and signal selection live in
`crates/flamewm-task-manager/src/model.rs`.

Requested shared change:

- Extend `ProcessRequest::Terminate` with a `force: bool` field and pass the selected value from the
  UI to the existing worker.
- Have the executor call the identity-checked model operation with TERM for normal End task and
  KILL for confirmed Force kill; retain asynchronous result delivery to the existing result line.
- In the model operation, reject PID 1 and `std::process::id()` before signaling, revalidate
  PID/start-time, use `pidfd_send_signal` with the chosen signal where available, and preserve the
  guarded fallback for kernels without pidfds.
- Keep force action confirmation and action result behavior wired through the UI.

This file records the requested boundary change; it does not authorize editing shared hub paths.
