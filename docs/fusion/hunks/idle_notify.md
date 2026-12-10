# Hunks: ext-idle-notify-v1 (`protocols/idle_notify.rs`)

Status: STAGED. The module is written and not compiled. These hunks belong to files owned by other writers, so
they are recorded here instead of applied. Apply them together, then run the canonical gates from a real owner.
REEMIT NEEDED: none (no TypeScript). Build gate: UNVERIFIED until run.

Upstream: wlroots `types/wlr_idle_notify_v1.c` (`wlr_idle_notifier_v1_create`, `wlr_idle_notifier_v1_notify_activity`,
`wlr_idle_notifier_v1_set_inhibited`); labwc `src/idle.c` (`idle_manager_notify_activity`). Smithay 0.7.0
`wayland/idle_notify/mod.rs` supplies the protocol and timers.

## 1. `crates/flamewm-wm-wayland/src/main.rs` (after the `compat` module, around line 99)

```rust
#[path = "protocols/idle_notify.rs"]
mod idle_notify;
```

## 2. `crates/flamewm-wm-wayland/src/state/mod.rs`

State struct, next to `pub loop_handle` (around line 638):

```rust
    /// ext-idle-notify-v1 state; activity from `process_input`, inhibition from `publish_idle_inhibition`.
    pub idle_notify: smithay::wayland::idle_notify::IdleNotifierState<State>,
```

`State::new`, after the `ViewporterState::new` line (around line 687). `display` is used the same way as the
neighbouring lines, and `loop_handle` must be cloned before the struct literal moves it (around line 830):

```rust
        let idle_notify = crate::idle_notify::init(&display, loop_handle.clone());
```

Struct literal in `State::new` (next to `loop_handle,` around line 830):

```rust
            idle_notify,
```

## 3. `crates/flamewm-wm-wayland/src/input/keyboard.rs` (`process_input`, line ~101)

The call must be outside the `drm` gate, so the winit backend also resets idle:

```rust
        #[cfg(feature = "drm")]
        self.on_input_for_power();
        crate::idle_notify::note_activity(self);
```

## 4. `crates/flamewm-wm-wayland/src/protocols/compat.rs` (`publish_idle_inhibition`, line ~177)

Add one line after `self.output_power.set_idle_inhibited(any);`:

```rust
        crate::idle_notify::set_inhibited(self, any);
```

`any` is computed before the borrow of `self.output_power`, so the borrow order holds.

## Behaviour notes

* `IdleNotifierState::set_is_inhibited` ignores repeated identical values, so calling it on every publish is safe.
* `note_activity` runs on every input event and smithay re-inserts one calloop timer per notification each time.
  Measure the cost with a scoped one-component test before adding any throttle. A throttle must still forward the
  last event before a timer can fire.
* Only the `ext_idle_notifier_v1` global (version 2, smithay default) is advertised. No `org_kde_idle` path is added.

## Verification still owed

* Canonical gates through `.agents/runtime/pk-build-scheduler.sh` (fmt, test, build) after the hunks land.
* Runtime proof: run a client that holds `ext_idle_notification_v1` with a short timeout (for example a small test
  client or `swayidle`), idle the seat, then send input and confirm `resumed`. Read the event log, not only the exit code.
