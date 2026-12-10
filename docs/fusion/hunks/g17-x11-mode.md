# G17/G18 hunks for files outside the owned set

Owner: flamewm-wm-x11 desktop mode worker. Apply before building; the lead owns Cargo.

## 1. crates/flamewm-wm-x11/src/lib.rs: X11Desktop field

In `pub struct X11Desktop { ... }`, after `pending_mode: Option<PendingMode>,` add:

```rust
    /// Outputs the user changed through `DisplayPort::apply_mode`; drained by the WM each turn.
    user_mode_outputs: Vec<String>,
```

In `from_connection` (around line 160), next to `pending_mode: None,` add:

```rust
            user_mode_outputs: Vec::new(),
```

## Consumers already in owned files

- `display.rs`: `apply_mode` pushes the output name after a successful request; `take_user_mode_outputs` drains it.
- `runtime/mod.rs`: `wm.note_user_mode_outputs(host.engine_mut().take_user_mode_outputs())` before `observe_desktop_mode`.
- `runtime/mod.rs`: startup `shortcut_snapshot()` clone now runs only when `crate::wm::key_diag_enabled()`.

REEMIT NEEDED: none (Rust only). No cargo run by this worker; lead must compile.
