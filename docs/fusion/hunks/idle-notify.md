# idle-notify: wiring hunk for ext_idle_notifier_v1

Status: module `crates/flamewm-wm-wayland/src/protocols/idle_notify.rs` is written against smithay
`.vendor/smithay-master/src/wayland/idle_notify/mod.rs` (`IdleNotifierState::new(display, loop_handle)`,
`notify_activity(&Seat<D>)`, `set_is_inhibited(bool)`, `IdleNotifierHandler::idle_notifier_state`). It is
not compiled until the registration lines below land and `pub mod idle_notify;` is in `protocols/mod.rs`.
No gate has run on it (workers do not run cargo).

Correction made in this unit: the earlier draft called `smithay::delegate_idle_notify!`, which does not
exist in smithay. The notifier implements `Dispatch2`/`GlobalDispatch2`, so the module now ends with
`smithay::delegate_dispatch2!(State);`. That blanket macro must appear exactly once for the whole `State`
(it also serves the security-context objects in `security_context.rs`).

## 1. State field (`state/mod.rs`)

    pub idle_notify: smithay::wayland::idle_notify::IdleNotifierState<State>,

Constructed in `State::new` (the `loop_handle` parameter is already there, line ~674). Place it before the
struct literal that moves `loop_handle` (line ~830):

    let idle_notify = crate::protocols::idle_notify::init(&display, loop_handle.clone());

and add `idle_notify,` to the literal. `display` is a `DisplayHandle`, passed by reference as in `CompatState::new`.

## 2. Registration

- `protocols/mod.rs`: `pub mod idle_notify;` (shared with the security-context hunk).
- Once, in any file that already imports the `protocols` modules (the `handlers.rs` file is fine):
  `smithay::delegate_dispatch2!(State);` is already written at the bottom of `idle_notify.rs`. Do not repeat
  it. If the owner prefers it in `handlers.rs`, move the line and delete it from `idle_notify.rs`.

## 3. Activity hook (input entry point)

`State::process_input` is defined at `crates/flamewm-wm-wayland/src/input/keyboard.rs:101`. Add as its first
statement:

    crate::protocols::idle_notify::note_activity(self);

This is the single input entry for winit and DRM, so activity resets idle on both backends. Smithay removes and
re-inserts one calloop timer per notification on every call, so the hook runs once per event and is not
throttled. If a throttle is added later, it must keep the last event (a dropped final event leaves a
notification fired while the user is active).

## 4. Inhibition mirror (`protocols/compat.rs`, `publish_idle_inhibition`)

After `let any = set.is_inhibited(|held| held.is_alive());` and before or after
`self.output_power.set_idle_inhibited(any);`, add:

    crate::protocols::idle_notify::set_inhibited(self, any);

smithay ignores repeated identical values, so calling it from every publish is safe.

## 5. Verification still missing

- `cargo test -p flamewm-wm-wayland protocols::` (owner): compile check; `idle_notify.rs` has no unit test
  because its logic is smithay's. Nothing new to test on the host.
- Runtime: a client that calls `ext_idle_notifier_v1.get_idle_notification(1000, seat)` (for example a small
  wayland client or `swayidle -w timeout 1 'echo idle'`) must receive `idled` after one second without input,
  and `resumed` after one key press. Record the observed events in the board line; that is the proof.
