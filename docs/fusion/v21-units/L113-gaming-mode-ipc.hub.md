# L113 shared-hub request

The handoff names `crates/flamewm-shell/src/runtime/gaming.rs` as the sole
production owner, but that file does not exist. The current fullscreen policy
and its callers are instead in `crates/flamewm-shell/src/game_mode.rs`,
`crates/flamewm-shell/src/app/timers.rs`, and `crates/flamewm-shell/src/startup.rs`.
Creating `runtime/gaming.rs` would add a second policy owner and require editing
the module hub and callers, outside this unit's ownership.

Requested owner decision: assign `crates/flamewm-shell/src/app/timers.rs` and
`crates/flamewm-shell/src/startup.rs` for a follow-up source change. In
`tick`, preserve IPC/event draining and ordered actions, but gate redraw-
producing/non-essential polling while game mode is active. Track whether
presentation work was deferred; on exit, reconcile the latest state and issue
one full repaint. Update `publish_wake` to exclude suspended deadlines while
preserving deadlines for user-facing timeouts and reactor/control IPC. Avoid
duplicating the current `GameMode` fullscreen verdict/cache in a new module.

Source evidence: `app/timers.rs:174-194` derives game-mode edges from the
cached scheduler verdict or focused-fullscreen scan, and currently pauses only
the live backdrop there. `app/timers.rs:303-337` skips weather/usage but still
runs dynamic refresh, settings/dock projection, OSD, switcher, and drag-hover
work. `app/timers.rs:408-466` already filters several weather/usage deadlines
but publishes other deadlines unconditionally. `startup.rs:1222-1229` receives
the `ResourceStatusChanged` IPC and updates the cached verdict; notification
and launch-feedback hosts are separately fed game-mode state at
`startup.rs:788-810`.

No `.vendor` reference source was present in the checkout.
