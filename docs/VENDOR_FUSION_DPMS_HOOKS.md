# VENDOR FUSION: DPMS / output power hooks

Owner: output-power unit. Pure logic and host tests: `crates/flamewm-wm-wayland/src/output_power.rs`.
References: `.vendor/wlroots/types/wlr_output_power_management_v1.c`, `.vendor/mangowm/src/main.c`,
`.vendor/labwc/src/server.c` (manager global and set_mode), cosmic-epoch
`cosmic-comp/src/wayland/protocols/output_power.rs` (`WEnum::Value` in SetMode),
smithay `third_party/smithay/src/backend/drm/device/legacy.rs:197-207` (`DPMS` write),
`wlr-output-power-management-unstable-v1.xml` (manager v1).

Not compiled and not run: no cargo in this unit. Names were checked by reading drm-0.14.1
(`control/mod.rs`, `control/atomic.rs`, `control/property.rs`), wayland-protocols-wlr-0.3.12,
wayland-server-0.31.14 and smithay in `third_party/`.

## 1. Applied

| Hook | File | What |
| --- | --- | --- |
| 1 | `src/lib.rs` | `pub mod output_power;`. The binary reaches it as `flamewm_wm_wayland::output_power`, so `main.rs` is unchanged. |
| 2 | `src/state/mod.rs` | Fields `output_power: PowerRegistry`, `output_power_objects: handlers::wlr_output_power::Objects`, both `Default` in `State::new`. |
| 3 | `src/drm/outputs.rs` | `scan_connectors`: `register(name, power_capability(..))`, `init_output_power_global()`, `disconnect(name)` on unplug. `drop_outputs`: `disconnect(name)`. |
| 5 | `src/drm/outputs.rs` | `commit_power` (below). Hook call is still to be placed in `drm/mod.rs`, see section 2. |
| 6 | `src/handlers.rs` | `wlr_output_power` module: manager v1 global gated on `advertise_protocol()`, `GetOutputPower`, `SetMode` (queues the commit and calls `request_redraw`), `Objects::announce` / `fail`. |
| 7a-partial | `src/output_power.rs` | `set_idle_inhibited(bool)`, the level setter for inhibitors. |

Also in `outputs.rs`: `power_capability` (DPMS connector property, else CRTC `ACTIVE`, else none),
`find_property`, `property_and_value`, and `power_commit`.

## 2. Hook 5 call site: `src/drm/mod.rs`, top of `Drm::paint`

Insert as the first statement of `fn paint(&mut self, state: &mut State, ...)`, before the
per-output loop:

```rust
outputs::commit_power(self, state);
```

`drm/mod.rs` already has `mod outputs; use outputs::*;`, so the path is valid. `commit_power`
takes `&mut Drm`, which is what `self` is inside `paint`.

Hook 4 (applied by the DRM agent) stays as it is: `frame_allowed` gates each output, and
`take_full_damage` sets `frames.dirty`.

## 3. What `commit_power` does (`src/drm/outputs.rs`)

1. Loops over `output_power.take_pending()` until empty, because `finish_apply` can queue a follow-up.
2. For each `Apply`, finds the `OutputSurface` by name and calls `power_commit`:
   - `ConnectorDpms`: `find_property(connector, "DPMS")`, `AtomicModeReq::add_property` with
     `Value::UnsignedRange(dpms_value)` (0 on, 3 off), flags empty.
   - `CrtcActive` fallback: reads `ACTIVE` and the current `MODE_ID` raw value on the CRTC, writes
     `Value::Boolean(on)` and `Value::Blob(mode_id_value)`, flags `ALLOW_MODESET`.
   - Commit goes through `device.atomic_commit(flags, req)` (`ControlDevice`, drm-0.14.1
     `control/mod.rs:769`), and `is_ok()` gives `ok`.
3. Calls `finish_apply(name, mode, ok)` and enqueues any follow-up.
4. `announce(name, mode)` on success, `fail(name)` on failure (`wlr` `mode` / `failed` events).

Limits, to verify on hardware:
- The atomic writes go behind the surface's GBM compositor, which keeps its own CRTC state. A
  CRTC-level wake can desync it. The connector DPMS path is the one to rely on.
- The enum write uses the raw DPMS index. The kernel accepts that for enum properties, but this is
  not yet seen on a panel.
- A session that lacks both properties reports `failed` on every `set_mode`. The global is
  advertised only when some output has one, so this should not happen.

## 4. Idle timer (hook 7e). NOT-PRESENT today

No idle timer exists in the compositor (`protocols/compat.rs` says so). The handler below is ready
to wire in. It does not need a new file.

Fire handler (put it in `src/drm/outputs.rs` next to `commit_power`):

```rust
/// Idle timer elapsed: turn on-outputs off, unless an idle inhibitor is alive.
pub(super) fn idle_timeout_fired(state: &mut State) {
    let off = state.output_power.idle_timeout();
    if !off.is_empty() {
        state.output_power.enqueue(off);
        state.request_redraw();
    }
}
```

Arming and reset, using calloop as in `drm/mod.rs:869`
(`use smithay::reexports::calloop::timer::{TimeoutAction, Timer};`):

- Keep the `RegistrationToken` of the pending timer in a new `State` field, for example
  `idle_timer: Option<RegistrationToken>`. Adding it needs one more line in `State`.
- On every input event (hook 7b), remove the old token with `state.loop_handle.remove(token)`,
  then insert a new source:

```rust
let timeout = std::time::Duration::from_secs(IDLE_OFF_SECS);
let token = state.loop_handle.insert_source(Timer::from_duration(timeout), |_, _, state| {
    idle_timeout_fired(state);
    TimeoutAction::Drop
});
state.idle_timer = token.ok();
```

`IDLE_OFF_SECS` needs a configured value. Until settings wire it up, use a named constant and leave
the timer unarmed. The timeout must come from the user's setting, not a hard-coded guess.

## 5. Other hooks owned elsewhere

### 5a. Frame gating (hook 4), applied by the DRM agent
`Drm::paint` per-output loop: `frame_allowed` skips the output, `take_full_damage` sets
`frames.dirty`.

### 5b. Idle inhibitors (hook 7a), `src/protocols/compat.rs`, `impl IdleInhibitHandler for State`
Both `inhibit` and `uninhibit` get the same tail, after the existing set update:

```rust
let any = set.is_inhibited(|held| held.is_alive());
self.output_power.set_idle_inhibited(any);
```

Remove the `#[cfg_attr(not(test), expect(dead_code, ...))]` line on `InhibitSet::is_inhibited`
(`compat.rs:94`) in the same change. This patch makes that expectation unfulfilled. Today nothing
outside tests calls `is_inhibited`, so the expectation is still fulfilled and must stay until then.

### 5c. Input wakes idle-off outputs (hook 7b), `src/input/keyboard.rs`, `process_input`
First statement of `process_input`:

```rust
let woke = self.output_power.input_activity();
self.output_power.enqueue(woke);
```

Then `self.request_redraw()` if `woke` was non-empty, and re-arm the idle timer (section 4).

## 6. Decisions (precedents)

- D1 The registry is the only authority. The protocol and input paths only call `request` or
  `input_activity` and enqueue. Hardware is touched only in `commit_power`.
- D2 `drop_outputs` forgets power state. The rebuild after resume lights the panel, so a retained
  "applied Off" would stall frames. Client intent is lost across a VT switch; accepted for now.
- D3 Idle-off is undone by input. Client-off is undone only by the client.
- D4 Inhibitors block idle-off and never wake an output.
- D5 The manager global is created on the first capable output and is never removed.
- D6 `set_mode` to the current mode replies `mode` at once. A queued commit replies on completion.

## 7. Verification status

- Pure logic: 21 host tests in `src/output_power.rs`, read but not run.
- Gates: not run. Once cargo is allowed: `cargo test -p flamewm-wm-wayland --lib output_power`, then
  the default and `--features multi-gpu` builds.
- Warnings expected until hook 5 lands: `Objects::announce` and `Objects::fail` are unused in the bin.
- Hardware: no DRM session. The DPMS raw write and the CRTC fallback are unverified.

## 8. ENGINEERING_LEDGER row (text only, not edited)

| ID | Component / mechanism | Owner (typed) | Source symbol | Commit | Upstream ref | Verification scope | State | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| DPMS-01 | Output power state, frame gating, commit, wlr-output-power-management global | wm-wayland | `output_power::PowerRegistry`, `handlers::wlr_output_power`, `drm::outputs::{commit_power, power_capability}` | uncommitted | wlroots `wlr_output_power_management_v1.c`; cosmic-comp `output_power.rs` | unit (21 host tests, not run); hardware unverified; hook 5 call site, 5b, 5c, idle timer open | IN PROGRESS | VENDOR_FUSION_DPMS_HOOKS.md |
